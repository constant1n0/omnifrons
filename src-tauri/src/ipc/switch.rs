//! The same-device switch's IPC commands (checkpoint-and-restart
//! switching, target-architecture.md § Model and harness switching):
//! `switch_prepare`, `switch_restart` and `switch_cancel`, over the pure
//! application service `omnifrons_app::switch`.
//!
//! # Ordering
//!
//! Every step holds the shell's **launch slot**
//! (`crate::adapter_state::RunTracker`) for its whole run: a step is
//! refused with `run-active` while any launch or workspace pick is in
//! progress or another step holds the slot, and while a step holds it
//! every launch but the step's own (`crate::ipc::commands::spawn_harness`)
//! and every workspace pick (`crate::ipc::commands::pick_workspace`) is
//! refused the same way. Nothing waits on the slot; a refusal is answered
//! at once.
//!
//! `switch_prepare` (S9, stop-first):
//!
//! 1. take the slot, so no Start, workspace pick or other switch step can
//!    begin, and only then read the active workspace and its outbox;
//! 2. refuse `run-active`, stopping nothing, if any supervised process
//!    runs other than the workspace's one live adapter run;
//! 3. the outgoing run, selected among the active workspace's runs only:
//!    the latest live one, stopped through the supervisor exactly as
//!    `harness_stop` stops one, then its forwarder's end awaited for at
//!    most [`SwitchBounds::observe`]: the terminal state is the one the
//!    forwarder observed, or `None` when it did not finish in time (the
//!    domain's `run-not-terminal`); with no live run, the workspace's last
//!    finished run of this app instance; with neither, `no-run-to-switch`;
//! 4. refuse `run-active` if any supervised process still runs;
//! 5. `omnifrons_app::switch::prepare`: the inventory, the switch check,
//!    the sealed checkpoint saved in the store;
//! 6. free the slot.
//!
//! So the stop, its observed end, the inventory and the saved checkpoint
//! all complete before any spawn can start, in the workspace they name.
//!
//! `switch_restart`: take the slot, then read the workspace; refuse
//! `run-active` if a process runs; `omnifrons_app::switch::restart`
//! (integrity, the re-inventory, the brief); an `uncertain` plan without
//! `startAnyway` answers `needs-review` with nothing spawned or recorded;
//! otherwise durably mark the switch started (`checkpoint-store-unavailable`
//! with nothing spawned when that fails), then spawn the target through
//! `harness_spawn`'s own launch path (gate, probe, watchdog, harness log,
//! the caller's event channel) with the composed prompt, recording the user's prompt alone as the new
//! run's goal, then `record_outcome`. The slot is freed once both the
//! step and the target's launch task have ended: the launch owns a share
//! of the step's ticket, so one the watchdog answered `launch-timed-out`
//! (recorded `uncertain`) keeps the slot until its late task ends, and
//! nothing can start, pick or switch beside it. Since no pick can happen
//! while the slot is held, the target starts in the workspace the plan
//! was checked against. `switch_cancel` takes the slot and records
//! `aborted`, or `uncertain` for a switch marked started with no outcome.
//!
//! The started mark is what an interruption after the spawn and before the
//! outcome leaves behind (a kill, a power loss): the next restart of that
//! checkpoint plans `previously-started`, so it answers `needs-review` and
//! spawns again only with `startAnyway`, recording `uncertain`, never a
//! second `claimed`; a cancel of it records `uncertain`.
//!
//! An outcome is terminal (`omnifrons_app::switch`): a restart of a switch
//! that already has one is refused with `checkpoint-concluded` before it
//! plans, and so before any spawn, and a cancel after another outcome is
//! refused the same way, the outcome unchanged; both carry the existing
//! outcome's token. A cancel of an `aborted` switch is acknowledged.
//!
//! The outgoing run's adapter, run id, goal and workspace come from the
//! tracker, which every adapter launch fills (`spawn_adapter_harness` and
//! its forwarder). No path crosses the wire: the checkpoint is named by
//! its opaque id, the store lives in the app data directory.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use omnifrons_adapters::{FsCheckpointStore, FsDefinitionTree, FsWorkspaceInventory, Sha2Hasher};
use omnifrons_app::outbox_policy::OutboxPolicyStore as _;
use omnifrons_app::switch::{
    CheckpointId, CheckpointStoreError, PendingEntry, PrepareRequest, RestartEnd, RestartPlan,
    RestartRequest, SwitchError, SwitchOutcome, SwitchPorts, SwitchState, list_pending,
    mark_started, prepare, record_outcome, restart,
};
use omnifrons_app::{ProcessId, ProcessSupervisor, WorkspaceRoot};
use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_domain::switch_checkpoint::OutgoingRun;
use omnifrons_supervisor::TokioProcessSupervisor;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager as _};

use crate::adapter_state::{
    AdapterState, LaunchOrigin, RunTracker, SlotRefusal, SwitchTicket, TrackedRun,
};
use crate::executable_state::SystemClock;
use crate::ipc::commands::{
    ORPHAN_STOP_DEADLINE, active_workspace, preflight_adapter_launch, run_blocking, spawn_harness,
    task_panicked, with_supervisor,
};
use crate::ipc::dto::{
    ApprovalIdDto, HarnessFrame, HarnessKindDto, ProcessIdDto, ShellError, ShellErrorCode,
    ShellErrorDetail, SwitchCancelDto, SwitchOutcomeTag, SwitchPendingDto, SwitchPendingRowDto,
    SwitchPrepareDto, SwitchRestartDto, SwitchRestartResultDto,
};
use crate::ipc::publication::RunActivity;
use crate::outbox_state::OutboxState;

/// The managed checkpoint store, at `<app local data dir>/switch-checkpoints`.
pub struct SwitchCheckpoints(pub FsCheckpointStore);

/// How long a prepare waits on the outgoing run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SwitchBounds {
    /// The stop's own deadline, as `harness_stop` takes it.
    pub stop_deadline: Duration,
    /// How long, after the stop answers, the forwarder's end is awaited.
    pub observe: Duration,
}

/// The bounds the commands use: the watchdog's own stop deadline
/// ([`ORPHAN_STOP_DEADLINE`]), and the time a forwarder may take to drain
/// a run and inventory its outbox.
const SWITCH_BOUNDS: SwitchBounds = SwitchBounds {
    stop_deadline: ORPHAN_STOP_DEADLINE,
    observe: Duration::from_secs(15),
};

/// What `switch_prepare` asks for, once validated.
#[derive(Debug, Clone)]
pub(crate) struct SwitchRequest {
    pub workspace: WorkspaceRoot,
    pub target: AdapterId,
    pub chosen_host: Option<String>,
}

/// The real ports one switch step runs over.
struct RealPorts {
    tree: FsDefinitionTree,
    hasher: Sha2Hasher,
    inventory: FsWorkspaceInventory,
    clock: SystemClock,
    store: FsCheckpointStore,
}

impl RealPorts {
    /// The definition tree the switch check uses, the real hasher and
    /// clock, an inventory excluding `outbox`, and `store`.
    fn new(outbox: OutboxPath, store: FsCheckpointStore) -> Self {
        Self {
            tree: FsDefinitionTree::from_environment(),
            hasher: Sha2Hasher::new(),
            inventory: FsWorkspaceInventory::new(outbox),
            clock: SystemClock,
            store,
        }
    }

    fn ports(&self) -> SwitchPorts<'_> {
        SwitchPorts {
            tree: &self.tree,
            hasher: &self.hasher,
            inventory: &self.inventory,
            clock: &self.clock,
            store: &self.store,
        }
    }
}

/// What asked for the launch slot; each words its own refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotClaim {
    /// One launch (`crate::ipc::commands::launch_harness`): a Start, or a
    /// switch step's own.
    Launch,
    /// One switch step ([`begin_step`]).
    SwitchStep,
    /// One workspace pick (`crate::ipc::commands::pick_workspace`).
    WorkspaceChange,
}

/// The `run-active` refusal of `claim` for a launch slot that is taken.
/// A launch and a workspace pick are refused only while a switch step
/// holds the slot (`RunTracker::begin_launch`,
/// `RunTracker::begin_workspace_change`), so only that refusal has their
/// own wording.
pub(crate) fn slot_refused(claim: SlotClaim, refusal: SlotRefusal) -> ShellError {
    let message = match (refusal, claim) {
        (SlotRefusal::SwitchInProgress, SlotClaim::Launch) => {
            "a model switch is in progress; start once it has finished"
        }
        (SlotRefusal::SwitchInProgress, SlotClaim::SwitchStep) => {
            "a model switch is already in progress"
        }
        (SlotRefusal::SwitchInProgress, SlotClaim::WorkspaceChange) => {
            "a model switch is in progress; pick a workspace once it has finished"
        }
        (SlotRefusal::AppClosing, _) => return app_closing(),
        (SlotRefusal::LaunchInFlight, _) => "a run is being launched; switch once it has started",
        (SlotRefusal::WorkspaceChanging, _) => {
            "the active workspace is changing; switch once it is picked"
        }
    };
    ShellError::new(ShellErrorCode::RunActive, message)
}

/// The refusal of a launch while the application closes: its launch gate
/// is shut (`RunTracker::shut_gate`). Nothing was started.
pub(crate) fn app_closing() -> ShellError {
    ShellError::new(
        ShellErrorCode::AppClosing,
        "Omnifrons is closing, so no agent can start now.",
    )
}

/// Take the launch slot for one switch step.
pub(crate) fn begin_step(tracker: &RunTracker) -> Result<SwitchTicket, ShellError> {
    tracker
        .begin_switch()
        .map_err(|refusal| slot_refused(SlotClaim::SwitchStep, refusal))
}

/// The refusal while a supervised process runs: the switch proves
/// quiescence, and the target must be the only run.
fn process_running() -> ShellError {
    ShellError::new(
        ShellErrorCode::RunActive,
        "a run is still active; stop it before switching",
    )
}

/// The typed IPC error for an application switch error. No message
/// carries a path. A concluded switch carries its outcome's token.
pub(crate) fn switch_error(error: SwitchError) -> ShellError {
    let (code, message) = match error {
        SwitchError::Definition(error) => return ShellError::from(error),
        SwitchError::CheckpointConcluded(outcome)
        | SwitchError::Store(CheckpointStoreError::Concluded(outcome)) => {
            return ShellError::with_detail(
                ShellErrorCode::CheckpointConcluded,
                "the switch has already concluded",
                ShellErrorDetail::CheckpointConcluded {
                    outcome: outcome.into(),
                },
            );
        }
        SwitchError::Inventory(_) => (
            ShellErrorCode::InventoryUnavailable,
            "the workspace could not be inventoried",
        ),
        SwitchError::Checkpoint(_) => (
            ShellErrorCode::CheckpointMalformed,
            "the switch facts did not form a checkpoint",
        ),
        SwitchError::Store(CheckpointStoreError::NotFound) => (
            ShellErrorCode::CheckpointUnknown,
            "no checkpoint is stored under that id",
        ),
        SwitchError::Store(CheckpointStoreError::Unavailable) => (
            ShellErrorCode::CheckpointStoreUnavailable,
            "the checkpoint store is unavailable",
        ),
        SwitchError::CheckpointUnverified => (
            ShellErrorCode::CheckpointUnverified,
            "the checkpoint's integrity could not be verified",
        ),
        SwitchError::CheckpointMalformed(_) => (
            ShellErrorCode::CheckpointMalformed,
            "the stored checkpoint is malformed",
        ),
        SwitchError::ProjectMismatch => (
            ShellErrorCode::ProjectMismatch,
            "the checkpoint belongs to another project",
        ),
        SwitchError::PromptTooLarge => {
            return ShellError::new(
                ShellErrorCode::PromptTooLarge,
                &format!(
                    "the startup brief and the prompt together exceed the {} KiB prompt cap",
                    AgentPrompt::MAX_BYTES / 1024
                ),
            );
        }
        SwitchError::PromptContainsNul => (
            ShellErrorCode::InvalidRequest,
            "the composed prompt contains a NUL byte",
        ),
    };
    ShellError::new(code, message)
}

/// Validate a checkpoint id from the wire.
///
/// # Errors
///
/// `invalid-request` for a token that cannot be a checkpoint id.
pub(crate) fn parse_checkpoint_id(token: &str) -> Result<CheckpointId, ShellError> {
    CheckpointId::new(token).map_err(|_| {
        ShellError::new(
            ShellErrorCode::InvalidRequest,
            "the checkpoint id is malformed",
        )
    })
}

/// The supervised processes still running: what a prepare checks before
/// and after its stop.
pub(crate) trait RunningProcesses {
    /// The ids of every supervised process still running.
    fn running(&self) -> Vec<ProcessId>;
}

impl RunningProcesses for TokioProcessSupervisor {
    fn running(&self) -> Vec<ProcessId> {
        self.running_ids()
    }
}

/// Prepare a switch of `request.workspace`, stop-first (see the module's
/// ordering), within the launch slot `_slot` holds: refuse while anything
/// but that workspace's one live run is running, stop and observe the
/// outgoing run, refuse if anything still runs, then seal and save the
/// checkpoint.
///
/// # Errors
///
/// `run-active` while another process runs, before anything is stopped,
/// or while one still runs after the stop; `no-run-to-switch` with no run
/// of the workspace to switch from; the mapped [`SwitchError`] from the
/// application service.
pub(crate) fn prepare_switch<S>(
    supervisor: &mut S,
    _slot: &SwitchTicket,
    tracker: &RunTracker,
    ports: &SwitchPorts<'_>,
    request: SwitchRequest,
    bounds: SwitchBounds,
) -> Result<SwitchPrepareDto, ShellError>
where
    S: ProcessSupervisor + RunningProcesses + ?Sized,
{
    let live = tracker.latest_live_in(&request.workspace);
    let others = supervisor
        .running()
        .into_iter()
        .any(|id| live.as_ref().is_none_or(|live| live.process != id));
    if others {
        return Err(process_running());
    }
    let (outgoing, goal) = outgoing_run(supervisor, tracker, &request.workspace, live, bounds)?;
    if !supervisor.running().is_empty() {
        return Err(process_running());
    }
    let prepared = prepare(
        ports,
        PrepareRequest {
            workspace: request.workspace,
            outgoing,
            target: request.target,
            chosen_host: request.chosen_host,
            goal: Some(goal),
        },
    )
    .map_err(switch_error)?;
    Ok(SwitchPrepareDto::from_prepared(&prepared))
}

/// The run the switch leaves, and its goal: `live`, the workspace's latest
/// live adapter run, stopped and its end awaited, or else the workspace's
/// last finished one. The terminal state is only ever the one the run's
/// forwarder observed.
fn outgoing_run<S>(
    supervisor: &mut S,
    tracker: &RunTracker,
    workspace: &WorkspaceRoot,
    live: Option<TrackedRun>,
    bounds: SwitchBounds,
) -> Result<(OutgoingRun, AgentPrompt), ShellError>
where
    S: ProcessSupervisor + ?Sized,
{
    if let Some(live) = live {
        // `harness_stop`'s own call. An error (the process already gone
        // from the supervisor) still leaves the forwarder to wait for.
        if let Err(error) = supervisor.stop(live.process, bounds.stop_deadline) {
            tracing::debug!(?error, "the switch's stop of the outgoing run failed");
        }
        let terminal = tracker
            .wait_finished(&live.run_id, bounds.observe)
            .and_then(|finished| finished.terminal);
        let outgoing = OutgoingRun {
            adapter: live.adapter,
            run: Some(live.run_id),
            terminal,
        };
        return Ok((outgoing, live.prompt));
    }
    let finished = tracker
        .last_finished_in(workspace)
        .ok_or_else(|| ShellError::new(ShellErrorCode::NoRunToSwitch, "no run to switch from"))?;
    let outgoing = OutgoingRun {
        adapter: finished.run.adapter,
        run: Some(finished.run.run_id),
        terminal: finished.terminal,
    };
    Ok((outgoing, finished.run.prompt))
}

/// Plan the restart of a prepared switch, refusing while a process runs.
///
/// # Errors
///
/// `run-active` while any supervised process runs; the mapped
/// [`SwitchError`] from the application service, `checkpoint-concluded`
/// with the existing outcome for a switch that already has one. None
/// records an outcome, so a restart with no outcome yet can be retried.
pub(crate) fn plan_restart(
    activity: &(impl RunActivity + ?Sized),
    ports: &SwitchPorts<'_>,
    request: RestartRequest,
) -> Result<RestartPlan, ShellError> {
    if activity.any_running() {
        return Err(process_running());
    }
    restart(ports, request).map_err(switch_error)
}

/// Spawn the target of `plan`, unless it is uncertain and `start_anyway`
/// is false, and record what became of the switch, within the launch slot
/// `slot` holds. `mark` runs first, once the restart is cleared to spawn,
/// and durably marks the switch started ([`mark_spawn`]).
///
/// `preflight` runs first of all, once the restart is cleared to spawn:
/// handed the target and the composed prompt, it runs every check that can
/// refuse the launch without starting a process (the approval gate, the
/// launch's build, the outbox's state), and its refusal ends the restart
/// with that error, no mark written and no outcome recorded.
///
/// `spawn` is handed the target, the composed prompt and the launch's
/// origin, which carries `goal` (the user's prompt) and a share of
/// `slot`: the launch must own that origin for as long as it runs, as
/// `launch_harness` does. The slot is freed once both this step and the
/// launch have dropped their shares, so a launch the watchdog answered
/// `launch-timed-out` keeps it until its late task ends. `record` is
/// handed the plan and whether the spawn succeeded, and records the
/// outcome ([`record_spawn`]): a timed-out launch is a failed spawn, so
/// `uncertain`. An outcome that cannot be recorded is reported
/// `uncertain`, never `claimed`: the switch then needs review.
///
/// # Errors
///
/// `preflight`'s own error, with nothing marked or spawned and the slot
/// freed: the checkpoint stays restartable. `mark`'s own error, with
/// nothing spawned and the slot freed, when the started mark cannot be
/// written: the restart is refused and can be retried.
// The steps are injected one by one, so each is faked in the tests: the
// preflight, the mark, the spawn and the record, beside the plan, the
// choice, the slot and the goal.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn conclude_restart<
    Preflight,
    PreflightFut,
    Mark,
    MarkFut,
    Spawn,
    SpawnFut,
    Record,
    RecordFut,
>(
    plan: RestartPlan,
    start_anyway: bool,
    slot: SwitchTicket,
    goal: AgentPrompt,
    preflight: Preflight,
    mark: Mark,
    spawn: Spawn,
    record: Record,
) -> Result<SwitchRestartDto, ShellError>
where
    Preflight: FnOnce(&AdapterId, &AgentPrompt) -> PreflightFut,
    PreflightFut: Future<Output = Result<(), ShellError>>,
    Mark: FnOnce(RestartPlan) -> MarkFut,
    MarkFut: Future<Output = Result<(), ShellError>>,
    Spawn: FnOnce(AdapterId, AgentPrompt, LaunchOrigin) -> SpawnFut,
    SpawnFut: Future<Output = Result<ProcessIdDto, ShellError>>,
    Record: FnOnce(RestartPlan, bool) -> RecordFut,
    RecordFut: Future<Output = Result<SwitchOutcome, ShellError>>,
{
    // This step's share; the launch's is in its origin. Dropped when this
    // function returns, early return and unwinding included.
    let slot = Arc::new(slot);
    if matches!(plan.state(), SwitchState::Uncertain(_)) && !start_anyway {
        return Ok(SwitchRestartDto::from_plan(
            &plan,
            SwitchRestartResultDto::NeedsReview,
        ));
    }
    // Every refusal that can precede a process, before the mark: the
    // approval gate, the launch's build and the outbox's state. One of them
    // answers its own error, with no mark and no outcome, so the checkpoint
    // stays restartable instead of being concluded `uncertain` for a target
    // that never ran.
    preflight(plan.target(), plan.prompt()).await?;
    // Before the spawn: a kill after it leaves the mark with no outcome,
    // which a later restart reads as `previously-started`. A mark that
    // cannot be written spawns nothing.
    mark(plan.clone()).await?;
    let origin = slot.origin(goal);
    let spawned = spawn(plan.target().clone(), plan.prompt().clone(), origin).await;
    let outcome = match record(plan.clone(), spawned.is_ok()).await {
        Ok(outcome) => SwitchOutcomeTag::from(outcome),
        Err(error) => {
            tracing::warn!(
                code = ?error.code,
                "a switch outcome could not be recorded; it is reported uncertain"
            );
            SwitchOutcomeTag::Uncertain
        }
    };
    let result = match spawned {
        Ok(process) => SwitchRestartResultDto::Started { outcome, process },
        Err(error) => SwitchRestartResultDto::SpawnFailed { outcome, error },
    };
    Ok(SwitchRestartDto::from_plan(&plan, result))
}

/// Durably mark that the target of `plan` is about to be spawned
/// ([`mark_started`]).
///
/// # Errors
///
/// The mapped store error, `checkpoint-store-unavailable` for a mark that
/// cannot be made durable.
pub(crate) fn mark_spawn(ports: &SwitchPorts<'_>, plan: &RestartPlan) -> Result<(), ShellError> {
    mark_started(ports, plan).map_err(switch_error)
}

/// Run `mark` on the blocking pool, as `switch_restart` marks the start.
///
/// # Errors
///
/// `mark`'s own errors; `checkpoint-store-unavailable` when its task
/// panicked or was cancelled. [`conclude_restart`] then spawns nothing.
async fn mark_off_thread<Mark>(mark: Mark) -> Result<(), ShellError>
where
    Mark: FnOnce() -> Result<(), ShellError> + Send + 'static,
{
    run_blocking(
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the switch start could not be marked",
        ),
        mark,
    )
    .await?
}

/// Record the outcome of a spawn attempt for `plan`: `Spawned` when
/// `started`, `SpawnFailed` otherwise. The application derives the
/// outcome.
///
/// # Errors
///
/// The mapped store error.
pub(crate) fn record_spawn(
    ports: &SwitchPorts<'_>,
    plan: &RestartPlan,
    started: bool,
) -> Result<SwitchOutcome, ShellError> {
    let end = if started {
        RestartEnd::Spawned(plan)
    } else {
        RestartEnd::SpawnFailed(plan)
    };
    record_outcome(ports, end).map_err(switch_error)
}

/// Run `record` on the blocking pool, as `switch_restart` records the
/// outcome of its spawn.
///
/// # Errors
///
/// `record`'s own errors; `checkpoint-store-unavailable` when its task
/// panicked or was cancelled. [`conclude_restart`] reports either as
/// `uncertain`. Re-panicking instead would leave the command's promise
/// unsettled (Tauri never settles a panicked async command), with the
/// target already spawned.
async fn record_off_thread<Record>(record: Record) -> Result<SwitchOutcome, ShellError>
where
    Record: FnOnce() -> Result<SwitchOutcome, ShellError> + Send + 'static,
{
    run_blocking(
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the switch outcome could not be recorded",
        ),
        record,
    )
    .await?
}

/// Cancel the switch `id` before any spawn: take the slot and record
/// `aborted`, or `uncertain` when the switch was marked started and has no
/// outcome, since its target may be running.
///
/// # Errors
///
/// `invalid-request` for a malformed id, `run-active` while the slot is
/// taken, `checkpoint-unknown` for an id the store does not hold,
/// `checkpoint-concluded` with the existing outcome for a switch that came
/// to another one (`claimed` or `uncertain`), which stays. A switch
/// already `aborted` is acknowledged as cancelled.
pub(crate) fn cancel_switch(
    tracker: &RunTracker,
    ports: &SwitchPorts<'_>,
    id: &str,
) -> Result<SwitchCancelDto, ShellError> {
    let id = parse_checkpoint_id(id)?;
    let _slot = begin_step(tracker)?;
    let outcome = record_outcome(ports, RestartEnd::Cancelled(&id)).map_err(switch_error)?;
    Ok(SwitchCancelDto {
        schema: "omnifrons.switch-cancel/1".to_string(),
        checkpoint_id: id.as_str().to_string(),
        outcome: outcome.into(),
    })
}

/// The tracker, and the launch slot taken for one switch step.
fn take_slot(app: &AppHandle) -> Result<(RunTracker, SwitchTicket), ShellError> {
    let tracker = app.state::<AdapterState>().runs.clone();
    let slot = begin_step(&tracker)?;
    Ok((tracker, slot))
}

/// The active workspace, its declared outbox (the one `harness_spawn`'s
/// run preparation loads) and the store. Read with the slot held, so the
/// workspace cannot change before the step ends
/// (`crate::ipc::commands::pick_workspace`).
fn switch_context(
    app: &AppHandle,
) -> Result<(WorkspaceRoot, OutboxPath, FsCheckpointStore), ShellError> {
    let workspace = active_workspace(app)?;
    let policy = app.state::<OutboxState>().policy_store.load(&workspace)?;
    Ok((
        workspace,
        policy.outbox().clone(),
        app.state::<SwitchCheckpoints>().0.clone(),
    ))
}

/// Whether `host` holds a control character or a line or paragraph
/// separator: `definition_switch_check`'s own refusal.
fn host_is_malformed(host: &str) -> bool {
    host.chars()
        .any(|ch| ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}')
}

/// Prepare a switch of the active workspace to `target_adapter`: stop the
/// live run, if any, and seal its checkpoint (see the module's ordering).
/// `chosen_host` is the loader-table host for a target bound to none.
///
/// # Errors
///
/// `unknown-adapter` for a target outside the built-in set;
/// `invalid-request` for a host with a control character;
/// `workspace-unavailable` with no active workspace; the outbox policy's
/// error when it cannot be loaded (before anything is stopped);
/// [`prepare_switch`]'s errors; `checkpoint-store-unavailable` when its
/// blocking task panicked, with the slot it held released.
#[tauri::command]
pub async fn switch_prepare(
    app: AppHandle,
    target_adapter: String,
    chosen_host: Option<String>,
) -> Result<SwitchPrepareDto, ShellError> {
    let target = AdapterId::parse(&target_adapter).ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::UnknownAdapter,
            "the requested adapter is not recognized",
        )
    })?;
    if chosen_host.as_deref().is_some_and(host_is_malformed) {
        return Err(ShellError::new(
            ShellErrorCode::InvalidRequest,
            "the host holds a control character",
        ));
    }
    let (tracker, slot) = take_slot(&app)?;
    let (workspace, outbox, store) = switch_context(&app)?;
    with_supervisor(
        app,
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the switch could not be prepared",
        ),
        move |supervisor| {
            let real = RealPorts::new(outbox, store);
            let request = SwitchRequest {
                workspace,
                target,
                chosen_host,
            };
            prepare_switch(
                supervisor,
                &slot,
                &tracker,
                &real.ports(),
                request,
                SWITCH_BOUNDS,
            )
        },
    )
    .await?
}

/// Restart a prepared switch: plan it, then, unless it is uncertain and
/// `start_anyway` is false, spawn the target through `harness_spawn`'s own
/// launch path with `approval`, streaming over `on_frame` like any run,
/// and record the outcome (see the module's ordering).
///
/// # Errors
///
/// `invalid-request` for a malformed id; the prompt's own errors;
/// `workspace-unavailable`; the outbox policy's error; `run-active` while
/// the slot is taken or a process runs; [`plan_restart`]'s errors,
/// `checkpoint-concluded` among them, with nothing spawned; the approval
/// gate's denial, the launch build's error or `outbox-unavailable`, from
/// the checks that precede any spawn, with no mark and no outcome written
/// (the checkpoint stays restartable);
/// `checkpoint-store-unavailable` when the plan's blocking task panicked,
/// or when the started mark cannot be written or its task panicked, with
/// nothing spawned. A spawn that fails is not an error: the payload
/// carries it, `uncertain`.
#[tauri::command]
pub async fn switch_restart(
    app: AppHandle,
    checkpoint_id: String,
    prompt: String,
    approval: ApprovalIdDto,
    start_anyway: bool,
    on_frame: Channel<HarnessFrame>,
) -> Result<SwitchRestartDto, ShellError> {
    let id = parse_checkpoint_id(&checkpoint_id)?;
    let prompt = AgentPrompt::new(prompt)?;
    // The target's goal: the user's prompt, not the brief composed with it.
    let goal = prompt.clone();
    let (_tracker, slot) = take_slot(&app)?;
    let (workspace, outbox, store) = switch_context(&app)?;
    let (plan_outbox, plan_store) = (outbox.clone(), store.clone());
    let (mark_outbox, mark_store) = (outbox.clone(), store.clone());
    let plan = with_supervisor(
        app.clone(),
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the switch restart could not be planned",
        ),
        move |supervisor| {
            let real = RealPorts::new(plan_outbox, plan_store);
            let request = RestartRequest {
                id,
                workspace,
                prompt,
            };
            plan_restart(supervisor, &real.ports(), request)
        },
    )
    .await??;
    conclude_restart(
        plan,
        start_anyway,
        slot,
        goal,
        |adapter, prompt| {
            preflight_adapter_launch(
                app.clone(),
                adapter.clone(),
                approval.into(),
                prompt.clone(),
            )
        },
        |plan| {
            mark_off_thread(move || {
                let real = RealPorts::new(mark_outbox, mark_store);
                mark_spawn(&real.ports(), &plan)
            })
        },
        |adapter, prompt, origin| {
            let kind = HarnessKindDto::Adapter {
                adapter_id: adapter.as_str().to_string(),
                approval_id: approval,
                prompt: prompt.as_str().to_string(),
            };
            // `launch_harness` owns `origin` for the whole launch, in its
            // watchdog task, so a late launch keeps the slot.
            spawn_harness(app.clone(), kind, on_frame, origin)
        },
        |plan, started| {
            record_off_thread(move || {
                let real = RealPorts::new(outbox, store);
                record_spawn(&real.ports(), &plan, started)
            })
        },
    )
    .await
}

/// Cancel a prepared switch before any spawn: records `aborted` (`uncertain`
/// for a switch marked started with no outcome). Needs no
/// active workspace: only the store is written.
///
/// # Errors
///
/// [`cancel_switch`]'s errors, and [`cancel_off_thread`]'s.
#[tauri::command]
pub async fn switch_cancel(
    app: AppHandle,
    checkpoint_id: String,
) -> Result<SwitchCancelDto, ShellError> {
    let tracker = app.state::<AdapterState>().runs.clone();
    let store = app.state::<SwitchCheckpoints>().0.clone();
    cancel_off_thread(move || {
        // Recording an outcome reads no inventory, so the outbox it would
        // exclude does not matter.
        let real = RealPorts::new(OutboxPath::default_path(), store);
        cancel_switch(&tracker, &real.ports(), &checkpoint_id)
    })
    .await
}

/// Run `cancel` on the blocking pool, as `switch_cancel` cancels.
///
/// # Errors
///
/// `cancel`'s own errors; `checkpoint-store-unavailable` when its task
/// panicked or was cancelled, with the slot it took released as it
/// unwound.
async fn cancel_off_thread<Cancel>(cancel: Cancel) -> Result<SwitchCancelDto, ShellError>
where
    Cancel: FnOnce() -> Result<SwitchCancelDto, ShellError> + Send + 'static,
{
    run_blocking(
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the switch could not be cancelled",
        ),
        cancel,
    )
    .await?
}

/// The switches of `workspace` with no outcome yet, as the wire shows
/// them: newest first, an unreadable checkpoint as a row with the code a
/// restart of it answers. Read-only and slot-free by construction: it
/// takes no tracker and writes nothing.
///
/// # Errors
///
/// The mapped [`SwitchError`] when the store cannot enumerate its
/// checkpoints (`checkpoint-store-unavailable`); a checkpoint that cannot
/// be read is a row, never an error.
pub(crate) fn list_pending_switches(
    ports: &SwitchPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<SwitchPendingDto, ShellError> {
    let rows = list_pending(ports, workspace)
        .map_err(switch_error)?
        .into_iter()
        .map(|entry| match entry {
            PendingEntry::Readable(pending) => SwitchPendingRowDto::readable(&pending),
            PendingEntry::Unreadable {
                id,
                error,
                cancellable,
            } => {
                SwitchPendingRowDto::unreadable(id.as_str(), switch_error(error).code, cancellable)
            }
        })
        .collect();
    Ok(SwitchPendingDto::new(rows))
}

/// The switches of the active workspace that have no outcome yet: what the
/// Switch section offers to restart or cancel after an app restart or a
/// reload (#310). Read-only: it takes no launch slot, spawns nothing and
/// writes nothing, so it answers while a run is active or a switch step
/// holds the slot. An unreadable checkpoint is a row, not an error.
///
/// # Errors
///
/// `workspace-unavailable` with no active workspace, as `switch_prepare`
/// answers it; [`list_pending_switches`]'s errors;
/// `checkpoint-store-unavailable` when its blocking task panicked.
#[tauri::command]
pub async fn switch_list_pending(app: AppHandle) -> Result<SwitchPendingDto, ShellError> {
    let workspace = active_workspace(&app)?;
    let store = app.state::<SwitchCheckpoints>().0.clone();
    list_off_thread(move || {
        // Listing reads no inventory, so the outbox it would exclude does
        // not matter, and an unreadable outbox policy cannot hide a switch.
        let real = RealPorts::new(OutboxPath::default_path(), store);
        list_pending_switches(&real.ports(), &workspace)
    })
    .await
}

/// Run `list` on the blocking pool, as `switch_list_pending` lists.
///
/// # Errors
///
/// `list`'s own errors; `checkpoint-store-unavailable` when its task
/// panicked or was cancelled.
async fn list_off_thread<List>(list: List) -> Result<SwitchPendingDto, ShellError>
where
    List: FnOnce() -> Result<SwitchPendingDto, ShellError> + Send + 'static,
{
    run_blocking(
        task_panicked(
            ShellErrorCode::CheckpointStoreUnavailable,
            "the pending switches could not be listed",
        ),
        list,
    )
    .await?
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};

    use omnifrons_adapters::{
        FsCheckpointStore, FsDefinitionTree, FsWorkspaceInventory, Sha2Hasher,
    };
    use omnifrons_app::switch::{
        CheckpointId, CheckpointStore, CheckpointStoreError, RestartRequest, SwitchOutcome,
        SwitchPorts, SwitchReason, SwitchState,
    };
    use omnifrons_app::workspace_inventory::{
        InventoryBounds, WorkspaceInventory, WorkspaceInventoryError,
    };
    use omnifrons_app::{
        Clock, ProcessId, ProcessSpec, ProcessStatus, ProcessSupervisor, ProcessTerminalState,
        SupervisorError, WorkspaceRoot,
    };
    use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
    use omnifrons_domain::outbox::{OutboxPath, RunId};
    use omnifrons_domain::switch_checkpoint::Inventory;

    use super::{
        RunningProcesses, SlotClaim, SwitchBounds, SwitchRequest, begin_step, cancel_off_thread,
        cancel_switch, conclude_restart, list_off_thread, list_pending_switches, mark_spawn,
        parse_checkpoint_id, plan_restart, prepare_switch, record_off_thread, record_spawn,
        slot_refused, switch_error,
    };
    use crate::adapter_state::{LaunchOrigin, RunTracker, SlotRefusal, TrackedRun};
    use crate::ipc::dto::{
        ProcessIdDto, ShellError, ShellErrorCode, ShellErrorDetail, SwitchCheckpointStateTag,
        SwitchConsistencyDto, SwitchOutcomeTag, SwitchReasonTag, SwitchRestartResultDto,
    };
    use crate::ipc::publication::RunActivity;

    /// What happened, in order, across the fakes.
    type Log = Arc<Mutex<Vec<&'static str>>>;

    fn events(log: &Log) -> Vec<&'static str> {
        log.lock().expect("log").clone()
    }

    /// A drop-guard temp directory holding a workspace and an app data dir.
    struct Fixture {
        root: PathBuf,
        tree: FsDefinitionTree,
        hasher: Sha2Hasher,
        clock: FixedClock,
        store: FsCheckpointStore,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "omnifrons-switch-ipc-{}-{label}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(root.join("workspace")).expect("workspace");
            std::fs::create_dir_all(root.join("data")).expect("data");
            std::fs::write(root.join("workspace/notes.txt"), "hello").expect("file");
            std::fs::write(root.join("workspace/AGENTS.md"), "# Agent\n").expect("definition");
            Self {
                store: FsCheckpointStore::under(&root.join("data")),
                root,
                tree: FsDefinitionTree::new(None),
                hasher: Sha2Hasher::new(),
                clock: FixedClock,
            }
        }

        fn workspace_path(&self) -> PathBuf {
            self.root.join("workspace")
        }

        fn workspace(&self) -> WorkspaceRoot {
            WorkspaceRoot::new(self.workspace_path()).expect("valid workspace")
        }

        fn ports<'a>(&'a self, inventory: &'a dyn WorkspaceInventory) -> SwitchPorts<'a> {
            SwitchPorts {
                tree: &self.tree,
                hasher: &self.hasher,
                inventory,
                clock: &self.clock,
                store: &self.store,
            }
        }

        fn checkpoint_files(&self) -> usize {
            std::fs::read_dir(self.store.dir()).map_or(0, |entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .ends_with(FsCheckpointStore::EXTENSION)
                    })
                    .count()
            })
        }

        fn outcome(&self, id: &str) -> Option<String> {
            let file = self
                .store
                .dir()
                .join(format!("{id}.{}", FsCheckpointStore::OUTCOME_EXTENSION));
            std::fs::read_to_string(file).ok()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000)
        }
    }

    /// The real inventory, logging each take and running `check` first.
    struct RecordingInventory<'a> {
        inner: FsWorkspaceInventory,
        log: Log,
        check: Box<dyn Fn() + 'a>,
    }

    impl<'a> RecordingInventory<'a> {
        fn new(log: &Log, check: impl Fn() + 'a) -> Self {
            Self {
                inner: FsWorkspaceInventory::new(OutboxPath::default_path()),
                log: Arc::clone(log),
                check: Box::new(check),
            }
        }
    }

    impl WorkspaceInventory for RecordingInventory<'_> {
        fn take(&self, root: &WorkspaceRoot) -> Result<Inventory, WorkspaceInventoryError> {
            (self.check)();
            self.log.lock().expect("log").push("inventory");
            self.inner.take(root)
        }
    }

    /// What the stopped run's forwarder does after the stop.
    #[derive(Debug, Clone, Copy)]
    enum Forwarder {
        /// It records the run finished, with this observed terminal state.
        Finishes(Option<ProcessTerminalState>),
        /// It never finishes.
        Hangs,
    }

    /// A supervisor whose stop plays the stopped run's forwarder: 30 ms
    /// later it records the run finished, as the forwarder does once it
    /// drains the run, or never does. `running` is what it reports
    /// running; a stop takes the stopped process out of it unless
    /// `stop_leaves_running`.
    struct FakeSupervisor {
        log: Log,
        tracker: RunTracker,
        workspace: WorkspaceRoot,
        observed: Forwarder,
        running: Vec<ProcessId>,
        stop_leaves_running: bool,
        /// The stop answers an error, as for a process the supervisor no
        /// longer knows, after doing what it does.
        stop_errors: bool,
        finisher: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeSupervisor {
        /// Nothing running.
        fn new(log: &Log, tracker: &RunTracker, fixture: &Fixture) -> Self {
            Self {
                log: Arc::clone(log),
                tracker: tracker.clone(),
                workspace: fixture.workspace(),
                observed: Forwarder::Finishes(Some(ProcessTerminalState::Killed)),
                running: Vec::new(),
                stop_leaves_running: false,
                stop_errors: false,
                finisher: None,
            }
        }

        /// The outgoing run's process running.
        fn live(log: &Log, tracker: &RunTracker, fixture: &Fixture) -> Self {
            let mut supervisor = Self::new(log, tracker, fixture);
            supervisor.running = vec![outgoing_run(fixture).process];
            supervisor
        }

        fn join(&mut self) {
            if let Some(finisher) = self.finisher.take() {
                finisher.join().expect("finisher");
            }
        }
    }

    impl ProcessSupervisor for FakeSupervisor {
        fn spawn(&mut self, _spec: ProcessSpec) -> Result<ProcessId, SupervisorError> {
            panic!("a switch prepare never spawns")
        }

        fn stop(
            &mut self,
            id: ProcessId,
            _deadline: Duration,
        ) -> Result<ProcessTerminalState, SupervisorError> {
            self.log.lock().expect("log").push("stop");
            let live = self
                .tracker
                .latest_live_in(&self.workspace)
                .expect("a live run to stop");
            assert_eq!(live.process, id, "the live run's own process is stopped");
            if !self.stop_leaves_running {
                self.running.retain(|running| *running != id);
            }
            if let Forwarder::Finishes(terminal) = self.observed {
                let tracker = self.tracker.clone();
                let log = Arc::clone(&self.log);
                self.finisher = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    log.lock().expect("log").push("finished");
                    tracker.record_finished(&live.run_id, terminal);
                }));
            }
            if self.stop_errors {
                return Err(SupervisorError::UnknownProcess);
            }
            Ok(ProcessTerminalState::Killed)
        }

        fn observe(&self, _id: ProcessId) -> Option<ProcessStatus> {
            None
        }
    }

    impl RunningProcesses for FakeSupervisor {
        fn running(&self) -> Vec<ProcessId> {
            self.running.clone()
        }
    }

    /// No supervised process is running.
    struct Idle;

    impl RunActivity for Idle {
        fn any_running(&self) -> bool {
            false
        }
    }

    /// A supervised process is running.
    struct Busy;

    impl RunActivity for Busy {
        fn any_running(&self) -> bool {
            true
        }
    }

    const BOUNDS: SwitchBounds = SwitchBounds {
        stop_deadline: Duration::from_secs(1),
        observe: Duration::from_secs(5),
    };

    const OUTGOING_PROMPT: &str = "fix the parser";

    fn outgoing_run(fixture: &Fixture) -> TrackedRun {
        TrackedRun {
            process: ProcessId(4242),
            run_id: RunId::new("run-1790000000-0-0").expect("run id"),
            adapter: AdapterId::parse("stream-json-cli").expect("adapter"),
            prompt: AgentPrompt::new(OUTGOING_PROMPT).expect("prompt"),
            workspace: fixture.workspace(),
        }
    }

    fn request(fixture: &Fixture) -> SwitchRequest {
        SwitchRequest {
            workspace: fixture.workspace(),
            target: AdapterId::parse("claude-code").expect("adapter"),
            chosen_host: None,
        }
    }

    /// A prepare as `switch_prepare` runs it: the slot first, then the step.
    fn prepare(
        supervisor: &mut FakeSupervisor,
        tracker: &RunTracker,
        ports: &SwitchPorts<'_>,
        request: SwitchRequest,
        bounds: SwitchBounds,
    ) -> Result<crate::ipc::dto::SwitchPrepareDto, ShellError> {
        let slot = begin_step(tracker)?;
        prepare_switch(supervisor, &slot, tracker, ports, request, bounds)
    }

    /// The facts of the checkpoint stored under `id`, reopened.
    fn stored_facts(
        fixture: &Fixture,
        id: &str,
    ) -> omnifrons_domain::switch_checkpoint::CheckpointFacts {
        let id = omnifrons_app::switch::CheckpointId::new(id).expect("id");
        let text = fixture.store.load(&id).expect("stored");
        omnifrons_app::switch_checkpoint::open(&text, &fixture.hasher)
            .expect("sealed")
            .facts()
            .clone()
    }

    // -- switch_prepare --

    #[test]
    fn a_live_run_is_stopped_and_its_end_observed_before_the_inventory() {
        let fixture = Fixture::new("stop-first");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {
            assert_eq!(
                tracker.latest_live_in(&fixture.workspace()),
                None,
                "the run has ended first"
            );
            assert!(
                tracker.begin_launch(&LaunchOrigin::User).is_err(),
                "no Start can interleave with the inventory"
            );
            assert!(tracker.begin_switch().is_err(), "nor another switch");
            assert!(
                tracker.begin_workspace_change().is_err(),
                "nor a workspace pick"
            );
        });

        let prepared = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect("prepared");
        supervisor.join();

        assert_eq!(events(&log), ["stop", "finished", "inventory"]);
        assert_eq!(prepared.schema, "omnifrons.switch-prepare/1");
        assert_eq!(prepared.state, SwitchCheckpointStateTag::Prepared);
        assert_eq!(prepared.reasons, Vec::<SwitchReasonTag>::new());
        assert_eq!(prepared.switch_check.adapter, "claude-code");
        assert_eq!(
            prepared
                .switch_check
                .reference
                .as_ref()
                .map(|r| r.path.as_str()),
            Some("AGENTS.md")
        );
        let facts = stored_facts(&fixture, &prepared.checkpoint_id);
        assert_eq!(facts.outgoing.adapter.as_str(), "stream-json-cli");
        assert_eq!(facts.outgoing.run, Some(outgoing_run(&fixture).run_id));
        assert_eq!(facts.outgoing.terminal, Some(ProcessTerminalState::Killed));
        assert_eq!(
            facts.goal.as_ref().map(AgentPrompt::as_str),
            Some(OUTGOING_PROMPT)
        );
        assert_eq!(fixture.checkpoint_files(), 1);
        assert!(tracker.begin_switch().is_ok(), "the slot is free again");
    }

    #[test]
    fn a_stop_whose_end_is_never_observed_gives_an_uncertain_checkpoint() {
        let fixture = Fixture::new("stop-timeout");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        supervisor.observed = Forwarder::Hangs;
        let inventory = RecordingInventory::new(&log, || {});
        let bounds = SwitchBounds {
            observe: Duration::from_millis(50),
            ..BOUNDS
        };

        let prepared = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            bounds,
        )
        .expect("an uncertain checkpoint is still saved");

        assert_eq!(events(&log), ["stop", "inventory"]);
        assert_eq!(prepared.state, SwitchCheckpointStateTag::Uncertain);
        assert_eq!(prepared.reasons, [SwitchReasonTag::RunNotTerminal]);
        let facts = stored_facts(&fixture, &prepared.checkpoint_id);
        assert_eq!(facts.outgoing.run, Some(outgoing_run(&fixture).run_id));
        assert_eq!(facts.outgoing.terminal, None, "no terminal state is faked");
    }

    #[test]
    fn an_end_with_orphan_risk_gives_descendants_unproven() {
        let fixture = Fixture::new("orphan");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        supervisor.observed = Forwarder::Finishes(Some(ProcessTerminalState::OrphanRiskUncertain));
        let inventory = RecordingInventory::new(&log, || {});

        let prepared = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect("prepared");
        supervisor.join();

        assert_eq!(prepared.state, SwitchCheckpointStateTag::Uncertain);
        assert_eq!(prepared.reasons, [SwitchReasonTag::DescendantsUnproven]);
    }

    #[test]
    fn with_no_live_run_the_last_finished_run_is_switched_from_without_a_stop() {
        let fixture = Fixture::new("last-finished");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        tracker.record_finished(
            &outgoing_run(&fixture).run_id,
            Some(ProcessTerminalState::Exited { code: Some(0) }),
        );
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {});

        let prepared = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect("prepared");

        assert_eq!(events(&log), ["inventory"], "nothing is stopped");
        assert_eq!(prepared.state, SwitchCheckpointStateTag::Prepared);
        let facts = stored_facts(&fixture, &prepared.checkpoint_id);
        assert_eq!(
            facts.outgoing.terminal,
            Some(ProcessTerminalState::Exited { code: Some(0) })
        );
        assert_eq!(
            facts.goal.as_ref().map(AgentPrompt::as_str),
            Some(OUTGOING_PROMPT)
        );
    }

    #[test]
    fn with_no_run_at_all_prepare_is_refused_and_saves_nothing() {
        let fixture = Fixture::new("no-run");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {});

        let error = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect_err("no run to switch from");

        assert_eq!(error.code, ShellErrorCode::NoRunToSwitch);
        assert_eq!(error.message, "no run to switch from");
        assert_eq!(events(&log), Vec::<&str>::new());
        assert_eq!(fixture.checkpoint_files(), 0);
    }

    /// B1: a run in project A that finished, then project B picked: a
    /// prepare in B must not switch from A's run or carry A's goal.
    #[test]
    fn a_run_finished_in_project_a_is_not_switched_from_after_picking_project_b() {
        let project_a = Fixture::new("project-a");
        let project_b = Fixture::new("project-b");
        let device = Fixture::new("device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication = crate::publication_state::PublicationState::under(&device.root);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        let pick = |fixture: &Fixture| {
            crate::ipc::commands::pick_workspace(
                &adapter_state,
                &outbox_state,
                &publication,
                &wrong_root,
                fixture.workspace(),
            )
            .expect("picked")
        };
        let tracker = adapter_state.runs.clone();
        pick(&project_a);
        tracker.record_live(outgoing_run(&project_a));
        tracker.record_finished(
            &outgoing_run(&project_a).run_id,
            Some(ProcessTerminalState::Exited { code: Some(0) }),
        );

        pick(&project_b);

        let log: Log = Log::default();
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &project_b);
        let inventory = RecordingInventory::new(&log, || {});
        let error = prepare(
            &mut supervisor,
            &tracker,
            &project_b.ports(&inventory),
            request(&project_b),
            BOUNDS,
        )
        .expect_err("project A's run is not B's to switch from");
        assert_eq!(error.code, ShellErrorCode::NoRunToSwitch);
        assert_eq!(events(&log), Vec::<&str>::new());
        assert_eq!(project_b.checkpoint_files(), 0);
        assert_eq!(
            tracker.last_finished_in(&project_a.workspace()),
            None,
            "the pick dropped the finished records"
        );
    }

    /// B1, without a pick: a finished run of another workspace is never
    /// the one switched from.
    #[test]
    fn a_finished_run_of_another_workspace_is_never_switched_from() {
        let project_a = Fixture::new("other-a");
        let project_b = Fixture::new("other-b");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&project_a));
        tracker.record_finished(
            &outgoing_run(&project_a).run_id,
            Some(ProcessTerminalState::Killed),
        );
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &project_b);
        let inventory = RecordingInventory::new(&log, || {});

        let error = prepare(
            &mut supervisor,
            &tracker,
            &project_b.ports(&inventory),
            request(&project_b),
            BOUNDS,
        )
        .expect_err("refused");

        assert_eq!(error.code, ShellErrorCode::NoRunToSwitch);
        assert_eq!(events(&log), Vec::<&str>::new());
    }

    /// A1: with anything running besides the one live run of this
    /// workspace, a prepare refuses before it stops anything.
    #[test]
    fn a_prepare_is_refused_without_stopping_anything_while_another_process_runs() {
        let fixture = Fixture::new("others-running");
        let other = Fixture::new("others-running-elsewhere");
        let untracked = ProcessId(99);
        let cases: [(&str, Vec<TrackedRun>, Vec<ProcessId>); 3] = [
            (
                "an untracked process beside the live run",
                vec![outgoing_run(&fixture)],
                vec![outgoing_run(&fixture).process, untracked],
            ),
            (
                "an untracked process and no live run",
                Vec::new(),
                vec![untracked],
            ),
            (
                "a live run of another workspace",
                vec![TrackedRun {
                    process: untracked,
                    run_id: RunId::new("run-1790000000-0-9").expect("run id"),
                    ..outgoing_run(&other)
                }],
                vec![untracked],
            ),
        ];
        for (case, live, running) in cases {
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            for run in &live {
                tracker.record_live(run.clone());
            }
            let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
            supervisor.running = running.clone();
            let inventory = RecordingInventory::new(&log, || {});

            let error = prepare(
                &mut supervisor,
                &tracker,
                &fixture.ports(&inventory),
                request(&fixture),
                BOUNDS,
            )
            .expect_err(case);

            assert_eq!(error.code, ShellErrorCode::RunActive, "{case}");
            assert_eq!(events(&log), Vec::<&str>::new(), "{case}: nothing stopped");
            assert_eq!(supervisor.running, running, "{case}");
            assert_eq!(fixture.checkpoint_files(), 0, "{case}");
            for run in live {
                assert_eq!(
                    tracker.latest_live_in(&run.workspace),
                    Some(run),
                    "{case}: still live"
                );
            }
        }
    }

    #[test]
    fn a_prepare_is_refused_while_another_switch_step_holds_the_slot() {
        let fixture = Fixture::new("busy-switch");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {});
        let held = tracker.begin_switch().expect("the first prepare");

        let error = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect_err("refused");

        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(error.message, "a model switch is already in progress");
        assert_eq!(events(&log), Vec::<&str>::new(), "nothing stopped");
        assert_eq!(fixture.checkpoint_files(), 0);
        assert_eq!(
            tracker.latest_live_in(&fixture.workspace()),
            Some(outgoing_run(&fixture))
        );
        drop(held);
    }

    #[test]
    fn a_prepare_is_refused_while_a_start_is_being_launched() {
        let fixture = Fixture::new("busy-launch");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {});
        let launch = tracker.begin_launch(&LaunchOrigin::User).expect("a Start");

        let error = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect_err("refused");

        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(
            error.message,
            "a run is being launched; switch once it has started"
        );
        assert_eq!(events(&log), Vec::<&str>::new(), "nothing stopped");
        assert_eq!(fixture.checkpoint_files(), 0);
        drop(launch);
    }

    #[test]
    fn a_prepare_is_refused_when_the_stopped_process_still_runs_after_the_stop() {
        let fixture = Fixture::new("still-running");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        let mut supervisor = FakeSupervisor::live(&log, &tracker, &fixture);
        supervisor.stop_leaves_running = true;
        let inventory = RecordingInventory::new(&log, || {});

        let error = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request(&fixture),
            BOUNDS,
        )
        .expect_err("refused");
        supervisor.join();

        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(events(&log), ["stop", "finished"], "no inventory is taken");
        assert_eq!(fixture.checkpoint_files(), 0);
    }

    #[test]
    fn a_workspace_that_cannot_be_inventoried_saves_nothing() {
        let fixture = Fixture::new("unreadable");
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(&fixture));
        tracker.record_finished(
            &outgoing_run(&fixture).run_id,
            Some(ProcessTerminalState::Killed),
        );
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
        let inventory = RecordingInventory::new(&log, || {});
        let request = request(&fixture);
        std::fs::remove_dir_all(fixture.workspace_path()).expect("remove the workspace");

        let error = prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(&inventory),
            request,
            BOUNDS,
        )
        .expect_err("no inventory");

        assert_eq!(error.code, ShellErrorCode::InventoryUnavailable);
        assert_eq!(fixture.checkpoint_files(), 0);
    }

    // -- switch_restart and switch_cancel --

    /// A prepared checkpoint switched from a finished run: `prepared`.
    fn prepare_from_finished(fixture: &Fixture) -> String {
        prepared_from_finished(fixture).checkpoint_id
    }

    /// The payload of [`prepare_from_finished`]'s prepare.
    fn prepared_from_finished(fixture: &Fixture) -> crate::ipc::dto::SwitchPrepareDto {
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let prepared = prepared_with(fixture, &inventory);
        assert_eq!(prepared.state, SwitchCheckpointStateTag::Prepared);
        prepared
    }

    /// The payload of a prepare switched from a finished run whose
    /// workspace `inventory` takes.
    fn prepared_with(
        fixture: &Fixture,
        inventory: &dyn WorkspaceInventory,
    ) -> crate::ipc::dto::SwitchPrepareDto {
        let log: Log = Log::default();
        let tracker = RunTracker::default();
        tracker.record_live(outgoing_run(fixture));
        tracker.record_finished(
            &outgoing_run(fixture).run_id,
            Some(ProcessTerminalState::Killed),
        );
        let mut supervisor = FakeSupervisor::new(&log, &tracker, fixture);
        prepare(
            &mut supervisor,
            &tracker,
            &fixture.ports(inventory),
            request(fixture),
            BOUNDS,
        )
        .expect("prepared")
    }

    fn restart_request(fixture: &Fixture, id: &str, prompt: &str) -> RestartRequest {
        RestartRequest {
            id: parse_checkpoint_id(id).expect("id"),
            workspace: fixture.workspace(),
            prompt: AgentPrompt::new(prompt).expect("prompt"),
        }
    }

    /// What one restart spawned, through a fake spawn answering `answer`,
    /// and whether the slot was free once it answered.
    struct Restarted {
        dto: crate::ipc::dto::SwitchRestartDto,
        spawned: Vec<(AdapterId, AgentPrompt)>,
        slot_free_after: bool,
    }

    fn restart(
        fixture: &Fixture,
        id: &str,
        start_anyway: bool,
        answer: Result<ProcessIdDto, ShellError>,
    ) -> Restarted {
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let plan = plan_restart(&Idle, &ports, restart_request(fixture, id, "now add tests"))
            .expect("plan");
        let spawned = RefCell::new(Vec::new());
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let dto = tauri::async_runtime::block_on(conclude_restart(
            plan,
            start_anyway,
            slot,
            AgentPrompt::new("now add tests").expect("prompt"),
            |_adapter, _prompt| std::future::ready(Ok(())),
            |plan| std::future::ready(mark_spawn(&ports, &plan)),
            |adapter, prompt, origin| {
                assert!(
                    tracker.begin_launch(&origin).is_ok(),
                    "the launch is the step's own"
                );
                spawned.borrow_mut().push((adapter, prompt));
                std::future::ready(answer)
            },
            |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
        ))
        .expect("the restart is cleared to spawn");
        Restarted {
            dto,
            spawned: spawned.into_inner(),
            slot_free_after: tracker.begin_switch().is_ok(),
        }
    }

    #[test]
    fn a_ready_plan_spawns_the_target_with_the_brief_and_records_claimed() {
        let fixture = Fixture::new("ready");
        let id = prepare_from_finished(&fixture);

        let restarted = restart(&fixture, &id, false, Ok(ProcessIdDto(7)));

        let dto = restarted.dto;
        assert_eq!(dto.schema, "omnifrons.switch-restart/1");
        assert_eq!(dto.checkpoint_id, id);
        assert_eq!(
            dto.result,
            SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Claimed,
                process: ProcessIdDto(7),
            }
        );
        assert_eq!(dto.reasons, Vec::<SwitchReasonTag>::new());
        assert_eq!(dto.consistency, SwitchConsistencyDto::Consistent);
        assert!(!dto.brief.is_empty());
        let [(adapter, prompt)] = restarted.spawned.as_slice() else {
            panic!("exactly one spawn: {:?}", restarted.spawned);
        };
        assert_eq!(adapter.as_str(), "claude-code");
        assert!(
            prompt.as_str().starts_with(&dto.brief),
            "the brief comes first"
        );
        assert!(prompt.as_str().ends_with("now add tests"));
        assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"));
        assert!(
            restarted.slot_free_after,
            "a launch that ended frees the slot"
        );
    }

    /// B2: a switch whose target then switches again: the second
    /// checkpoint's goal is the user's prompt of the first restart, never
    /// the composed brief and prompt the target was started with.
    #[test]
    fn a_second_switch_takes_the_users_prompt_as_its_goal_not_the_first_brief() {
        let fixture = Fixture::new("second-switch");
        let tracker = RunTracker::default();
        let log: Log = Log::default();
        tracker.record_live(outgoing_run(&fixture));
        tracker.record_finished(
            &outgoing_run(&fixture).run_id,
            Some(ProcessTerminalState::Killed),
        );
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
        let first = prepare(&mut supervisor, &tracker, &ports, request(&fixture), BOUNDS)
            .expect("first prepare");

        // The restart as `switch_restart` runs it: the slot held, the
        // user's prompt as the launch's goal, the launch recorded as
        // `spawn_adapter_harness` records it.
        let user_prompt = AgentPrompt::new("now add tests").expect("prompt");
        let step = begin_step(&tracker).expect("slot");
        let plan = plan_restart(
            &Idle,
            &ports,
            RestartRequest {
                id: parse_checkpoint_id(&first.checkpoint_id).expect("id"),
                workspace: fixture.workspace(),
                prompt: user_prompt.clone(),
            },
        )
        .expect("plan");
        let target_run = RunId::new("run-1790000001-0-0").expect("run id");
        let dto = tauri::async_runtime::block_on(conclude_restart(
            plan,
            false,
            step,
            user_prompt,
            |_adapter, _prompt| std::future::ready(Ok(())),
            |plan| std::future::ready(mark_spawn(&ports, &plan)),
            |adapter, prompt, origin| {
                let _launch = tracker.begin_launch(&origin).expect("its own launch");
                tracker.record_live(TrackedRun::launched(
                    &origin,
                    ProcessId(77),
                    target_run.clone(),
                    adapter,
                    &prompt,
                    fixture.workspace(),
                ));
                std::future::ready(Ok(ProcessIdDto(77)))
            },
            |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
        ))
        .expect("the restart is cleared to spawn");
        assert!(matches!(
            dto.result,
            SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Claimed,
                ..
            }
        ));
        tracker.record_finished(&target_run, Some(ProcessTerminalState::Killed));

        let second = prepare(&mut supervisor, &tracker, &ports, request(&fixture), BOUNDS)
            .expect("second prepare");

        let facts = stored_facts(&fixture, &second.checkpoint_id);
        assert_eq!(facts.outgoing.run, Some(target_run));
        assert_eq!(facts.outgoing.adapter.as_str(), "claude-code");
        assert_eq!(
            facts.goal.as_ref().map(AgentPrompt::as_str),
            Some("now add tests")
        );
        assert!(!dto.brief.is_empty());
        assert!(
            !facts
                .goal
                .as_ref()
                .is_some_and(|goal| goal.as_str().contains(dto.brief.as_str())),
            "the first brief is not the second goal"
        );
    }

    #[test]
    fn an_uncertain_plan_without_start_anyway_does_not_spawn_and_records_nothing() {
        let fixture = Fixture::new("review");
        let id = prepare_from_finished(&fixture);
        std::fs::write(fixture.workspace_path().join("new.txt"), "added").expect("change");

        let restarted = restart(&fixture, &id, false, Ok(ProcessIdDto(7)));

        let dto = restarted.dto;
        assert_eq!(dto.result, SwitchRestartResultDto::NeedsReview);
        assert_eq!(dto.reasons, [SwitchReasonTag::WorkspaceChanged]);
        assert_eq!(
            dto.consistency,
            SwitchConsistencyDto::Changed {
                added: 1,
                removed: 0,
                modified: 0,
            }
        );
        assert!(dto.brief.contains("new.txt"), "{}", dto.brief);
        assert!(restarted.spawned.is_empty(), "nothing was spawned");
        assert_eq!(fixture.outcome(&id), None, "no outcome was recorded");
        assert!(restarted.slot_free_after, "an early return frees the slot");
    }

    #[test]
    fn an_uncertain_plan_started_anyway_spawns_and_records_uncertain() {
        let fixture = Fixture::new("anyway");
        let id = prepare_from_finished(&fixture);
        std::fs::write(fixture.workspace_path().join("notes.txt"), "edited").expect("change");

        let restarted = restart(&fixture, &id, true, Ok(ProcessIdDto(9)));

        let dto = restarted.dto;
        assert_eq!(
            dto.result,
            SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Uncertain,
                process: ProcessIdDto(9),
            }
        );
        assert_eq!(dto.reasons, [SwitchReasonTag::WorkspaceChanged]);
        assert_eq!(restarted.spawned.len(), 1);
        assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
        assert!(restarted.slot_free_after, "a failed launch frees the slot");
    }

    #[test]
    fn a_failed_spawn_records_uncertain_and_returns_the_spawn_error() {
        let fixture = Fixture::new("spawn-failed");
        let id = prepare_from_finished(&fixture);
        let refusal = ShellError::new(ShellErrorCode::Unapproved, "no approval is on record");

        let restarted = restart(&fixture, &id, false, Err(refusal.clone()));

        let dto = restarted.dto;
        assert_eq!(
            dto.result,
            SwitchRestartResultDto::SpawnFailed {
                outcome: SwitchOutcomeTag::Uncertain,
                error: refusal,
            }
        );
        assert_eq!(restarted.spawned.len(), 1);
        assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
        assert!(restarted.slot_free_after, "a failed launch frees the slot");
    }

    /// P1: a launch answered `launch-timed-out` goes on in the watchdog's
    /// late task, which keeps the launch and with it the step's origin.
    /// The switch is recorded `uncertain`, never `claimed`, and the slot
    /// stays held until that task ends: a Start, a pick and another step
    /// are refused meanwhile, and all are allowed once it has ended.
    #[test]
    fn a_timed_out_switch_launch_keeps_the_slot_until_its_late_task_ends() {
        let fixture = Fixture::new("timed-out");
        let id = prepare_from_finished(&fixture);
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let plan = plan_restart(
            &Idle,
            &ports,
            restart_request(&fixture, &id, "now add tests"),
        )
        .expect("plan");
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let timed_out = ShellError::new(
            ShellErrorCode::LaunchTimedOut,
            "the launch did not finish within 30 s; last step reached: `gate`",
        );
        let (release, released) = std::sync::mpsc::channel::<()>();
        let mut late = None;

        let dto = tauri::async_runtime::block_on(conclude_restart(
            plan,
            false,
            slot,
            AgentPrompt::new("now add tests").expect("prompt"),
            |_adapter, _prompt| std::future::ready(Ok(())),
            |plan| std::future::ready(mark_spawn(&ports, &plan)),
            |_adapter, _prompt, origin| {
                late = Some(std::thread::spawn(move || {
                    let _origin = origin;
                    let _ = released.recv();
                }));
                std::future::ready(Err(timed_out.clone()))
            },
            |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
        ))
        .expect("the restart is cleared to spawn");

        assert_eq!(
            dto.result,
            SwitchRestartResultDto::SpawnFailed {
                outcome: SwitchOutcomeTag::Uncertain,
                error: timed_out.clone(),
            }
        );
        assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
        assert_eq!(
            tracker.begin_launch(&LaunchOrigin::User).err(),
            Some(SlotRefusal::SwitchInProgress),
            "a Start is refused while the late task runs"
        );
        assert_eq!(
            tracker.begin_workspace_change().err(),
            Some(SlotRefusal::SwitchInProgress),
            "a pick is refused while the late task runs"
        );
        assert_eq!(
            tracker.begin_switch().err(),
            Some(SlotRefusal::SwitchInProgress),
            "another step is refused while the late task runs"
        );

        release.send(()).expect("the late task still runs");
        late.expect("a late task")
            .join()
            .expect("the late task ends");
        assert!(tracker.begin_launch(&LaunchOrigin::User).is_ok());
        assert!(tracker.begin_workspace_change().is_ok());
        assert!(tracker.begin_switch().is_ok(), "the slot is free");
    }

    /// A panic after the spawn (here, while recording the outcome) unwinds
    /// both the step's share and the launch's: the slot is freed.
    #[test]
    fn a_panic_after_the_spawn_frees_the_slot() {
        let fixture = Fixture::new("panic-record");
        let id = prepare_from_finished(&fixture);
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let plan = plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go")).expect("plan");
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");

        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(Ok(())),
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |_adapter, _prompt, _origin| std::future::ready(Ok(ProcessIdDto(7))),
                |_plan, _started| -> std::future::Ready<Result<SwitchOutcome, ShellError>> {
                    panic!("the outcome write panicked")
                },
            ))
        }));

        assert!(unwound.is_err(), "the panic reached the caller");
        assert!(tracker.begin_switch().is_ok(), "the slot is free");
        assert_eq!(fixture.outcome(&id), None);
    }

    /// The real store, except that recording an outcome panics.
    struct PanicsOnRecord(FsCheckpointStore);

    impl CheckpointStore for PanicsOnRecord {
        fn save(&self, sealed: &str) -> Result<CheckpointId, CheckpointStoreError> {
            self.0.save(sealed)
        }

        fn load(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError> {
            self.0.load(id)
        }

        fn outcome(
            &self,
            id: &CheckpointId,
        ) -> Result<Option<SwitchOutcome>, CheckpointStoreError> {
            self.0.outcome(id)
        }

        fn record_outcome(
            &self,
            _id: &CheckpointId,
            _outcome: SwitchOutcome,
        ) -> Result<(), CheckpointStoreError> {
            panic!("the outcome write panicked")
        }

        fn mark_started(&self, id: &CheckpointId) -> Result<(), CheckpointStoreError> {
            self.0.mark_started(id)
        }

        fn is_started(&self, id: &CheckpointId) -> Result<bool, CheckpointStoreError> {
            self.0.is_started(id)
        }

        fn list(&self) -> Result<Vec<CheckpointId>, CheckpointStoreError> {
            self.0.list()
        }
    }

    /// A panic in `switch_restart`'s outcome-recording task, after the
    /// spawn, settles the command through the record-error branch: the
    /// spawned target is reported started with the outcome `uncertain`,
    /// nothing is recorded, and the slot is free. Re-panicking instead
    /// would leave the command's promise unsettled.
    #[test]
    fn a_panic_in_the_outcome_record_task_settles_the_restart_as_uncertain() {
        let fixture = Fixture::new("panic-record-task");
        let id = prepare_from_finished(&fixture);
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let plan = plan_restart(
            &Idle,
            &fixture.ports(&inventory),
            restart_request(&fixture, &id, "go"),
        )
        .expect("plan");
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let store = PanicsOnRecord(fixture.store.clone());
        let ports = fixture.ports(&inventory);

        let dto = tauri::async_runtime::block_on(conclude_restart(
            plan,
            false,
            slot,
            AgentPrompt::new("go").expect("prompt"),
            |_adapter, _prompt| std::future::ready(Ok(())),
            |plan| std::future::ready(mark_spawn(&ports, &plan)),
            |_adapter, _prompt, _origin| std::future::ready(Ok(ProcessIdDto(7))),
            |plan, started| {
                record_off_thread(move || {
                    let tree = FsDefinitionTree::new(None);
                    let hasher = Sha2Hasher::new();
                    let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
                    let ports = SwitchPorts {
                        tree: &tree,
                        hasher: &hasher,
                        inventory: &inventory,
                        clock: &FixedClock,
                        store: &store,
                    };
                    record_spawn(&ports, &plan, started)
                })
            },
        ))
        .expect("the restart is cleared to spawn");

        assert_eq!(
            dto.result,
            SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Uncertain,
                process: ProcessIdDto(7),
            }
        );
        assert_eq!(fixture.outcome(&id), None, "no outcome is recorded");
        assert!(tracker.begin_switch().is_ok(), "the slot is free");
    }

    /// The prepare says how many bytes the startup brief adds ahead of the
    /// prompt: over an unchanged workspace the restart's composed prompt
    /// is exactly that plus the prompt's own bytes, so a prompt filling the
    /// rest of the cap is the largest the restart accepts.
    #[test]
    fn the_prepare_reports_the_bytes_the_brief_adds_ahead_of_the_prompt() {
        let fixture = Fixture::new("brief-bytes");
        let prepared = prepared_from_finished(&fixture);
        let brief_bytes = prepared
            .brief_bytes
            .expect("a prepare that opens a checkpoint says it");
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let id = &prepared.checkpoint_id;
        let plan =
            |prompt: &str| plan_restart(&Idle, &ports, restart_request(&fixture, id, prompt));

        let sample = "now add tests, then the docs: déjà vu";
        let composed = plan(sample).expect("plan");
        assert_eq!(composed.prompt().as_str().len(), brief_bytes + sample.len());

        let room = AgentPrompt::MAX_BYTES - brief_bytes;
        assert!(plan(&"a".repeat(room)).is_ok(), "the rest of the cap fits");
        assert_eq!(
            plan(&"a".repeat(room + 1)).expect_err("one byte more").code,
            ShellErrorCode::PromptTooLarge
        );
        assert_eq!(fixture.outcome(id), None, "planning records nothing");
    }

    /// `briefBytes` is optional on the wire: a number when known, and left
    /// out, never `null`, when not, which is what a renderer falling back
    /// to the prompt-only check reads.
    #[test]
    fn brief_bytes_is_left_out_of_the_wire_when_unknown() {
        let fixture = Fixture::new("brief-bytes-wire");
        let prepared = prepared_from_finished(&fixture);
        let brief_bytes = prepared.brief_bytes.expect("known");

        let known = serde_json::to_value(&prepared).expect("serializes");
        let unknown = serde_json::to_value(crate::ipc::dto::SwitchPrepareDto {
            brief_bytes: None,
            ..prepared
        })
        .expect("serializes");

        assert_eq!(known["briefBytes"], serde_json::json!(brief_bytes));
        assert!(unknown.get("briefBytes").is_none(), "{unknown}");
        assert!(
            unknown.get("checkpointId").is_some(),
            "the rest is unchanged"
        );
    }

    /// `inventoryGap` names the first gap of an incomplete inventory, its
    /// `path` left out for a kind that has none, and the key itself is left
    /// out, never `null`, for a complete inventory.
    #[test]
    fn the_prepare_names_the_inventory_gap_and_omits_it_when_complete() {
        let fixture = Fixture::new("gap-wire");
        let complete = serde_json::to_value(prepared_from_finished(&fixture)).expect("serializes");
        assert!(complete.get("inventoryGap").is_none(), "{complete}");

        let capped = FsWorkspaceInventory::with_bounds(
            OutboxPath::default_path(),
            InventoryBounds {
                max_entries: 1,
                ..InventoryBounds::DEFAULT
            },
        );
        let wire = serde_json::to_value(prepared_with(&fixture, &capped)).expect("serializes");

        assert_eq!(wire["state"], serde_json::json!("uncertain"));
        assert_eq!(wire["reasons"], serde_json::json!(["inventory-incomplete"]));
        assert_eq!(
            wire["inventoryGap"],
            serde_json::json!({ "kind": "entry-cap-reached" })
        );
    }

    /// A gap's path is the root-relative directory of a name the walk
    /// cannot carry, never the name, nor any absolute path.
    #[cfg(unix)]
    #[test]
    fn the_inventory_gap_names_the_root_relative_directory_of_a_refused_name() {
        let fixture = Fixture::new("gap-path");
        let docs = fixture.workspace_path().join("docs");
        std::fs::create_dir_all(&docs).expect("docs");
        std::fs::write(docs.join("back\\slash"), "x").expect("a name a path refuses");
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

        let wire = serde_json::to_value(prepared_with(&fixture, &inventory)).expect("serializes");

        assert_eq!(
            wire["inventoryGap"],
            serde_json::json!({ "kind": "name-refused", "path": "docs" })
        );
        let text = wire.to_string();
        assert!(!text.contains("slash"), "{text}");
        assert!(!text.contains(&*fixture.root.to_string_lossy()), "{text}");
    }

    /// The message for a brief and prompt over the cap names the cap
    /// `AgentPrompt::MAX_BYTES` sets, in KiB.
    #[test]
    fn a_brief_and_prompt_over_the_cap_name_the_cap_in_kib() {
        let error = switch_error(omnifrons_app::switch::SwitchError::PromptTooLarge);

        assert_eq!(error.code, ShellErrorCode::PromptTooLarge);
        assert_eq!(
            error.message,
            "the startup brief and the prompt together exceed the 16 KiB prompt cap"
        );
    }

    #[test]
    fn a_restart_is_refused_while_a_run_is_live_and_spawns_nothing() {
        let fixture = Fixture::new("restart-live");
        let id = prepare_from_finished(&fixture);
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

        let error = plan_restart(
            &Busy,
            &fixture.ports(&inventory),
            restart_request(&fixture, &id, "go"),
        )
        .expect_err("refused");

        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(fixture.outcome(&id), None);
    }

    #[test]
    fn restart_errors_map_to_their_own_codes() {
        let fixture = Fixture::new("restart-errors");
        let id = prepare_from_finished(&fixture);
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        let code = |request: RestartRequest| {
            plan_restart(&Idle, &ports, request)
                .expect_err("refused")
                .code
        };

        assert_eq!(
            code(restart_request(&fixture, "checkpoint-1-999", "go")),
            ShellErrorCode::CheckpointUnknown
        );
        assert_eq!(
            code(restart_request(
                &fixture,
                &id,
                &"a".repeat(AgentPrompt::MAX_BYTES)
            )),
            ShellErrorCode::PromptTooLarge
        );
        let other = Fixture::new("restart-other-project");
        let mut elsewhere = restart_request(&fixture, &id, "go");
        elsewhere.workspace = other.workspace();
        assert_eq!(code(elsewhere), ShellErrorCode::ProjectMismatch);

        let file = fixture
            .store
            .dir()
            .join(format!("{id}.{}", FsCheckpointStore::EXTENSION));
        let text = std::fs::read_to_string(&file).expect("stored");
        let tampered = text.replace(OUTGOING_PROMPT, "fix the parsex");
        assert_ne!(tampered, text);
        std::fs::write(&file, tampered).expect("tamper");
        assert_eq!(
            code(restart_request(&fixture, &id, "go")),
            ShellErrorCode::CheckpointUnverified
        );
        std::fs::write(&file, "not a checkpoint").expect("garble");
        assert_eq!(
            code(restart_request(&fixture, &id, "go")),
            ShellErrorCode::CheckpointMalformed
        );
        assert_eq!(fixture.outcome(&id), None, "no refusal records an outcome");
    }

    #[test]
    fn a_malformed_checkpoint_id_is_an_invalid_request() {
        for token in ["", "../escape", "checkpoint 1", &"a".repeat(65)] {
            let error = parse_checkpoint_id(token).expect_err("malformed");
            assert_eq!(error.code, ShellErrorCode::InvalidRequest, "{token:?}");
        }
        assert!(parse_checkpoint_id("checkpoint-1-0").is_ok());
    }

    #[test]
    fn cancel_records_aborted() {
        let fixture = Fixture::new("cancel");
        let id = prepare_from_finished(&fixture);
        let tracker = RunTracker::default();
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

        let cancelled =
            cancel_switch(&tracker, &fixture.ports(&inventory), &id).expect("cancelled");

        assert_eq!(cancelled.schema, "omnifrons.switch-cancel/1");
        assert_eq!(cancelled.checkpoint_id, id);
        assert_eq!(cancelled.outcome, SwitchOutcomeTag::Aborted);
        assert_eq!(fixture.outcome(&id).as_deref(), Some("aborted"));

        // A retried cancel is compatible with `aborted`: acknowledged.
        let retried =
            cancel_switch(&tracker, &fixture.ports(&inventory), &id).expect("acknowledged");
        assert_eq!(retried.outcome, SwitchOutcomeTag::Aborted);
        assert_eq!(fixture.outcome(&id).as_deref(), Some("aborted"));
    }

    /// A panic in `switch_cancel`'s blocking task (here, while recording
    /// `aborted`) settles the command with `checkpoint-store-unavailable`:
    /// nothing is recorded and the slot the cancel took is free again.
    /// Re-panicking instead would leave the command's promise unsettled.
    #[test]
    fn a_panic_in_the_cancel_task_settles_the_cancel_with_a_store_error() {
        let fixture = Fixture::new("panic-cancel-task");
        let id = prepare_from_finished(&fixture);
        let tracker = RunTracker::default();
        let task_tracker = tracker.clone();
        let store = PanicsOnRecord(fixture.store.clone());
        let task_id = id.clone();

        let error = tauri::async_runtime::block_on(cancel_off_thread(move || {
            let tree = FsDefinitionTree::new(None);
            let hasher = Sha2Hasher::new();
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = SwitchPorts {
                tree: &tree,
                hasher: &hasher,
                inventory: &inventory,
                clock: &FixedClock,
                store: &store,
            };
            cancel_switch(&task_tracker, &ports, &task_id)
        }))
        .expect_err("a panicked cancel is an error");

        assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
        assert_eq!(error.message, "the switch could not be cancelled");
        assert_eq!(fixture.outcome(&id), None, "no outcome is recorded");
        assert!(tracker.begin_switch().is_ok(), "the slot is free");
    }

    /// A workspace pick is refused only while a switch step holds the
    /// slot, with its own wording; the launch's and the step's own stay.
    #[test]
    fn a_refused_workspace_pick_keeps_its_own_wording() {
        let pick = slot_refused(SlotClaim::WorkspaceChange, SlotRefusal::SwitchInProgress);
        assert_eq!(pick.code, ShellErrorCode::RunActive);
        assert_eq!(
            pick.message,
            "a model switch is in progress; pick a workspace once it has finished"
        );
        assert_eq!(
            slot_refused(SlotClaim::Launch, SlotRefusal::SwitchInProgress).message,
            "a model switch is in progress; start once it has finished"
        );
        assert_eq!(
            slot_refused(SlotClaim::SwitchStep, SlotRefusal::SwitchInProgress).message,
            "a model switch is already in progress"
        );
    }

    #[test]
    fn a_cancel_after_claimed_is_refused_and_the_outcome_stays_claimed() {
        let fixture = Fixture::new("cancel-after-claimed");
        let id = prepare_from_finished(&fixture);
        let restarted = restart(&fixture, &id, false, Ok(ProcessIdDto(7)));
        assert!(matches!(
            restarted.dto.result,
            SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Claimed,
                ..
            }
        ));
        let tracker = RunTracker::default();
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

        let error = cancel_switch(&tracker, &fixture.ports(&inventory), &id).expect_err("refused");

        assert_eq!(error.code, ShellErrorCode::CheckpointConcluded);
        assert_eq!(
            error.detail,
            Some(ShellErrorDetail::CheckpointConcluded {
                outcome: SwitchOutcomeTag::Claimed
            })
        );
        assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"));
        assert!(tracker.begin_switch().is_ok(), "the refusal frees the slot");
    }

    #[test]
    fn a_restart_of_a_concluded_switch_is_refused_before_any_spawn() {
        let fixture = Fixture::new("restart-concluded");
        let claimed = prepare_from_finished(&fixture);
        let first = restart(&fixture, &claimed, false, Ok(ProcessIdDto(7)));
        assert_eq!(first.spawned.len(), 1);
        let aborted = prepare_from_finished(&fixture);
        let tracker = RunTracker::default();
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);
        cancel_switch(&tracker, &ports, &aborted).expect("cancelled");

        for (id, outcome, token) in [
            (&claimed, SwitchOutcomeTag::Claimed, "claimed"),
            (&aborted, SwitchOutcomeTag::Aborted, "aborted"),
        ] {
            // `switch_restart` spawns only from a plan, and returns this
            // refusal before it has one.
            let error = plan_restart(&Idle, &ports, restart_request(&fixture, id, "go again"))
                .expect_err("refused");
            assert_eq!(error.code, ShellErrorCode::CheckpointConcluded, "{token}");
            assert_eq!(
                error.detail,
                Some(ShellErrorDetail::CheckpointConcluded { outcome })
            );
            assert_eq!(fixture.outcome(id).as_deref(), Some(token));
        }
    }

    #[test]
    fn cancel_is_refused_for_an_unknown_id_and_while_a_switch_step_runs() {
        let fixture = Fixture::new("cancel-refused");
        let id = prepare_from_finished(&fixture);
        let tracker = RunTracker::default();
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let ports = fixture.ports(&inventory);

        let unknown = cancel_switch(&tracker, &ports, "checkpoint-1-999").expect_err("unknown");
        assert_eq!(unknown.code, ShellErrorCode::CheckpointUnknown);

        let held = tracker.begin_switch().expect("a running step");
        let busy = cancel_switch(&tracker, &ports, &id).expect_err("busy");
        assert_eq!(busy.code, ShellErrorCode::RunActive);
        assert_eq!(fixture.outcome(&id), None);
        drop(held);
    }

    /// The VP-S17 switch row: a switch interrupted at each of its steps
    /// ends recoverable or explicitly `uncertain`, never completed
    /// falsely. The tests pin the shell's half of each step over the real
    /// store; the application's half is in `omnifrons-app`'s switch tests.
    mod interruption {
        use super::*;
        use crate::ipc::commands::{bounded_preflight, run_blocking, task_panicked};

        /// The one call a [`Faulty`] store fails.
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(super) enum Fault {
            Save,
            SavePanics,
            Mark,
            Record,
            List,
        }

        /// The real store with one failure injected.
        pub(super) struct Faulty {
            inner: FsCheckpointStore,
            fault: Fault,
        }

        impl Faulty {
            pub(super) fn over(store: &FsCheckpointStore, fault: Fault) -> Self {
                Self {
                    inner: store.clone(),
                    fault,
                }
            }

            fn inner(&self) -> &FsCheckpointStore {
                &self.inner
            }
        }

        impl CheckpointStore for Faulty {
            fn save(&self, sealed: &str) -> Result<CheckpointId, CheckpointStoreError> {
                assert!(self.fault != Fault::SavePanics, "the save panicked");
                if self.fault == Fault::Save {
                    return Err(CheckpointStoreError::Unavailable);
                }
                self.inner().save(sealed)
            }

            fn load(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError> {
                self.inner().load(id)
            }

            fn outcome(
                &self,
                id: &CheckpointId,
            ) -> Result<Option<SwitchOutcome>, CheckpointStoreError> {
                self.inner().outcome(id)
            }

            fn record_outcome(
                &self,
                id: &CheckpointId,
                outcome: SwitchOutcome,
            ) -> Result<(), CheckpointStoreError> {
                if self.fault == Fault::Record {
                    return Err(CheckpointStoreError::Unavailable);
                }
                self.inner().record_outcome(id, outcome)
            }

            fn mark_started(&self, id: &CheckpointId) -> Result<(), CheckpointStoreError> {
                if self.fault == Fault::Mark {
                    return Err(CheckpointStoreError::Unavailable);
                }
                self.inner().mark_started(id)
            }

            fn is_started(&self, id: &CheckpointId) -> Result<bool, CheckpointStoreError> {
                self.inner().is_started(id)
            }

            fn list(&self) -> Result<Vec<CheckpointId>, CheckpointStoreError> {
                if self.fault == Fault::List {
                    return Err(CheckpointStoreError::Unavailable);
                }
                self.inner().list()
            }
        }

        pub(super) fn ports_over<'a>(
            fixture: &'a Fixture,
            inventory: &'a dyn WorkspaceInventory,
            store: &'a dyn CheckpointStore,
        ) -> SwitchPorts<'a> {
            SwitchPorts {
                tree: &fixture.tree,
                hasher: &fixture.hasher,
                inventory,
                clock: &fixture.clock,
                store,
            }
        }

        fn mark_file(fixture: &Fixture, id: &str) -> PathBuf {
            fixture
                .store
                .dir()
                .join(format!("{id}.{}", FsCheckpointStore::STARTED_EXTENSION))
        }

        /// A restart through `store`, from the plan to the end, whose
        /// target spawns (`answer`) and whose outcome is recorded through
        /// `store` too. The mark goes through `store` as well.
        fn conclude_over(
            fixture: &Fixture,
            store: &dyn CheckpointStore,
            id: &str,
            start_anyway: bool,
            answer: Result<ProcessIdDto, ShellError>,
        ) -> (Result<crate::ipc::dto::SwitchRestartDto, ShellError>, usize) {
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = ports_over(fixture, &inventory, store);
            let plan =
                plan_restart(&Idle, &ports, restart_request(fixture, id, "go")).expect("plan");
            let spawns = RefCell::new(0_usize);
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let result = tauri::async_runtime::block_on(conclude_restart(
                plan,
                start_anyway,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(Ok(())),
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |_adapter, _prompt, _origin| {
                    *spawns.borrow_mut() += 1;
                    std::future::ready(answer)
                },
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ));
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
            (result, spawns.into_inner())
        }

        /// A checkpoint whose first restart marked it, spawned the target
        /// and lost its outcome: the state a kill after the spawn leaves.
        pub(super) fn interrupted_after_spawn(fixture: &Fixture) -> String {
            let id = prepare_from_finished(fixture);
            let store = Faulty::over(&fixture.store, Fault::Record);
            let (result, spawns) = conclude_over(fixture, &store, &id, false, Ok(ProcessIdDto(7)));
            assert_eq!(spawns, 1);
            assert!(
                matches!(
                    result.expect("concluded").result,
                    SwitchRestartResultDto::Started {
                        outcome: SwitchOutcomeTag::Uncertain,
                        ..
                    }
                ),
                "an outcome that cannot be recorded is reported uncertain"
            );
            assert_eq!(fixture.outcome(&id), None);
            assert!(mark_file(fixture, &id).exists(), "the mark stays");
            id
        }

        /// D1: the mark is durable before the target spawns, and a mark
        /// that cannot be written refuses the restart with nothing spawned.
        #[test]
        fn the_started_mark_is_written_before_the_spawn() {
            let fixture = Fixture::new("mark-first");
            let id = prepare_from_finished(&fixture);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go")).expect("plan");
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let marked_at_spawn = RefCell::new(None);

            tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(Ok(())),
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |_adapter, _prompt, _origin| {
                    *marked_at_spawn.borrow_mut() = Some(mark_file(&fixture, &id).exists());
                    std::future::ready(Ok(ProcessIdDto(7)))
                },
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ))
            .expect("concluded");

            assert_eq!(marked_at_spawn.into_inner(), Some(true));
            assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"));
        }

        #[test]
        fn a_mark_that_cannot_be_written_spawns_nothing_and_refuses_the_restart() {
            let fixture = Fixture::new("mark-fails");
            let id = prepare_from_finished(&fixture);
            let store = Faulty::over(&fixture.store, Fault::Mark);

            let (result, spawns) = conclude_over(&fixture, &store, &id, false, Ok(ProcessIdDto(7)));

            let error = result.expect_err("refused");
            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(spawns, 0, "nothing was spawned");
            assert_eq!(fixture.outcome(&id), None, "no outcome was recorded");
            assert!(!mark_file(&fixture, &id).exists());
            // The restart stays possible once the store works again.
            let retried = restart(&fixture, &id, false, Ok(ProcessIdDto(8)));
            assert_eq!(retried.spawned.len(), 1);
            assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"));
        }

        /// A mark that panics in its blocking task refuses the restart
        /// the same way: nothing is spawned.
        #[test]
        fn a_panic_while_marking_refuses_the_restart_and_spawns_nothing() {
            let fixture = Fixture::new("mark-panics");
            let id = prepare_from_finished(&fixture);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go")).expect("plan");
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let spawns = RefCell::new(0_usize);

            let error = tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(Ok(())),
                |_plan| async {
                    run_blocking(
                        task_panicked(
                            ShellErrorCode::CheckpointStoreUnavailable,
                            "the switch start could not be marked",
                        ),
                        || -> Result<(), ShellError> { panic!("the mark panicked") },
                    )
                    .await?
                },
                |_adapter, _prompt, _origin| {
                    *spawns.borrow_mut() += 1;
                    std::future::ready(Ok(ProcessIdDto(7)))
                },
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ))
            .expect_err("refused");

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(spawns.into_inner(), 0);
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
        }

        /// A restart whose preflight answers `preflight` and whose spawn
        /// answers `answer`: the result, and how many spawns ran.
        fn conclude_preflighted(
            fixture: &Fixture,
            id: &str,
            preflight: Result<(), ShellError>,
            answer: Result<ProcessIdDto, ShellError>,
        ) -> (Result<crate::ipc::dto::SwitchRestartDto, ShellError>, usize) {
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(fixture, id, "go")).expect("plan");
            let spawns = RefCell::new(0_usize);
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let result = tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(preflight),
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |_adapter, _prompt, _origin| {
                    *spawns.borrow_mut() += 1;
                    std::future::ready(answer)
                },
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ));
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
            (result, spawns.into_inner())
        }

        /// #322: a refusal known to precede any spawn (the approval gate, the
        /// launch build, the outbox) is checked before the mark, so it
        /// writes no mark and no outcome, answers its own code and leaves the
        /// checkpoint restartable.
        #[test]
        fn a_refusal_before_any_spawn_writes_no_mark_and_leaves_the_checkpoint_restartable() {
            for (label, refusal) in [
                (
                    "gate",
                    ShellError::new(
                        ShellErrorCode::ChangedSinceApproval,
                        "the executable's content has changed since it was approved",
                    ),
                ),
                (
                    "launch",
                    ShellError::new(
                        ShellErrorCode::PromptNotTypeable,
                        "the launch cannot be built",
                    ),
                ),
                (
                    "outbox",
                    ShellError::new(
                        ShellErrorCode::OutboxUnavailable,
                        "the classification policy could not be loaded",
                    ),
                ),
            ] {
                let fixture = Fixture::new("preflight-refused");
                let id = prepare_from_finished(&fixture);

                let (result, spawns) =
                    conclude_preflighted(&fixture, &id, Err(refusal.clone()), Ok(ProcessIdDto(7)));

                let error = result.expect_err("refused");
                assert_eq!(error.code, refusal.code, "{label}: its own code");
                assert_eq!(spawns, 0, "{label}: nothing was spawned");
                assert!(
                    !mark_file(&fixture, &id).exists(),
                    "{label}: no started mark"
                );
                assert_eq!(fixture.outcome(&id), None, "{label}: no outcome");
                // A later restart with a valid approval goes through.
                let retried = restart(&fixture, &id, false, Ok(ProcessIdDto(8)));
                assert_eq!(retried.spawned.len(), 1, "{label}: restartable");
                assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"), "{label}");
            }
        }

        /// #334 review: the preflight is bounded like the launch itself. One
        /// that never returns (a gate re-probe stalled on an unresponsive
        /// mount) answers `launch-timed-out` within the budget, writes no
        /// mark and no outcome, frees the slot and leaves the checkpoint
        /// restartable.
        #[test]
        fn a_preflight_that_never_returns_times_out_and_leaves_the_checkpoint_restartable() {
            let fixture = Fixture::new("preflight-stalls");
            let id = prepare_from_finished(&fixture);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go")).expect("plan");
            let spawns = RefCell::new(0_usize);
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let started = std::time::Instant::now();

            // Bounded here too: a preflight that lost its own bound must
            // fail this test, never hang it.
            let error = tauri::async_runtime::block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    conclude_restart(
                        plan,
                        false,
                        slot,
                        AgentPrompt::new("go").expect("prompt"),
                        |_adapter, _prompt| {
                            bounded_preflight(std::time::Duration::from_millis(50), |progress| {
                                progress.reach("gate");
                                std::future::pending::<Result<(), ShellError>>()
                            })
                        },
                        |plan| std::future::ready(mark_spawn(&ports, &plan)),
                        |_adapter, _prompt, _origin| {
                            *spawns.borrow_mut() += 1;
                            std::future::ready(Ok(ProcessIdDto(7)))
                        },
                        |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
                    ),
                )
                .await
            })
            .expect("the restart answered within the test bound: the preflight is bounded")
            .expect_err("the preflight timed out");

            assert_eq!(error.code, ShellErrorCode::LaunchTimedOut);
            assert!(error.message.contains("gate"), "{}", error.message);
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            assert_eq!(spawns.into_inner(), 0, "nothing was spawned");
            assert!(!mark_file(&fixture, &id).exists(), "no started mark");
            assert_eq!(fixture.outcome(&id), None, "no outcome");
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
            let retried = restart(&fixture, &id, false, Ok(ProcessIdDto(8)));
            assert_eq!(retried.spawned.len(), 1, "a second restart proceeds");
            assert_eq!(fixture.outcome(&id).as_deref(), Some("claimed"));
        }

        /// A spawn that fails once the preflight passed is after the mark:
        /// the target may have started, so it stays `uncertain`.
        #[test]
        fn a_spawn_that_fails_after_the_mark_still_records_uncertain() {
            let fixture = Fixture::new("spawn-fails-after-mark");
            let id = prepare_from_finished(&fixture);

            let (result, spawns) = conclude_preflighted(
                &fixture,
                &id,
                Ok(()),
                Err(ShellError::new(
                    ShellErrorCode::SpawnFailed,
                    "the process could not be started",
                )),
            );

            let dto = result.expect("concluded");
            assert_eq!(spawns, 1);
            assert!(matches!(
                dto.result,
                SwitchRestartResultDto::SpawnFailed {
                    outcome: SwitchOutcomeTag::Uncertain,
                    ..
                }
            ));
            assert!(mark_file(&fixture, &id).exists(), "the mark stays");
            assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
        }

        /// Test 1 of the row: a restart of a checkpoint whose target may
        /// have been spawned asks for review, and spawns again only when the
        /// user starts it anyway, then recording `uncertain`.
        #[test]
        fn a_restart_after_a_spawn_with_no_outcome_needs_review_and_never_claims() {
            let fixture = Fixture::new("restart-after-spawn");
            let id = interrupted_after_spawn(&fixture);

            let reviewed = restart(&fixture, &id, false, Ok(ProcessIdDto(8)));
            assert_eq!(reviewed.dto.result, SwitchRestartResultDto::NeedsReview);
            assert_eq!(reviewed.dto.reasons, [SwitchReasonTag::PreviouslyStarted]);
            assert!(reviewed.spawned.is_empty(), "nothing is spawned unasked");
            assert_eq!(fixture.outcome(&id), None, "nothing is recorded");

            let anyway = restart(&fixture, &id, true, Ok(ProcessIdDto(9)));
            assert_eq!(
                anyway.dto.result,
                SwitchRestartResultDto::Started {
                    outcome: SwitchOutcomeTag::Uncertain,
                    process: ProcessIdDto(9),
                }
            );
            assert_eq!(anyway.spawned.len(), 1);
            assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
            assert!(anyway.slot_free_after);
        }

        /// Test 2: a cancel after a spawn with no outcome records
        /// `uncertain`, never `aborted`; the switch then stays concluded.
        #[test]
        fn a_cancel_after_a_spawn_with_no_outcome_records_uncertain() {
            let fixture = Fixture::new("cancel-after-spawn");
            let id = interrupted_after_spawn(&fixture);
            let tracker = RunTracker::default();
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);

            let cancelled = cancel_switch(&tracker, &ports, &id).expect("cancelled");

            assert_eq!(cancelled.outcome, SwitchOutcomeTag::Uncertain);
            assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
            let error = plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go"))
                .expect_err("concluded");
            assert_eq!(error.code, ShellErrorCode::CheckpointConcluded);
            assert_eq!(
                error.detail,
                Some(ShellErrorDetail::CheckpointConcluded {
                    outcome: SwitchOutcomeTag::Uncertain
                })
            );
        }

        /// Test 7: the checkpoint, its mark and its outcome are on disk, so
        /// a new tracker and a new store over the same directory (the app
        /// restarted) reopen them: an unmarked checkpoint is still ready, a
        /// marked one still needs review.
        #[test]
        fn an_app_restart_reopens_the_checkpoint_and_its_mark() {
            let fixture = Fixture::new("app-restart");
            let unmarked = prepare_from_finished(&fixture);
            let marked = interrupted_after_spawn(&fixture);

            let reopened = FsCheckpointStore::under(&fixture.root.join("data"));
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = ports_over(&fixture, &inventory, &reopened);
            let ready = plan_restart(&Idle, &ports, restart_request(&fixture, &unmarked, "go"))
                .expect("plan");
            let review = plan_restart(&Idle, &ports, restart_request(&fixture, &marked, "go"))
                .expect("plan");

            assert_eq!(ready.state(), &SwitchState::Ready);
            assert_eq!(
                review.state(),
                &SwitchState::Uncertain(vec![SwitchReason::PreviouslyStarted])
            );
            let tracker = RunTracker::default();
            assert_eq!(
                cancel_switch(&tracker, &ports, &marked)
                    .expect("cancelled")
                    .outcome,
                SwitchOutcomeTag::Uncertain
            );
            assert_eq!(
                cancel_switch(&tracker, &ports, &unmarked)
                    .expect("cancelled")
                    .outcome,
                SwitchOutcomeTag::Aborted
            );
        }

        /// Test 8: an outcome the store cannot link is reported
        /// `uncertain`, never `claimed`, and the mark stays, so the next
        /// restart asks for review.
        #[test]
        fn an_outcome_that_cannot_be_recorded_leaves_the_mark_and_is_reported_uncertain() {
            let fixture = Fixture::new("record-fails");
            let id = interrupted_after_spawn(&fixture);
            let tracker = RunTracker::default();
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let store = Faulty::over(&fixture.store, Fault::Record);
            let ports = ports_over(&fixture, &inventory, &store);

            let error = cancel_switch(&tracker, &ports, &id).expect_err("not recorded");

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(fixture.outcome(&id), None);
            assert!(mark_file(&fixture, &id).exists());
        }

        /// Test 9: a cancel that won the record before the restart's own
        /// outcome (the store's first-wins) leaves `aborted`; the restart
        /// reports `uncertain` for the target it spawned, never `claimed`.
        #[test]
        fn a_restart_whose_record_loses_to_a_cancel_reports_uncertain() {
            let fixture = Fixture::new("racing-cancel");
            let id = prepare_from_finished(&fixture);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(&fixture, &id, "go")).expect("plan");
            let tracker = RunTracker::default();
            cancel_switch(&tracker, &ports, &id).expect("the cancel wins");
            let slot = begin_step(&tracker).expect("slot");

            let dto = tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new("go").expect("prompt"),
                |_adapter, _prompt| std::future::ready(Ok(())),
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |_adapter, _prompt, _origin| std::future::ready(Ok(ProcessIdDto(7))),
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ))
            .expect("concluded");

            assert_eq!(
                dto.result,
                SwitchRestartResultDto::Started {
                    outcome: SwitchOutcomeTag::Uncertain,
                    process: ProcessIdDto(7),
                }
            );
            assert_eq!(fixture.outcome(&id).as_deref(), Some("aborted"));
        }

        /// Test 10: a changed workspace started anyway whose spawn fails is
        /// `uncertain`, with the workspace reason, and the mark was written
        /// before the attempt.
        #[test]
        fn a_changed_workspace_started_anyway_with_a_failed_spawn_is_uncertain() {
            let fixture = Fixture::new("changed-failed");
            let id = prepare_from_finished(&fixture);
            std::fs::write(fixture.workspace_path().join("new.txt"), "added").expect("change");
            let refusal = ShellError::new(ShellErrorCode::Unapproved, "no approval is on record");

            let restarted = restart(&fixture, &id, true, Err(refusal.clone()));

            assert_eq!(
                restarted.dto.result,
                SwitchRestartResultDto::SpawnFailed {
                    outcome: SwitchOutcomeTag::Uncertain,
                    error: refusal,
                }
            );
            assert_eq!(restarted.dto.reasons, [SwitchReasonTag::WorkspaceChanged]);
            assert_eq!(restarted.spawned.len(), 1, "the spawn was attempted");
            assert_eq!(fixture.outcome(&id).as_deref(), Some("uncertain"));
            assert!(mark_file(&fixture, &id).exists());
        }

        /// A live run for `tracker`, with a supervisor that plays its stop.
        fn live_supervisor(fixture: &Fixture, log: &Log, tracker: &RunTracker) -> FakeSupervisor {
            tracker.record_live(outgoing_run(fixture));
            FakeSupervisor::live(log, tracker, fixture)
        }

        /// Test 3: a save that fails after the stop leaves the run stopped
        /// and no checkpoint; the refusal is `checkpoint-store-unavailable`.
        #[test]
        fn a_save_that_fails_after_the_stop_leaves_no_checkpoint() {
            let fixture = Fixture::new("save-fails");
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            let mut supervisor = live_supervisor(&fixture, &log, &tracker);
            let inventory = RecordingInventory::new(&log, || {});
            let store = Faulty::over(&fixture.store, Fault::Save);

            let error = prepare(
                &mut supervisor,
                &tracker,
                &ports_over(&fixture, &inventory, &store),
                request(&fixture),
                BOUNDS,
            )
            .expect_err("the save fails");
            supervisor.join();

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(events(&log), ["stop", "finished", "inventory"]);
            assert_eq!(fixture.checkpoint_files(), 0, "no checkpoint is left");
            assert_eq!(tracker.latest_live_in(&fixture.workspace()), None);
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
        }

        /// Test 4: a panic in `switch_prepare`'s blocking task (here, while
        /// saving) settles the command with `checkpoint-store-unavailable`,
        /// saves nothing and frees the slot it held, through the same
        /// `run_blocking` and wording the command uses.
        #[test]
        fn a_panic_in_the_prepare_task_settles_with_a_store_error() {
            let fixture = Fixture::new("prepare-panics");
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            tracker.record_live(outgoing_run(&fixture));
            tracker.record_finished(
                &outgoing_run(&fixture).run_id,
                Some(ProcessTerminalState::Killed),
            );
            let mut supervisor = FakeSupervisor::new(&log, &tracker, &fixture);
            let slot = begin_step(&tracker).expect("slot");
            let (task_tracker, task_request) = (tracker.clone(), request(&fixture));
            let store = Faulty::over(&fixture.store, Fault::SavePanics);

            let error = tauri::async_runtime::block_on(run_blocking(
                task_panicked(
                    ShellErrorCode::CheckpointStoreUnavailable,
                    "the switch could not be prepared",
                ),
                move || {
                    let tree = FsDefinitionTree::new(None);
                    let hasher = Sha2Hasher::new();
                    let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
                    let ports = SwitchPorts {
                        tree: &tree,
                        hasher: &hasher,
                        inventory: &inventory,
                        clock: &FixedClock,
                        store: &store,
                    };
                    prepare_switch(
                        &mut supervisor,
                        &slot,
                        &task_tracker,
                        &ports,
                        task_request,
                        BOUNDS,
                    )
                },
            ))
            .expect_err("a panicked prepare is an error");

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(fixture.checkpoint_files(), 0);
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
        }

        /// Test 5, first half: a stop that answers an error, for a run that
        /// does end, still gives a checkpoint, from what the forwarder
        /// observed, which here is no end: `uncertain`.
        #[test]
        fn a_stop_error_for_a_run_that_ends_gives_the_observed_state() {
            let fixture = Fixture::new("stop-errors-ends");
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            let mut supervisor = live_supervisor(&fixture, &log, &tracker);
            supervisor.stop_errors = true;
            supervisor.observed = Forwarder::Finishes(None);
            let inventory = RecordingInventory::new(&log, || {});

            let prepared = prepare(
                &mut supervisor,
                &tracker,
                &fixture.ports(&inventory),
                request(&fixture),
                BOUNDS,
            )
            .expect("a checkpoint is saved");
            supervisor.join();

            assert_eq!(prepared.state, SwitchCheckpointStateTag::Uncertain);
            assert_eq!(prepared.reasons, [SwitchReasonTag::RunNotTerminal]);
            assert_eq!(fixture.checkpoint_files(), 1);
        }

        /// Test 5, second half: a stop that answers an error for a run that
        /// still runs is `run-active`, saving nothing.
        #[test]
        fn a_stop_error_for_a_run_that_still_runs_is_run_active() {
            let fixture = Fixture::new("stop-errors-runs");
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            let mut supervisor = live_supervisor(&fixture, &log, &tracker);
            supervisor.stop_errors = true;
            supervisor.stop_leaves_running = true;
            let inventory = RecordingInventory::new(&log, || {});

            let error = prepare(
                &mut supervisor,
                &tracker,
                &fixture.ports(&inventory),
                request(&fixture),
                BOUNDS,
            )
            .expect_err("refused");
            supervisor.join();

            assert_eq!(error.code, ShellErrorCode::RunActive);
            assert_eq!(fixture.checkpoint_files(), 0);
        }
    }

    // -- switch_list_pending (#310) --

    mod pending {
        use super::interruption::{Fault, Faulty, interrupted_after_spawn, ports_over};
        use super::*;

        /// The wire JSON of the listing over the real store.
        fn listed(fixture: &Fixture) -> serde_json::Value {
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let dto = list_pending_switches(&fixture.ports(&inventory), &fixture.workspace())
                .expect("listed");
            serde_json::to_value(dto).expect("serializes")
        }

        fn ids(listing: &serde_json::Value) -> Vec<String> {
            listing["switches"]
                .as_array()
                .expect("a list")
                .iter()
                .map(|row| row["checkpointId"].as_str().expect("an id").to_string())
                .collect()
        }

        /// A prepared switch is listed in its wire shape, with no path.
        #[test]
        fn a_prepared_switch_is_listed_in_its_wire_shape_without_a_path() {
            let fixture = Fixture::new("pending-prepared");
            let id = prepare_from_finished(&fixture);

            let listing = listed(&fixture);

            let row = &listing["switches"][0];
            assert_eq!(listing["schema"], "omnifrons.switch-pending/1");
            assert_eq!(row["kind"], "readable");
            assert_eq!(row["checkpointId"], id.as_str());
            assert_eq!(row["outgoingAdapter"], "stream-json-cli");
            assert_eq!(row["targetAdapter"], "claude-code");
            assert_eq!(row["state"], "prepared");
            assert_eq!(row["reasons"], serde_json::json!([]));
            assert_eq!(row["started"], false);
            assert!(row["createdUnixSeconds"].as_u64().is_some());
            let text = listing.to_string();
            let root = fixture.root.to_string_lossy().into_owned();
            assert!(!text.contains(&root), "no path on the wire: {text}");
            assert!(!text.contains("notes.txt"), "no inventory: {text}");
        }

        /// A concluded switch is not pending.
        #[test]
        fn a_concluded_switch_is_not_listed() {
            let fixture = Fixture::new("pending-concluded");
            let id = prepare_from_finished(&fixture);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            cancel_switch(&RunTracker::default(), &fixture.ports(&inventory), &id)
                .expect("cancelled");

            assert_eq!(ids(&listed(&fixture)), Vec::<String>::new());
        }

        /// A switch started and never concluded is listed uncertain with
        /// `previously-started`: a restart would plan the same.
        #[test]
        fn a_started_switch_with_no_outcome_is_listed_previously_started() {
            let fixture = Fixture::new("pending-started");
            let id = interrupted_after_spawn(&fixture);

            let listing = listed(&fixture);

            let row = &listing["switches"][0];
            assert_eq!(row["checkpointId"], id.as_str());
            assert_eq!(row["state"], "uncertain");
            assert_eq!(row["reasons"], serde_json::json!(["previously-started"]));
            assert_eq!(row["started"], true);
        }

        /// A checkpoint of another project is not listed.
        #[test]
        fn a_checkpoint_of_another_project_is_not_listed() {
            let fixture = Fixture::new("pending-project");
            prepare_from_finished(&fixture);
            let elsewhere =
                WorkspaceRoot::new(env!("CARGO_MANIFEST_DIR")).expect("valid workspace");
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

            let dto =
                list_pending_switches(&fixture.ports(&inventory), &elsewhere).expect("listed");

            assert!(dto.switches.is_empty());
        }

        /// A tampered and a malformed checkpoint are listed with the code a
        /// restart answers, and the readable one still is.
        #[test]
        fn unreadable_checkpoints_are_listed_with_their_code_and_do_not_fail_the_list() {
            let fixture = Fixture::new("pending-unreadable");
            let tampered = prepare_from_finished(&fixture);
            let malformed = prepare_from_finished(&fixture);
            let good = prepare_from_finished(&fixture);
            let file = |id: &str| {
                fixture
                    .store
                    .dir()
                    .join(format!("{id}.{}", FsCheckpointStore::EXTENSION))
            };
            let text = std::fs::read_to_string(file(&tampered)).expect("text");
            // One digit of the creation time, so the length is unchanged and
            // only the integrity digest no longer matches.
            let at = text.find("created=10:").expect("the creation time") + "created=10:".len();
            let digit = if text.as_bytes()[at] == b'9' {
                "8"
            } else {
                "9"
            };
            let mut changed = text.clone();
            changed.replace_range(at..=at, digit);
            assert_ne!(changed, text, "the tamper changed the text");
            std::fs::write(file(&tampered), changed).expect("tamper");
            std::fs::write(file(&malformed), "not a checkpoint").expect("corrupt");

            let listing = listed(&fixture);

            let by_id = |id: &str| {
                listing["switches"]
                    .as_array()
                    .expect("a list")
                    .iter()
                    .find(|row| row["checkpointId"] == id)
                    .cloned()
                    .expect("listed")
            };
            assert_eq!(
                by_id(&tampered),
                serde_json::json!({
                    "kind": "unreadable",
                    "checkpointId": tampered,
                    "code": "checkpoint-unverified",
                    "cancellable": true
                })
            );
            assert_eq!(
                by_id(&malformed),
                serde_json::json!({
                    "kind": "unreadable",
                    "checkpointId": malformed,
                    "code": "checkpoint-malformed",
                    "cancellable": true
                })
            );
            assert_eq!(by_id(&good)["kind"], "readable");
            assert_eq!(ids(&listing).len(), 3);
        }

        /// A text that cannot be loaded (here invalid UTF-8) answers
        /// `checkpoint-store-unavailable` as an unreadable outcome does, but
        /// a cancel never reads it: the row is `cancellable` and the cancel
        /// answers `aborted`. A mark that cannot be read is not (#319).
        #[test]
        fn a_text_that_cannot_be_loaded_is_listed_cancellable_and_cancels() {
            let fixture = Fixture::new("pending-text-unavailable");
            let id = prepare_from_finished(&fixture);
            let file = fixture
                .store
                .dir()
                .join(format!("{id}.{}", FsCheckpointStore::EXTENSION));
            std::fs::write(&file, [0xff_u8, 0xfe, 0xfd]).expect("invalid UTF-8");

            let listing = listed(&fixture);

            assert_eq!(
                listing["switches"][0],
                serde_json::json!({
                    "kind": "unreadable",
                    "checkpointId": id,
                    "code": "checkpoint-store-unavailable",
                    "cancellable": true
                })
            );
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let cancelled = cancel_switch(&RunTracker::default(), &fixture.ports(&inventory), &id)
                .expect("a cancel concludes it");
            assert_eq!(cancelled.outcome, SwitchOutcomeTag::Aborted);
            assert_eq!(fixture.outcome(&id).as_deref(), Some("aborted"));
            assert_eq!(ids(&listed(&fixture)), Vec::<String>::new());
        }

        /// Only the enumeration failing fails the listing, mapped as every
        /// switch command maps a store error, with no path.
        #[test]
        fn a_store_that_cannot_enumerate_answers_checkpoint_store_unavailable() {
            let fixture = Fixture::new("pending-enumerate");
            prepare_from_finished(&fixture);
            let store = Faulty::over(&fixture.store, Fault::List);
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());

            let error = list_pending_switches(
                &ports_over(&fixture, &inventory, &store),
                &fixture.workspace(),
            )
            .expect_err("enumeration failed");

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert!(
                !error
                    .message
                    .contains(&fixture.root.to_string_lossy().into_owned())
            );
        }

        /// The listing takes no launch slot: with a switch step holding it
        /// and a run live, it still answers, and leaves the slot as it was.
        #[test]
        fn listing_takes_no_slot_and_answers_while_a_step_holds_it() {
            let fixture = Fixture::new("pending-slot");
            let id = prepare_from_finished(&fixture);
            let tracker = RunTracker::default();
            tracker.record_live(outgoing_run(&fixture));
            let held = begin_step(&tracker).expect("a step holds the slot");

            assert_eq!(ids(&listed(&fixture)), [id]);

            assert_eq!(
                tracker.begin_switch().err(),
                Some(SlotRefusal::SwitchInProgress),
                "still held by the step"
            );
            drop(held);
            assert!(tracker.begin_switch().is_ok(), "released when it ends");
        }

        /// The listing writes nothing: the store directory is as it was,
        /// byte for byte, and no outcome or mark appears.
        #[test]
        fn listing_writes_nothing() {
            let fixture = Fixture::new("pending-readonly");
            prepare_from_finished(&fixture);
            interrupted_after_spawn(&fixture);
            let snapshot = |fixture: &Fixture| {
                let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(fixture.store.dir())
                    .expect("store dir")
                    .map(|entry| {
                        let entry = entry.expect("entry");
                        (
                            entry.file_name().to_string_lossy().into_owned(),
                            std::fs::read(entry.path()).expect("bytes"),
                        )
                    })
                    .collect();
                files.sort();
                files
            };
            let before = snapshot(&fixture);

            listed(&fixture);
            listed(&fixture);

            assert_eq!(snapshot(&fixture), before);
        }

        /// A panic in the listing's blocking task settles the command with
        /// `checkpoint-store-unavailable`, as the other switch commands do.
        #[test]
        fn a_panic_in_the_listing_task_settles_with_a_store_error() {
            let error =
                tauri::async_runtime::block_on(list_off_thread(|| panic!("the listing panicked")))
                    .expect_err("a panicked listing is an error");

            assert_eq!(error.code, ShellErrorCode::CheckpointStoreUnavailable);
            assert_eq!(error.message, "the pending switches could not be listed");
        }
    }
    /// #333: the production preflight, run over a real launch gate, the
    /// real adapter catalog and the real outbox policy store, as
    /// `preflight_adapter_launch` runs it (the `AppHandle` it takes cannot
    /// be built in a test, so [`run_launch_preflight`] and the launch's own
    /// [`check_adapter_launch_with`] are the pieces it is made of).
    mod launch_preflight {
        use super::*;
        use crate::adapter_state::AdapterState;
        use crate::executable_state::ExecutableState;
        use crate::ipc::commands::{
            LaunchProgress, check_adapter_launch_with, run_launch_preflight,
        };
        use omnifrons_adapters::{FsExecutableProber, JsonOutboxPolicyStore};
        use omnifrons_app::outbox_policy::POLICY_FILE_PATH;
        use omnifrons_app::{ExecutableProber, GateDecision, ProbeOutcome};
        use omnifrons_domain::executable::{ApprovalId, DenialReason};
        use omnifrons_domain::outbox::OutboxPath;

        /// The approved executable, the managed launch gate over it and the
        /// adapter state with the fixture's workspace active.
        struct Launch {
            fixture: Fixture,
            executable: PathBuf,
            gate: ExecutableState,
            adapters: AdapterState,
            approval: ApprovalId,
        }

        impl Launch {
            fn new(label: &str) -> Self {
                let fixture = Fixture::new(label);
                let executable = fixture
                    .root
                    .join(if cfg!(windows) { "tool.cmd" } else { "tool" });
                std::fs::write(&executable, b"#!/bin/sh\n").expect("executable");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
                        .expect("mode");
                }
                let gate = ExecutableState::open(fixture.root.join("approvals")).expect("gate");
                let ProbeOutcome::Identity(probed) = FsExecutableProber::new().probe(&executable)
                else {
                    panic!("the executable probes");
                };
                let approval = gate
                    .gate()
                    .approve_candidate(probed.identity)
                    .expect("approved")
                    .approval_id;
                let adapters = AdapterState::new();
                *adapters.active_workspace.lock().expect("workspace slot") =
                    Some(fixture.workspace());
                Self {
                    fixture,
                    executable,
                    gate,
                    adapters,
                    approval,
                }
            }

            /// The gate's decision, as `decide_through_gate` takes it
            /// without the blocking pool.
            fn decide(
                &self,
                id: ApprovalId,
            ) -> std::future::Ready<Result<GateDecision, ShellError>> {
                std::future::ready(Ok(self.gate.gate().decide(id)))
            }

            /// The production preflight for `adapter` and `prompt`.
            async fn preflight(
                &self,
                approval: ApprovalId,
                adapter: &AdapterId,
                prompt: &AgentPrompt,
            ) -> Result<(), ShellError> {
                run_launch_preflight(
                    &self.adapters,
                    JsonOutboxPolicyStore::new(),
                    |id| self.decide(id),
                    adapter,
                    approval,
                    prompt.clone(),
                    &LaunchProgress::new(),
                )
                .await
            }

            /// The launch's own checks, as its spawn path runs them first.
            async fn second_check(
                &self,
                adapter: &AdapterId,
                prompt: &AgentPrompt,
            ) -> Result<(), ShellError> {
                check_adapter_launch_with(
                    &self.adapters.catalog,
                    |id| self.decide(id),
                    adapter,
                    self.approval,
                    prompt.clone(),
                    &self.fixture.workspace(),
                    &LaunchProgress::new(),
                )
                .await
                .map(|_| ())
            }

            /// Every path under the workspace, sorted: what a launch's
            /// preparation would add to.
            fn workspace_entries(&self) -> Vec<String> {
                fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
                    for entry in std::fs::read_dir(dir).expect("dir").filter_map(Result::ok) {
                        out.push(entry.path().display().to_string());
                        if entry.path().is_dir() {
                            walk(&entry.path(), out);
                        }
                    }
                }
                let mut out = Vec::new();
                walk(&self.fixture.workspace_path(), &mut out);
                out.sort();
                out
            }

            fn outbox_exists(&self) -> bool {
                self.fixture
                    .workspace_path()
                    .join(OutboxPath::default_path().as_path())
                    .exists()
            }
        }

        fn mark_file(fixture: &Fixture, id: &str) -> PathBuf {
            fixture
                .store
                .dir()
                .join(format!("{id}.{}", FsCheckpointStore::STARTED_EXTENSION))
        }

        /// A prepared switch to `target`.
        fn prepared_to(fixture: &Fixture, target: &str) -> String {
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let log: Log = Log::default();
            let tracker = RunTracker::default();
            tracker.record_live(outgoing_run(fixture));
            tracker.record_finished(
                &outgoing_run(fixture).run_id,
                Some(ProcessTerminalState::Killed),
            );
            let mut supervisor = FakeSupervisor::new(&log, &tracker, fixture);
            prepare(
                &mut supervisor,
                &tracker,
                &fixture.ports(&inventory),
                SwitchRequest {
                    workspace: fixture.workspace(),
                    target: AdapterId::parse(target).expect("adapter"),
                    chosen_host: None,
                },
                BOUNDS,
            )
            .expect("prepared")
            .checkpoint_id
        }

        /// A restart of `id` whose preflight is the production one. Its
        /// spawn step runs `window` (what changes between the preflight and
        /// the spawn), then the launch's own checks, as the launch's spawn
        /// path does first; it answers a process when they pass. Returns
        /// the result and how many spawn steps ran.
        fn restart_through(
            launch: &Launch,
            id: &str,
            prompt: &str,
            window: &dyn Fn(&Launch),
        ) -> (Result<crate::ipc::dto::SwitchRestartDto, ShellError>, usize) {
            let fixture = &launch.fixture;
            let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
            let ports = fixture.ports(&inventory);
            let plan =
                plan_restart(&Idle, &ports, restart_request(fixture, id, prompt)).expect("plan");
            let spawns = RefCell::new(0_usize);
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let result = tauri::async_runtime::block_on(conclude_restart(
                plan,
                false,
                slot,
                AgentPrompt::new(prompt).expect("prompt"),
                |adapter, prompt| {
                    let (adapter, prompt) = (adapter.clone(), prompt.clone());
                    async move { launch.preflight(launch.approval, &adapter, &prompt).await }
                },
                |plan| std::future::ready(mark_spawn(&ports, &plan)),
                |adapter, prompt, _origin| {
                    *spawns.borrow_mut() += 1;
                    async move {
                        window(launch);
                        launch
                            .second_check(&adapter, &prompt)
                            .await
                            .map(|()| ProcessIdDto(7))
                    }
                },
                |plan, started| std::future::ready(record_spawn(&ports, &plan, started)),
            ));
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
            (result, spawns.into_inner())
        }

        /// A real gate denial, a `build_launch` error and an outbox policy
        /// that cannot be loaded each reach `switch_restart` as their own
        /// code, with no started mark, no outcome and no run subdirectory,
        /// and the checkpoint stays restartable.
        #[test]
        fn each_real_refusal_keeps_its_own_code_and_writes_nothing() {
            for label in ["unapproved", "changed", "launch", "outbox"] {
                let launch = Launch::new(label);
                let target = if label == "launch" {
                    "pty-cli"
                } else {
                    "claude-code"
                };
                let prompt = if label == "launch" { "go\u{3}" } else { "go" };
                let id = prepared_to(&launch.fixture, target);
                let expected = match label {
                    "unapproved" => ShellError::from(DenialReason::Unapproved).code,
                    "changed" => {
                        std::fs::write(&launch.executable, b"#!/bin/sh\nexit 1\n")
                            .expect("replaced");
                        ShellErrorCode::ChangedSinceApproval
                    }
                    "launch" => ShellErrorCode::PromptNotTypeable,
                    _ => {
                        let policy = launch.fixture.workspace_path().join(POLICY_FILE_PATH);
                        std::fs::create_dir_all(policy.parent().expect("parent")).expect("dir");
                        std::fs::write(policy, b"not a policy").expect("policy");
                        ShellErrorCode::OutboxUnavailable
                    }
                };
                let approval = if label == "unapproved" {
                    ApprovalId(launch.approval.0 + 1000)
                } else {
                    launch.approval
                };
                let before = launch.workspace_entries();

                let preflight_launch = Launch { approval, ..launch };
                let (result, spawns) = restart_through(&preflight_launch, &id, prompt, &|_| {});

                let error = result.expect_err("refused");
                assert_eq!(error.code, expected, "{label}: its own code");
                assert_eq!(spawns, 0, "{label}: nothing was spawned");
                assert!(
                    !mark_file(&preflight_launch.fixture, &id).exists(),
                    "{label}: no started mark"
                );
                assert_eq!(
                    preflight_launch.fixture.outcome(&id),
                    None,
                    "{label}: no outcome"
                );
                assert_eq!(
                    preflight_launch.workspace_entries(),
                    before,
                    "{label}: nothing created in the workspace"
                );
                assert!(
                    !preflight_launch.outbox_exists(),
                    "{label}: no run subdirectory"
                );
            }
        }

        /// A launchable adapter passes the preflight, which holds no state
        /// and creates nothing: no run subdirectory, the launch slot free,
        /// and the same answer again.
        #[test]
        fn a_passing_real_preflight_creates_no_run_subdirectory_and_holds_no_state() {
            let launch = Launch::new("passes");
            let adapter = AdapterId::parse("claude-code").expect("adapter");
            let prompt = AgentPrompt::new("go").expect("prompt");
            let before = launch.workspace_entries();

            for attempt in 0..2 {
                let answer = tauri::async_runtime::block_on(launch.preflight(
                    launch.approval,
                    &adapter,
                    &prompt,
                ));
                assert_eq!(answer, Ok(()), "attempt {attempt}");
            }

            assert_eq!(launch.workspace_entries(), before, "nothing created");
            assert!(!launch.outbox_exists(), "no run subdirectory");
            assert!(
                launch.adapters.runs.begin_switch().is_ok(),
                "no launch or switch slot is held"
            );
        }

        /// #333: the launch's own checks run again after the mark. A gate
        /// answer that changes between the preflight and the spawn (the
        /// executable replaced, the approval revoked) refuses after the
        /// started mark, which the restart records as a failed spawn:
        /// `uncertain`, never `claimed`, as a refusal at the baseline's one
        /// check did.
        #[test]
        fn a_gate_answer_that_changes_before_the_spawn_records_uncertain_never_claimed() {
            for label in ["replaced", "revoked"] {
                let launch = Launch::new(label);
                let id = prepared_to(&launch.fixture, "claude-code");

                let (result, spawns) = restart_through(&launch, &id, "go", &|launch| {
                    // The window: the preflight passed, the launch's own
                    // checks are about to run.
                    if label == "replaced" {
                        std::fs::write(&launch.executable, b"#!/bin/sh\nexit 1\n")
                            .expect("replaced");
                    } else {
                        launch.gate.gate().revoke(launch.approval).expect("revoked");
                    }
                });

                let dto = result.expect("the restart was cleared to spawn");
                let SwitchRestartResultDto::SpawnFailed { outcome, error } = dto.result else {
                    panic!("{label}: the refusal after the mark is a failed spawn");
                };
                let expected = if label == "replaced" {
                    ShellErrorCode::ChangedSinceApproval
                } else {
                    ShellErrorCode::Revoked
                };
                assert_eq!(error.code, expected, "{label}: the launch's own refusal");
                assert_eq!(outcome, SwitchOutcomeTag::Uncertain, "{label}");
                assert_eq!(spawns, 1, "{label}: the spawn step ran once");
                assert!(mark_file(&launch.fixture, &id).exists(), "{label}: marked");
                assert_eq!(
                    launch.fixture.outcome(&id).as_deref(),
                    Some("uncertain"),
                    "{label}: recorded uncertain, never claimed"
                );
            }
        }
    }
}
