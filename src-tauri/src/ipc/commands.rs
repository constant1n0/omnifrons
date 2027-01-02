//! The demo-harness IPC commands (`harness_spawn`, `harness_stop`,
//! `harness_observe`), the spike slice-2 executable-identity-and-approval
//! commands (`executable_pick_and_probe`, `executable_approve`,
//! `executable_revoke`, `approvals_list`), and the spike slice-3 built-in
//! adapter surface (`workspace_pick`, `workspace_current`,
//! `adapters_list`, and `harness_spawn`'s `kind: "adapter"` case), plus
//! `harness_send_input`, which forwards a line or a key to a live
//! pseudo-terminal run (#187). Registered next to `shell_health`
//! (`crate::shell_health`).
//!
//! No program path or argument vector for a demo-harness request ever
//! crosses IPC (`docs/spike-log.md` § IPC contract): the renderer names a
//! [`dto::HarnessKindDto`] plus small bounded numbers, validated into an
//! `omnifrons_app::HarnessRequest` before the supervisor ever sees it.
//! `harness_spawn`'s `kind: "approved"` and `kind: "adapter"` cases are the
//! two paths that do reach a real, caller-supplied executable, and only
//! ever by canonical path after a `LaunchGate` decision -- never a raw
//! argument vector; `kind: "adapter"`'s own argv comes only from the named
//! adapter's own fixed template (`docs/spike-log.md` § Slice 3). Every
//! error surfaces as a [`dto::ShellError`] with a fixed catalogue message
//! -- never the underlying `SupervisorError::Spawn`'s `io::Error` text,
//! which can carry a real filesystem path.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omnifrons_adapters::{FsOutboxInventory, FsRunOutboxPreparer, JsonOutboxPolicyStore};
use omnifrons_app::outbox_policy::{
    OutboxPolicy, OutboxPolicyStore, POLICY_FILE_PATH, PolicyError,
};
use omnifrons_app::run_outbox::{
    CandidateProbe, EscapeReason, InventoriedEntry, OutboxDeclarationError, OutboxInventory,
    OutboxLocation, PrepareError, PreparedRunSubdirectory, RunOutboxPreparer,
    assemble_run_candidates, assemble_unattributed_candidates, summarize,
    validate_outbox_declaration,
};
use omnifrons_app::{
    AdapterCatalog, ApprovalStore, ApprovalStoreError, EnvPlan, ExecutableProber, FramePayload,
    GateDecision, HarnessKind, HarnessRequest, InvalidRequest, LaunchPlan, LaunchPlanError,
    LaunchRequest, LineAssembler, OutputFrame, ProbedExecutable, ProcessId, ProcessOutput,
    ProcessSupervisor, ProcessTerminalState, StdinPlan, SupervisorError, TerminalChunk,
    TerminalNormalizer, WorkspaceRoot,
};
use omnifrons_domain::adapter::{
    AdapterEvent, AdapterId, AgentPrompt, PromptError, TransportClass,
};
use omnifrons_domain::executable::{ApprovalId, DenialReason};
use omnifrons_domain::outbox::{OutboxFailure, PublishProposal, RunId};
use omnifrons_domain::scope::ScopeMode;
use omnifrons_domain::terminal_input::TerminalInput;
use omnifrons_supervisor::{SendInputError, TokioProcessSupervisor};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::adapter_state::{AdapterState, LaunchOrigin, LaunchTicket, RunTracker, TrackedRun};
use crate::executable_state::{CandidateId, CandidateTable, ExecutableState, ShellLaunchGate};
use crate::harness_log::{self, HarnessLog, HarnessLogDir, HarnessLogError, HarnessLogs};
use crate::ipc::dto::{
    AdapterDescriptorDto, AdapterEventDto, ApprovalDto, AttachedRunDto, CandidateDto,
    CandidateIdDto, EvidenceDto, HarnessFrame, HarnessKindDto, KeptRunDto, OutboxReasonTag,
    OutboxStateTag, OutboxStatusDto, ProbeResultDto, ProcessIdDto, ProcessStatusDto,
    ProcessTerminalStateDto, ShellError, ShellErrorCode, ShellErrorDetail, TerminalInputDto,
    WorkAreaStateTag, WorkspaceDto,
};
use crate::ipc::switch::{SlotClaim, slot_refused};
use crate::kept_run::{FrameSink, KeptRunInfo, KeptRunWriter, KeptRuns};
use crate::outbox_state::{MAX_PROPOSED_ENTRIES, OutboxState, RunRecord, RunTable};
use crate::publication_state::PublicationState;
use omnifrons_app::work_area::WorkAreaRoot;

impl From<SupervisorError> for ShellError {
    /// Maps every `SupervisorError` to a fixed catalogue message. Never
    /// the underlying error's own text: `SupervisorError::Spawn` wraps an
    /// `io::Error` whose `Display` text can (and for a nonexistent-program
    /// error, does) contain the attempted program path.
    fn from(error: SupervisorError) -> Self {
        let (code, message) = match error {
            SupervisorError::Spawn(_) => (
                ShellErrorCode::SpawnFailed,
                "failed to start the requested process",
            ),
            SupervisorError::UnknownProcess => (
                ShellErrorCode::UnknownProcess,
                "no process with that id is known",
            ),
            SupervisorError::AlreadySubscribed => (
                ShellErrorCode::AlreadySubscribed,
                "output for that process id is already subscribed",
            ),
            SupervisorError::TooManyProcesses => (
                ShellErrorCode::TooManyProcesses,
                "too many processes are already running",
            ),
            SupervisorError::PtyUnsupported => (
                ShellErrorCode::PtyUnsupported,
                "pseudo-terminal launches are not available on this platform",
            ),
        };
        Self::new(code, message)
    }
}

impl From<SendInputError> for ShellError {
    /// Maps every reason `TokioProcessSupervisor::send_input` wrote nothing,
    /// or not all of it, to a fixed catalogue message (#187). An unknown id
    /// is the very `unknown-process` error `harness_stop` and
    /// `harness_observe` give, so the renderer handles a forgotten run one
    /// way whichever command met it.
    fn from(error: SendInputError) -> Self {
        match error {
            SendInputError::UnknownProcess => Self::from(SupervisorError::UnknownProcess),
            SendInputError::Unavailable => Self::new(
                ShellErrorCode::InputUnavailable,
                "that process has no live terminal to send input to",
            ),
            SendInputError::WriteFailed => Self::new(
                ShellErrorCode::InputWriteFailed,
                "writing to the terminal failed or timed out, and part of the input may have reached it",
            ),
        }
    }
}

impl From<InvalidRequest> for ShellError {
    fn from(_: InvalidRequest) -> Self {
        Self::new(
            ShellErrorCode::InvalidRequest,
            "the requested rate_hz or lines value is out of the accepted range",
        )
    }
}

impl From<ApprovalStoreError> for ShellError {
    /// Maps every `ApprovalStoreError` to the single
    /// `approval-store-unavailable` code: the four closed reasons a store
    /// operation can fail (unreadable, corrupt, a torn write, a colliding
    /// derived id) are all, from a caller's perspective, "the approval
    /// store is not usable right now" -- none of them is actionable
    /// differently by a caller, so splitting them into separate codes
    /// would add surface with no behavioral payoff.
    fn from(_: ApprovalStoreError) -> Self {
        Self::new(
            ShellErrorCode::ApprovalStoreUnavailable,
            "the approval store is unavailable",
        )
    }
}

impl From<DenialReason> for ShellError {
    /// Maps a `LaunchGate::decide` denial to its catalogue error.
    /// `ChangedSinceApproval` is the one case carrying structured detail
    /// (`ShellErrorDetail`): both digests as short hex prefixes, never in
    /// the message text itself (`docs/spike-log.md` § Slice 2).
    fn from(reason: DenialReason) -> Self {
        match reason {
            DenialReason::Unapproved => Self::new(
                ShellErrorCode::Unapproved,
                "this executable has not been approved",
            ),
            DenialReason::Revoked => Self::new(
                ShellErrorCode::Revoked,
                "the approval for this executable was revoked",
            ),
            DenialReason::ShadowedPath { .. } => Self::new(
                ShellErrorCode::ShadowedPath,
                "the approved path now resolves somewhere else",
            ),
            DenialReason::ChangedSinceApproval { recorded, observed } => Self::with_detail(
                ShellErrorCode::ChangedSinceApproval,
                "the executable's content has changed since it was approved",
                ShellErrorDetail::ChangedSinceApproval {
                    recorded_sha256_short: recorded.short_hex(),
                    observed_sha256_short: observed.short_hex(),
                },
            ),
            DenialReason::ProbeFailed(ref outcome) => Self::from_probe_failure(outcome),
        }
    }
}

impl From<LaunchPlanError> for ShellError {
    /// Maps a `HarnessAdapter::build_launch` failure to its catalogue
    /// error (`docs/spike-log.md` § Slice 3). `CwdOutsideWorkspace` and
    /// `PromptChannelUnsupported` are both structurally unreachable in
    /// this slice's own wired flow (every built-in adapter always uses
    /// the workspace's own path as cwd, and each declares exactly the
    /// prompt channel its own `build_launch` implements) -- mapped
    /// defensively rather than left a `todo!()`, so this stays total.
    /// `PromptNotTypeable` is reachable: a `pty-cli` launch whose prompt
    /// carries a control character the terminal's line discipline would
    /// interpret is refused by `PtyCli::build_launch` (spike slice 4).
    fn from(error: LaunchPlanError) -> Self {
        match error {
            LaunchPlanError::SecretShapedEnvKey(_) => Self::new(
                ShellErrorCode::SecretShapedEnv,
                "the adapter declared an environment variable that looks secret-shaped",
            ),
            LaunchPlanError::CwdOutsideWorkspace => Self::new(
                ShellErrorCode::WorkspaceUnavailable,
                "the working directory resolves outside the workspace",
            ),
            LaunchPlanError::PromptChannelUnsupported => Self::new(
                ShellErrorCode::InvalidRequest,
                "this adapter's prompt channel is not supported",
            ),
            LaunchPlanError::PromptNotTypeable => Self::new(
                ShellErrorCode::PromptNotTypeable,
                "prompt contains control characters a terminal would interpret",
            ),
            // Structurally unreachable in the wired flow (every adapter
            // plan is an allowlist); mapped defensively so this stays total.
            LaunchPlanError::AssignmentOnInheritedEnv => Self::new(
                ShellErrorCode::InvalidRequest,
                "this launch plan cannot declare an output directory",
            ),
        }
    }
}

impl From<PrepareError> for ShellError {
    /// Maps every run-subdirectory preparation failure to
    /// `outbox-unavailable` (HAP-001-R10, D14): a launch without a
    /// verified output location is refused, whichever step failed, and an
    /// invalid declaration blocks every launch under it (HAP-001-R8). The
    /// message names the step class, never a path or the underlying
    /// error's text.
    fn from(error: PrepareError) -> Self {
        let message = match error {
            PrepareError::Declaration(_) => {
                "the declared outbox is invalid or unavailable, so no run subdirectory can be \
                 declared"
            }
            PrepareError::OutboxMissing | PrepareError::OutboxUnopenable => {
                "the outbox could not be created or opened"
            }
            PrepareError::AlreadyExists => {
                "something already sits at the run subdirectory path; remove it and relaunch"
            }
            PrepareError::CreateFailed | PrepareError::OpenFailed => {
                "the run subdirectory could not be created"
            }
            PrepareError::Verification(_) => "the run subdirectory could not be verified by handle",
        };
        Self::new(ShellErrorCode::OutboxUnavailable, message)
    }
}

impl From<PolicyError> for ShellError {
    /// Maps a policy that cannot be loaded to `outbox-invalid`: the
    /// declaration itself is unknowable, so ingestion is blocked
    /// (HAP-001-R8, R40).
    fn from(_: PolicyError) -> Self {
        Self::new(
            ShellErrorCode::OutboxInvalid,
            "the classification policy could not be loaded",
        )
    }
}

impl From<OutboxDeclarationError> for ShellError {
    /// Maps a declaration failure to its HAP-001 token: `outbox-invalid`
    /// for a link or an escape, `outbox-unavailable` for a non-directory.
    fn from(error: OutboxDeclarationError) -> Self {
        match error.failure() {
            OutboxFailure::OutboxInvalid => Self::new(
                ShellErrorCode::OutboxInvalid,
                "the declared outbox resolves outside the project or is a link",
            ),
            OutboxFailure::OutboxUnavailable => Self::new(
                ShellErrorCode::OutboxUnavailable,
                "the declared outbox is not a readable directory",
            ),
        }
    }
}

impl From<PromptError> for ShellError {
    /// Maps an `AgentPrompt::new` validation failure to its catalogue
    /// error.
    fn from(error: PromptError) -> Self {
        match error {
            PromptError::TooLarge => Self::new(
                ShellErrorCode::PromptTooLarge,
                "the prompt exceeds the size limit",
            ),
            PromptError::ContainsNul => Self::new(
                ShellErrorCode::InvalidRequest,
                "the prompt contains an interior NUL byte",
            ),
        }
    }
}

/// The accepted range for `harness_stop`'s `deadline_ms`, inclusive on both
/// ends. A caller-supplied deadline is IPC-controlled input like any other
/// argument, and an unbounded value would let a single `harness_stop` call
/// block its blocking-thread slot indefinitely (`docs/spike-log.md` § IPC
/// contract).
const MIN_DEADLINE_MS: u64 = 1;
const MAX_DEADLINE_MS: u64 = 30_000;

/// Validate `deadline_ms` into a bounded [`Duration`], or a catalogue
/// [`ShellError`] if it falls outside `1..=30_000`.
fn validate_deadline_ms(deadline_ms: u64) -> Result<Duration, ShellError> {
    if (MIN_DEADLINE_MS..=MAX_DEADLINE_MS).contains(&deadline_ms) {
        Ok(Duration::from_millis(deadline_ms))
    } else {
        Err(ShellError::new(
            ShellErrorCode::InvalidRequest,
            "deadlineMs must be between 1 and 30000",
        ))
    }
}

/// Run `work` on the blocking pool, as every command that blocks does, and
/// answer its value.
///
/// # Errors
///
/// `panicked()` when the task panicked (or was cancelled): the calling
/// command's own error, as pathless as its others. Re-panicking instead
/// would leave the command's promise unsettled, since Tauri never settles
/// an async command whose future panics.
pub(crate) async fn run_blocking<T, E, Work, Panicked>(
    panicked: Panicked,
    work: Work,
) -> Result<T, E>
where
    Work: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
    Panicked: FnOnce() -> E,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_join_error| panicked())
}

/// The answer [`run_blocking`] gives for a panicked task: `code`, one the
/// command already answers, with `message` naming what was not done.
pub(crate) fn task_panicked(
    code: ShellErrorCode,
    message: &'static str,
) -> impl FnOnce() -> ShellError {
    move || ShellError::new(code, message)
}

/// Poison `mutex` as a command body that panics while holding it would:
/// a thread takes the lock and panics.
#[cfg(test)]
pub(crate) fn poison<T: Send>(mutex: &Mutex<T>) {
    std::thread::scope(|scope| {
        let holder = scope.spawn(|| {
            let _held = mutex.lock();
            panic!("a holder of the lock panics");
        });
        assert!(holder.join().is_err(), "the holder panicked");
    });
    assert!(mutex.is_poisoned(), "the panic poisoned the lock");
}

/// Run `f` against a cloned handle to the managed supervisor, on a blocking
/// thread, so a blocking `ProcessSupervisor` call (`spawn`/`stop`/
/// `subscribe`) never stalls the async executor.
///
/// `TokioProcessSupervisor` is itself a cheap `Clone` handle over shared
/// state (`omnifrons_supervisor`'s own doc comment), managed with no outer
/// `Mutex`: cloning it here, once per command, is what lets an unrelated
/// command (say, `harness_observe` of a different process) run concurrently
/// with a long-running `harness_stop` instead of queuing behind it -- a
/// single shared `Mutex<TokioProcessSupervisor>` would otherwise hold the
/// lock for that call's entire, deadline-bounded duration.
///
/// Takes `app` rather than a `State<'_, _>` directly: `State` borrows from
/// the app and is not `'static`, so it cannot be moved into
/// `spawn_blocking`'s closure -- fetching it again, inside the closure,
/// via `AppHandle::state` is the documented way to move managed state onto
/// another thread (Tauri's state-management docs: "if you need to move
/// the state into a thread where using an `AppHandle` is easier").
///
/// # Errors
///
/// `panicked()`, the calling command's own error, when the blocking task
/// panicked ([`run_blocking`]).
pub(crate) async fn with_supervisor<T, E, F, Panicked>(
    app: AppHandle,
    panicked: Panicked,
    f: F,
) -> Result<T, E>
where
    F: FnOnce(&mut TokioProcessSupervisor) -> T + Send + 'static,
    T: Send + 'static,
    Panicked: FnOnce() -> E,
{
    run_blocking(panicked, move || {
        let mut supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
        f(&mut supervisor)
    })
    .await
}

/// Start a detached forwarder thread that relays every captured frame from
/// `receiver` onto `on_frame` until the channel closes (the frontend
/// navigated away or dropped it) or the process's output channel itself
/// closes (the process is confirmed terminal and fully drained). Shared
/// by both the demo-harness and approved-launch spawn paths.
fn forward_output(id: ProcessId, receiver: Receiver<OutputFrame>, on_frame: Channel<HarnessFrame>) {
    let id_dto = ProcessIdDto::from(id);
    std::thread::spawn(move || {
        let mut send_failures = 0u32;
        for frame in receiver {
            if on_frame
                .send(HarnessFrame::from_domain(id_dto, frame))
                .is_err()
            {
                send_failures += 1;
                break;
            }
        }
        if send_failures > 0 {
            tracing::warn!(
                pid = id_dto.0,
                send_failures,
                "harness output forwarder stopped after a channel send failure"
            );
        }
    });
}

/// Start a detached forwarder thread for an adapter launch: every captured
/// raw frame is mapped to the zero, one, or several `event`/`state` wire
/// frames it produces, which are then kept and relayed through `kept` in
/// order (`crate::kept_run`; `docs/spike-log.md` § Slice 3: `stdout`/`stderr` raw frames are never
/// emitted for an adapter launch). The mapping is chosen by the adapter's
/// transport class: [`adapter_wire_frames`] (a `LineAssembler` plus the
/// adapter's own `parse_line`) for `StructuredStreamingCli`, or
/// [`pty_wire_frames`] (a `TerminalNormalizer` over the raw text) for `Pty`
/// (`docs/spike-log.md` § Slice 4).
///
/// `adapter_id` is looked up in the managed [`AdapterState`] catalog
/// inside this thread (via a cloned `app`), never carried in as a
/// borrowed reference: this thread outlives the command call that started
/// it.
///
/// # Panics
///
/// Panics if `adapter_id` is not present in the managed catalog -- callers
/// must validate it against the catalog before ever reaching this
/// function.
fn forward_adapter_output(
    id: ProcessId,
    adapter_id: AdapterId,
    run_id: RunId,
    receiver: Receiver<OutputFrame>,
    kept: KeptRunWriter,
    app: AppHandle,
) {
    let id_dto = ProcessIdDto::from(id);
    std::thread::spawn(move || {
        let adapter_state = app.state::<AdapterState>();
        let adapter = adapter_state.catalog.get(&adapter_id).expect(
            "adapter_id must already have been validated against the catalog before spawning",
        );

        // Every adapter launch prepared a run subdirectory before spawn
        // (`spawn_adapter_harness`), so the sequencer records the run's
        // proposals and inventories the subdirectory at run end
        // (`docs/spike-log.md` § Slice 5).
        let outbox_state = app.state::<OutboxState>();
        // Spike slice 5d: the run-end wrong-root scan (HAP-001 D16) rides
        // the same tracker, when a workspace is active to walk.
        let scan = crate::lock_recovery::lock(
            &app.state::<AdapterState>().active_workspace,
            "active_workspace",
        )
        .clone()
        .map(|workspace| RunEndScan {
            workspace,
            work_area: app.state::<PublicationState>().work_area.clone(),
            policy_store: outbox_state.policy_store,
            state: Arc::clone(&app.state::<Arc<crate::wrong_root_state::WrongRootState>>()),
        });
        let tracker = match scan {
            Some(scan) => RunEndTracker::with_wrong_root_scan(
                Arc::clone(&outbox_state.runs),
                id,
                outbox_state.inventory,
                scan,
            ),
            None => RunEndTracker::new(Arc::clone(&outbox_state.runs), id, outbox_state.inventory),
        }
        .with_run_end_clock(Arc::clone(
            &app.state::<Arc<crate::memory_state::RunEndClock>>(),
        ));
        let mut sequencer = AdapterWireSequencer::with_outbox(id_dto, tracker);

        // The run's harness log opens here, on the forwarder thread, before
        // the first frame is relayed, so its announcement is the first
        // frame of the run (`crate::harness_log`).
        let (mut run_log, opening) =
            open_run_log(&app.state::<HarnessLogs>().0, &run_id, &adapter_id);
        let mut send = keep_and_send(&kept);
        let terminal = match forwarder_for(adapter.describe().transport_class) {
            ForwarderKind::Line => {
                let mut assembler = LineAssembler::new();
                relay_logged_run(
                    id_dto,
                    receiver,
                    &mut send,
                    &mut run_log,
                    &mut sequencer,
                    opening,
                    &mut |sequencer, frame| {
                        adapter_wire_frames(adapter, &mut assembler, sequencer, frame)
                    },
                )
            }
            ForwarderKind::Pty => {
                let mut forwarder = PtyForwarder::new();
                relay_logged_run(
                    id_dto,
                    receiver,
                    &mut send,
                    &mut run_log,
                    &mut sequencer,
                    opening,
                    &mut |sequencer, frame| pty_wire_frames(&mut forwarder, sequencer, frame),
                )
            }
        };
        // The run is drained, logged and its run end concluded: a switch
        // waiting on it may now take its inventory (`crate::ipc::switch`).
        // Logged only when the log holds the run to its state line.
        let logged = run_log.log.is_some() && terminal.is_some();
        adapter_state
            .runs
            .record_finished_with_log(&run_id, terminal, logged);
    });
}

/// The forwarder's `send` for an adapter run: keep the frame, which sends
/// it to the window attached to the run. Always `true`: a window that went
/// away costs only its own sink, and [`relay_logged_run`], which stops
/// sending for good at the first `false`, goes on keeping the run.
fn keep_and_send(kept: &KeptRunWriter) -> impl FnMut(HarnessFrame) -> bool + '_ {
    move |frame| {
        kept.push(frame);
        true
    }
}

/// Keeps a launched run, unless its caller was already told the launch timed
/// out: its process is then about to be stopped, the panel has put the
/// earlier run back, and that run stays the kept one.
fn keep_run(
    runs: &KeptRuns,
    progress: &LaunchProgress,
    info: KeptRunInfo,
    sink: FrameSink,
) -> KeptRunWriter {
    if progress.accept() {
        runs.begin(info, sink)
    } else {
        KeptRunWriter::unkept(info, sink)
    }
}

/// A Tauri channel as a kept run's sink.
fn channel_sink(channel: Channel<HarnessFrame>) -> FrameSink {
    Box::new(move |frame| channel.send(frame).is_ok())
}

/// Relay one adapter run: send the `opening` event, then for every raw
/// frame of `receiver`, in order, log it ([`log_frame`]), map it with
/// `map`, and send the result through `send` (`false` means the renderer
/// channel is closed).
///
/// A closed channel never stops the loop: the frames after it are still
/// logged and mapped but no longer sent, so the receiver is drained to the
/// terminal frame, the log ends with its state line, and the run-end
/// tracker inside `sequencer` sees the terminal frame. The loop ends when
/// the receiver closes (the process is confirmed terminal and drained).
/// Returns the terminal state the run's own terminal frame carried, or
/// `None` when the output ended without one.
fn relay_logged_run(
    id_dto: ProcessIdDto,
    receiver: Receiver<OutputFrame>,
    send: &mut dyn FnMut(HarnessFrame) -> bool,
    run_log: &mut RunLog,
    sequencer: &mut AdapterWireSequencer,
    opening: AdapterEventDto,
    map: &mut dyn FnMut(&mut AdapterWireSequencer, OutputFrame) -> Vec<HarnessFrame>,
) -> Option<ProcessTerminalState> {
    let mut send_failures = 0u32;
    let mut terminal = None;
    let mut open = send(sequencer.shell_event(opening));
    if !open {
        send_failures += 1;
    }
    for frame in receiver {
        if let FramePayload::State(state) = &frame.payload {
            terminal = Some(*state);
        }
        let mut frames = log_frame(run_log, sequencer, &frame);
        frames.extend(map(sequencer, frame));
        if !open {
            continue;
        }
        for wire_frame in frames {
            if !send(wire_frame) {
                send_failures += 1;
                open = false;
                break;
            }
        }
    }
    if send_failures > 0 {
        tracing::warn!(
            pid = id_dto.0,
            send_failures,
            "adapter output forwarder lost its channel; the run was still drained and logged"
        );
    }
    terminal
}

/// One run's harness log as the forwarder holds it: the open log, or
/// `None` when it could not be opened or a write failed (the run goes on
/// without it).
struct RunLog {
    log: Option<HarnessLog>,
}

impl RunLog {
    /// Write `frame` to the log. Returns the diagnostic text, once, when
    /// the write fails; the log is then dropped and later calls are
    /// no-ops.
    fn record(&mut self, frame: &OutputFrame) -> Option<String> {
        let log = self.log.as_mut()?;
        let written = match &frame.payload {
            FramePayload::Text { .. } => log.write_frame(frame),
            FramePayload::State(state) => {
                log.write_state(&ProcessTerminalStateDto::from(*state), frame.dropped_before)
            }
        };
        match written {
            Ok(()) => None,
            Err(error) => {
                self.log = None;
                Some(log_unavailable_text(error))
            }
        }
    }
}

/// The diagnostic text for a log that is not available: the I/O error kind
/// only, never a path.
fn log_unavailable_text(error: HarnessLogError) -> String {
    format!("harness log unavailable: {error}")
}

/// Prune old logs, then open the log for `run_id`. Returns the run's log
/// and the first event of the run: `harness-log` when the log opened, or
/// one `Diagnostic` (and a log that records nothing) when it could not --
/// a missing log never fails the run.
fn open_run_log(
    dir: &Result<HarnessLogDir, HarnessLogError>,
    run_id: &RunId,
    adapter_id: &AdapterId,
) -> (RunLog, AdapterEventDto) {
    let opened = match dir {
        Ok(dir) => {
            // One slot is left for the log about to be created.
            let report = harness_log::prune(dir, harness_log::RETAINED_LOGS - 1);
            if report.failed > 0 {
                tracing::debug!(
                    failed = report.failed,
                    "old harness logs could not be deleted"
                );
            }
            HarnessLog::open(dir, run_id, adapter_id)
        }
        Err(error) => Err(*error),
    };
    match opened {
        Ok(log) => (
            RunLog { log: Some(log) },
            AdapterEventDto::HarnessLog {
                run_id: run_id.as_str().to_string(),
                name: HarnessLogDir::relative_name(run_id),
            },
        ),
        Err(error) => (
            RunLog { log: None },
            AdapterEventDto::Diagnostic {
                text: log_unavailable_text(error),
            },
        ),
    }
}

/// Log `frame` before it is relayed; the frames to send ahead of its own
/// mapping: none, or the single diagnostic of a failed write. Runs on the
/// forwarder thread, synchronously, so the log order is the receive order;
/// a slow disk slows the relay, bounded by the log's byte cap.
fn log_frame(
    run_log: &mut RunLog,
    sequencer: &mut AdapterWireSequencer,
    frame: &OutputFrame,
) -> Vec<HarnessFrame> {
    run_log
        .record(frame)
        .map(|text| sequencer.shell_event(AdapterEventDto::Diagnostic { text }))
        .into_iter()
        .collect()
}

/// The two ways [`forward_adapter_output`] can map a launch's raw frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForwarderKind {
    /// Slice 3's line assembler plus the adapter's own `parse_line`.
    Line,
    /// Slice 4's byte normalizer over a [`PtyForwarder`].
    Pty,
}

/// Which forwarder a launch gets, decided by the adapter's transport class
/// alone -- pure, so the dispatch [`forward_adapter_output`] performs is
/// testable without Tauri state or a live process.
const fn forwarder_for(transport: TransportClass) -> ForwarderKind {
    match transport {
        TransportClass::StructuredStreamingCli => ForwarderKind::Line,
        TransportClass::Pty => ForwarderKind::Pty,
    }
}

/// The per-launch state of the PTY forwarder (`docs/spike-log.md` §
/// Slice 4): the normalizer whose state persists across raw frames (a
/// sequence or a multi-byte character may straddle two frames), and the
/// `dropped_before` accumulated from raw frames that produced no wire
/// frame yet, so a drop count is never lost to a silent frame.
struct PtyForwarder {
    normalizer: TerminalNormalizer,
    pending_dropped_before: u64,
}

impl PtyForwarder {
    fn new() -> Self {
        Self {
            normalizer: TerminalNormalizer::new(),
            pending_dropped_before: 0,
        }
    }

    /// The `dropped_before` for the next wire frame: everything pending,
    /// then zero for the frames after it.
    fn take_dropped_before(&mut self) -> u64 {
        std::mem::take(&mut self.pending_dropped_before)
    }
}

/// Map one captured raw frame of a PTY launch to the wire frames it
/// produces, in order -- pure over `forwarder`/`sequencer`, so the
/// forwarder's behavior is unit-testable without a live process:
///
/// - a `stdout` text frame's text (plus a trailing `\n` unless
///   `continued`, restoring the line end the supervisor's framing
///   consumed) is pushed through the normalizer; each `Text` chunk becomes
///   a `terminal-text` event (adjacent text chunks coalesced), each action
///   a `terminal-action` event, and, when the drop counts changed, exactly
///   one `terminal-drops` event closes the frame;
/// - a `stderr` text frame becomes one `Diagnostic` event exactly as on the
///   line path (a terminal has no stderr: the only such frame is the
///   supervisor's own synthetic `stdin write failed`);
/// - a `State` frame first finishes the normalizer (a sequence still open
///   is malformed and reported as drops), then becomes the `state` frame.
///
/// The raw frame's `dropped_before` (summed with whatever earlier frames
/// left pending) rides on the first wire frame produced, `0` on the rest.
fn pty_wire_frames(
    forwarder: &mut PtyForwarder,
    sequencer: &mut AdapterWireSequencer,
    frame: OutputFrame,
) -> Vec<HarnessFrame> {
    forwarder.pending_dropped_before = forwarder
        .pending_dropped_before
        .saturating_add(frame.dropped_before);

    let (chunks, terminal) = match frame.payload {
        omnifrons_app::FramePayload::Text {
            stream: omnifrons_app::OutputStream::Stdout,
            text,
            continued,
        } => {
            let mut bytes = text.into_bytes();
            if !continued {
                bytes.push(b'\n');
            }
            (forwarder.normalizer.push(&bytes), None)
        }
        omnifrons_app::FramePayload::Text {
            stream: omnifrons_app::OutputStream::Stderr,
            text,
            continued: _,
        } => {
            let dropped_before = forwarder.take_dropped_before();
            return vec![sequencer.event(dropped_before, AdapterEvent::Diagnostic { text })];
        }
        omnifrons_app::FramePayload::State(state) => (forwarder.normalizer.finish(), Some(state)),
    };

    let mut events: Vec<AdapterEvent> = Vec::new();
    for chunk in chunks {
        match chunk {
            TerminalChunk::Text(text) => match events.last_mut() {
                Some(AdapterEvent::TerminalText { text: previous }) => previous.push_str(&text),
                _ => events.push(AdapterEvent::TerminalText { text }),
            },
            TerminalChunk::Action(action) => events.push(AdapterEvent::TerminalAction(action)),
        }
    }
    let drops = forwarder.normalizer.take_drops();
    if !drops.is_zero() {
        events.push(AdapterEvent::TerminalDrops(drops));
    }

    let mut frames: Vec<HarnessFrame> = events
        .into_iter()
        .map(|event| {
            let dropped_before = forwarder.take_dropped_before();
            sequencer.event(dropped_before, event)
        })
        .collect();
    if let Some(state) = terminal {
        let dropped_before = forwarder.take_dropped_before();
        frames.extend(sequencer.state(dropped_before, state));
    }
    frames
}

/// The run-end side of one adapter launch's outbox (spike slice 5,
/// HAP-001-R11, R12): records every `artifact.publish` proposal the run
/// surfaces, and at the terminal state inventories the run subdirectory
/// through the held handle, attributes each entry by digest against those
/// proposals, classifies it, caps the held handles (D22), stores the
/// candidates on the run's record, and reports the summary.
struct RunEndTracker {
    runs: Arc<Mutex<RunTable>>,
    id: ProcessId,
    inventory: FsOutboxInventory,
    /// The wrong-root scan attached to this launch (spike slice 5d,
    /// HAP-001 D16): `None` for a launch with no active workspace, and in
    /// this module's own tests of the outbox half alone.
    scan: Option<RunEndScan>,
    /// Told when the run ends (RSP-001 S5: an ended run makes an earlier
    /// memory publish `publication-pending`). `None` in this module's own
    /// tests of the outbox half alone.
    run_end_clock: Option<Arc<crate::memory_state::RunEndClock>>,
}

/// What the run-end wrong-root scan needs, captured when the forwarder
/// thread starts so `finish` never touches Tauri state (spike slice 5d).
struct RunEndScan {
    /// The active workspace root the scan walks.
    workspace: omnifrons_app::WorkspaceRoot,
    /// The configured product work area, holding the ignore ledger.
    work_area: std::path::PathBuf,
    /// Loads the project's classification policy.
    policy_store: omnifrons_adapters::JsonOutboxPolicyStore,
    /// Where the findings are left for `misplaced_list`.
    state: Arc<crate::wrong_root_state::WrongRootState>,
}

impl RunEndTracker {
    fn new(runs: Arc<Mutex<RunTable>>, id: ProcessId, inventory: FsOutboxInventory) -> Self {
        Self {
            runs,
            id,
            inventory,
            scan: None,
            run_end_clock: None,
        }
    }

    /// The same tracker, also recording the run's end on `clock`.
    fn with_run_end_clock(mut self, clock: Arc<crate::memory_state::RunEndClock>) -> Self {
        self.run_end_clock = Some(clock);
        self
    }

    /// A tracker that also runs the wrong-root scan at run end.
    fn with_wrong_root_scan(
        runs: Arc<Mutex<RunTable>>,
        id: ProcessId,
        inventory: FsOutboxInventory,
        scan: RunEndScan,
    ) -> Self {
        Self {
            runs,
            id,
            inventory,
            scan: Some(scan),
            run_end_clock: None,
        }
    }

    /// The wrong-root scan's own event, appended after `candidates` and
    /// before the terminal `state` frame: counts only, never a name and
    /// never a path (HAP-001-R5, RCS-001-R14). A scan that could not run
    /// is a fixed diagnostic, never a claim that nothing was misplaced.
    fn misplaced_events(&self) -> Vec<AdapterEventDto> {
        let Some(scan) = &self.scan else {
            return Vec::new();
        };
        match crate::ipc::wrong_root::scan_project(
            scan.policy_store,
            &scan.workspace,
            &scan.work_area,
            &scan.state,
        ) {
            Ok(summary) => vec![AdapterEventDto::Misplaced {
                scanned: summary.scanned,
                findings: summary.findings,
                ignored: summary.ignored,
                excluded: summary.excluded,
                unreadable: summary.unreadable,
                truncated: summary.truncated,
            }],
            Err(_) => vec![AdapterEventDto::Diagnostic {
                text: "the project could not be scanned for output written outside the outbox"
                    .to_string(),
            }],
        }
    }

    /// Remember one proposal the run surfaced (a proposal only; the
    /// digests it names are compared, never trusted).
    fn record_proposal(&self, proposal: PublishProposal) {
        if let Some(record) = crate::lock_recovery::lock(&self.runs, "runs").get_mut(self.id) {
            record.push_proposal(proposal);
        }
    }

    /// The run ended: inventory its subdirectory and produce, in order,
    /// one `diagnostic` for proposed entries counted beyond the per-run
    /// cap, one `diagnostic` per recorded proposal naming a digest no entry
    /// carries, the `candidates` summary, -- only if the record was
    /// gone by the time the inventory completed -- one `diagnostic` saying
    /// how many candidates were not retained, and finally, when a
    /// workspace is active, the wrong-root scan's own `misplaced` counts
    /// (spike slice 5d). Only the outbox half is empty for a launch with
    /// no record; the scan runs either way. Two phases under two lock scopes ([`Self::snapshot`], then
    /// the inventory on a duplicate of the held handle outside the lock,
    /// then [`Self::conclude`]), so a concurrent `candidates_list` never
    /// waits on file hashing.
    fn finish(&self) -> Vec<AdapterEventDto> {
        if let Some(clock) = &self.run_end_clock {
            clock.record(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs()),
            );
        }
        let mut events = match self.snapshot() {
            RunEndPhase::NoRecord => Vec::new(),
            RunEndPhase::HandleUnavailable => vec![inventory_failed_diagnostic()],
            RunEndPhase::Ready(input) => self.conclude(*input),
        };
        events.extend(self.misplaced_events());
        events
    }

    /// Phase one, under the table's lock: what the inventory needs from
    /// the run's record -- a duplicate of the held handle, the policy, the
    /// proposals, the run id, and the proposal-cap counts.
    fn snapshot(&self) -> RunEndPhase {
        let table = crate::lock_recovery::lock(&self.runs, "runs");
        let Some(record) = table.get(self.id) else {
            return RunEndPhase::NoRecord;
        };
        match record.subdirectory_clone() {
            Ok(subdirectory) => RunEndPhase::Ready(Box::new(RunEndInput {
                subdirectory,
                policy: record.policy().clone(),
                proposals: record.proposals().to_vec(),
                run_id: record.run_id().clone(),
                recorded_entries: record.recorded_proposal_entries(),
                dropped_entries: record.dropped_proposal_entries(),
            })),
            Err(_) => RunEndPhase::HandleUnavailable,
        }
    }

    /// Phase two: inventory, attribute, classify, summarize, then store
    /// through the table (where the D22 cap is applied). If the record was
    /// evicted or forgotten in between, the table hands the candidates
    /// back: their handles are released here, explicitly, and the loss is
    /// reported as a diagnostic naming the run id and the count -- never
    /// silently.
    fn conclude(&self, input: RunEndInput) -> Vec<AdapterEventDto> {
        let RunEndInput {
            subdirectory,
            policy,
            proposals,
            run_id,
            recorded_entries,
            dropped_entries,
        } = input;
        let Ok(entries) = self
            .inventory
            .inventory(&subdirectory.handle, &subdirectory.path)
        else {
            return vec![inventory_failed_diagnostic()];
        };
        let assembled = assemble_run_candidates(&run_id, entries, &proposals, &policy);
        let summary = summarize(&assembled);

        let mut events: Vec<AdapterEventDto> = Vec::new();
        if dropped_entries > 0 {
            events.push(AdapterEventDto::Diagnostic {
                text: format!(
                    "artifact.publish named {dropped_entries} entries beyond the \
                     {recorded_entries} recorded for this run (the cap is \
                     {MAX_PROPOSED_ENTRIES} per run); they were not recorded and took no part \
                     in attribution"
                ),
            });
        }
        events.extend(assembled.unmatched_proposals.iter().map(|entry| {
            AdapterEventDto::Diagnostic {
                text: format!(
                    "artifact.publish names {} by a digest not found in the run subdirectory ({})",
                    entry.name,
                    entry.sha256.short_hex()
                ),
            }
        }));
        events.push(AdapterEventDto::Candidates {
            run_id: run_id.as_str().to_string(),
            total: summary.total,
            candidate: summary.candidate,
            outbox_escape: summary.outbox_escape,
            outbox_linked: summary.outbox_linked,
            attributed: summary.attributed,
            unattributed: summary.unattributed,
            unreadable: summary.unreadable,
            unmatched_proposals: summary.unmatched_proposals,
        });

        // The handle cap (HAP-001 D22) is applied by the table, under its
        // lock, against every other remembered run's held handles.
        let stored = crate::lock_recovery::lock(&self.runs, "runs")
            .store_candidates(self.id, assembled.candidates);
        if let Err(not_retained) = stored {
            let count = not_retained.len();
            drop(not_retained);
            events.push(AdapterEventDto::Diagnostic {
                text: format!(
                    "the record of run {run_id} was no longer remembered when its inventory \
                     completed; {count} candidates were not retained and their handles were \
                     released"
                ),
            });
        }
        events
    }
}

/// What [`RunEndTracker::snapshot`] captured under the table's lock for
/// the inventory that follows outside it.
#[derive(Debug)]
struct RunEndInput {
    subdirectory: PreparedRunSubdirectory,
    policy: OutboxPolicy,
    proposals: Vec<PublishProposal>,
    run_id: RunId,
    recorded_entries: usize,
    dropped_entries: u64,
}

/// The outcome of [`RunEndTracker::snapshot`].
#[derive(Debug)]
enum RunEndPhase {
    /// The launch has no record (never an adapter launch that prepared an
    /// outbox, or already forgotten): nothing to inventory.
    NoRecord,
    /// The held handle could not be duplicated: reported, not inventoried.
    HandleUnavailable,
    /// Everything the inventory needs.
    Ready(Box<RunEndInput>),
}

/// The fixed diagnostic for a run subdirectory that could not be
/// inventoried at run end; never the underlying error's text.
fn inventory_failed_diagnostic() -> AdapterEventDto {
    AdapterEventDto::Diagnostic {
        text: "the run subdirectory could not be inventoried".to_string(),
    }
}

/// The shell's own `seq` for one adapter launch's wire frames: a
/// contiguous count of the `event`/`state` frames actually emitted for
/// that launch, starting at `0`.
///
/// Deliberately not the captured raw frame's own `seq`: a raw frame can
/// produce zero wire frames (a continuation still being assembled), one,
/// or several (R3-004: a line carrying several content blocks yields one
/// `event` per block), so raw `seq` would leave gaps and duplicates on the
/// event stream -- and the renderer keys transcript entries by
/// `${id}-${seq}`, so a duplicate would collide. Keeping the wire `seq`
/// contiguous per launch is what `docs/spike-log.md` § Slice 3's own wire
/// examples already show.
///
/// With a [`RunEndTracker`] attached (every adapter launch; spike slice
/// 5), every `ArtifactPublish` event passing through is recorded, and the
/// terminal `state` frame is preceded by the tracker's run-end events --
/// so `state` stays the last frame of the launch and `seq` stays
/// contiguous across them.
struct AdapterWireSequencer {
    id: ProcessIdDto,
    next_seq: u64,
    tracker: Option<RunEndTracker>,
}

impl AdapterWireSequencer {
    /// A sequencer with no run tracker. Test-only: every production
    /// adapter launch prepares a run subdirectory and attaches a tracker
    /// ([`Self::with_outbox`]), so no production path needs one.
    #[cfg(test)]
    fn new(id: ProcessIdDto) -> Self {
        Self {
            id,
            next_seq: 0,
            tracker: None,
        }
    }

    fn with_outbox(id: ProcessIdDto, tracker: RunEndTracker) -> Self {
        Self {
            id,
            next_seq: 0,
            tracker: Some(tracker),
        }
    }

    fn next_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// An event the shell itself raises (the `harness-log` announcement, a
    /// log diagnostic): next sequence number, no drops.
    fn shell_event(&mut self, event: AdapterEventDto) -> HarnessFrame {
        let seq = self.next_seq();
        HarnessFrame::event_dto(self.id, seq, 0, event)
    }

    fn event(&mut self, dropped_before: u64, event: AdapterEvent) -> HarnessFrame {
        if let (Some(tracker), AdapterEvent::ArtifactPublish(proposal)) = (&self.tracker, &event) {
            tracker.record_proposal(proposal.clone());
        }
        let seq = self.next_seq();
        HarnessFrame::event(self.id, seq, dropped_before, event)
    }

    /// The frames the raw `State` frame produces: the tracker's run-end
    /// events, if any, then the terminal `state` frame, always last. The
    /// raw frame's `dropped_before` rides on the first of them.
    fn state(&mut self, dropped_before: u64, state: ProcessTerminalState) -> Vec<HarnessFrame> {
        let run_end = self
            .tracker
            .as_ref()
            .map(RunEndTracker::finish)
            .unwrap_or_default();
        let mut dropped_before = Some(dropped_before);
        let mut frames: Vec<HarnessFrame> = run_end
            .into_iter()
            .map(|event| {
                let seq = self.next_seq();
                HarnessFrame::event_dto(self.id, seq, dropped_before.take().unwrap_or(0), event)
            })
            .collect();
        let seq = self.next_seq();
        frames.push(HarnessFrame::State {
            id: self.id,
            seq,
            dropped_before: dropped_before.take().unwrap_or(0),
            terminal: state.into(),
        });
        frames
    }
}

/// Map one captured raw frame of an adapter launch to the wire frames it
/// produces, in order -- pure over `assembler`/`sequencer`, so the
/// forwarder's behavior is unit-testable without a live process:
///
/// - a stdout text frame is fed to `assembler`; nothing is emitted until
///   it completes a line, and then `adapter.parse_line`'s events (or one
///   `Unknown { truncated: true }` for a truncated line) each become an
///   `event` frame, the line's summed `dropped_before` (R3-002) attached
///   to the first of them and `0` to the rest;
/// - a stderr text frame becomes one `Diagnostic` `event` frame with the
///   raw frame's own `dropped_before`;
/// - a `State` frame first flushes any partial line still pending in
///   `assembler` (its terminator can no longer arrive) as
///   `Unknown { truncated: true }`, then becomes the `state` frame.
fn adapter_wire_frames(
    adapter: &dyn omnifrons_app::HarnessAdapter,
    assembler: &mut LineAssembler,
    sequencer: &mut AdapterWireSequencer,
    frame: OutputFrame,
) -> Vec<HarnessFrame> {
    match frame.payload {
        omnifrons_app::FramePayload::Text {
            stream: omnifrons_app::OutputStream::Stdout,
            text,
            continued,
        } => assembler
            .push(&text, continued, frame.dropped_before)
            .map_or_else(Vec::new, |assembled| {
                assembled_wire_frames(adapter, sequencer, assembled)
            }),
        omnifrons_app::FramePayload::Text {
            stream: omnifrons_app::OutputStream::Stderr,
            text,
            continued: _,
        } => vec![sequencer.event(frame.dropped_before, AdapterEvent::Diagnostic { text })],
        omnifrons_app::FramePayload::State(state) => {
            let mut frames = assembler.finish().map_or_else(Vec::new, |pending| {
                assembled_wire_frames(adapter, sequencer, pending)
            });
            frames.extend(sequencer.state(frame.dropped_before, state));
            frames
        }
    }
}

/// The `event` wire frames for one completed line: one per event, the
/// line's summed `dropped_before` on the first only. Defensive against an
/// adapter violating `parse_line`'s never-empty contract: an empty event
/// list is replaced by one `Unknown` carrying the line's bytes, so the
/// line (and its drop count) is never silently lost.
fn assembled_wire_frames(
    adapter: &dyn omnifrons_app::HarnessAdapter,
    sequencer: &mut AdapterWireSequencer,
    assembled: omnifrons_app::Assembled,
) -> Vec<HarnessFrame> {
    let omnifrons_app::Assembled {
        line,
        dropped_before,
    } = assembled;
    let events = match line {
        omnifrons_app::AssembledLine::Line(line) => {
            let mut events = adapter.parse_line(&line);
            if events.is_empty() {
                events.push(AdapterEvent::Unknown {
                    raw: line.into_bytes(),
                    truncated: false,
                });
            }
            events
        }
        omnifrons_app::AssembledLine::Truncated { raw } => vec![AdapterEvent::Unknown {
            raw,
            truncated: true,
        }],
    };
    events
        .into_iter()
        .enumerate()
        .map(|(index, event)| {
            let dropped_before = if index == 0 { dropped_before } else { 0 };
            sequencer.event(dropped_before, event)
        })
        .collect()
}

/// Spawn a harness or an approved/adapter executable, and stream its
/// captured output over `on_frame`. `kind` names one of the two synthetic
/// demo behaviors, a real, previously approved executable
/// (`docs/spike-log.md` § Slice 2), or a built-in adapter launch
/// (`docs/spike-log.md` § Slice 3) -- see [`HarnessKindDto`]'s own doc
/// comment for why the wire shape is tagged rather than flat.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::InvalidRequest`] if a demo
/// kind's `rateHz`/`lines` are out of range, the mapped [`SupervisorError`]
/// if the process could not be started, the mapped [`DenialReason`] if the
/// `LaunchGate` denies an `"approved"`/`"adapter"` launch, or -- for
/// `kind: "adapter"` specifically -- [`ShellErrorCode::UnknownAdapter`],
/// [`ShellErrorCode::PromptTooLarge`]/`invalid-request`,
/// [`ShellErrorCode::WorkspaceUnavailable`], or the mapped
/// [`LaunchPlanError`].
///
/// The launch runs under a watchdog ([`run_launch_watchdog`]): it never
/// stays pending. A panicking launch answers
/// [`ShellErrorCode::LaunchPanicked`] and one that outlasts
/// [`LAUNCH_BUDGET`] answers [`ShellErrorCode::LaunchTimedOut`], each
/// naming the last adapter-launch step reached.
///
/// While a model switch step holds the shell's launch slot
/// (`crate::ipc::switch`), the launch is refused with
/// [`ShellErrorCode::RunActive`] before anything else is done.
#[tauri::command]
pub async fn harness_spawn(
    app: AppHandle,
    kind: HarnessKindDto,
    on_frame: Channel<HarnessFrame>,
) -> Result<ProcessIdDto, ShellError> {
    spawn_harness(app, kind, on_frame, LaunchOrigin::User).await
}

/// [`harness_spawn`]'s body, for `origin`: a caller of `harness_spawn`, or
/// the switch step holding the launch slot, which starts its target
/// through exactly this path (`crate::ipc::switch`).
///
/// # Errors
///
/// As [`harness_spawn`].
pub(crate) async fn spawn_harness(
    app: AppHandle,
    kind: HarnessKindDto,
    on_frame: Channel<HarnessFrame>,
    origin: LaunchOrigin,
) -> Result<ProcessIdDto, ShellError> {
    let progress = LaunchProgress::new();
    let stop_app = app.clone();
    run_launch_watchdog(
        LAUNCH_BUDGET,
        progress.clone(),
        launch_harness(app, kind, on_frame, progress, origin),
        |outcome| match outcome {
            // The caller was told the launch timed out, so the panel holds
            // no id for this process; the watchdog stops it right after
            // this callback, so only record that it existed.
            Ok(id) => tracing::error!(
                process_id = ?id,
                "a harness launch finished after its caller was told it timed out"
            ),
            Err(error) => tracing::warn!(
                code = ?error.code,
                "a harness launch failed after its caller was told it timed out"
            ),
        },
        move |id| stop_orphaned_launch(&stop_app, id),
    )
    .await
}

/// How long the supervisor gets to stop a child a launch left behind
/// before it is killed, in the same bounds `harness_stop` accepts.
pub(crate) const ORPHAN_STOP_DEADLINE: Duration = Duration::from_secs(5);

/// How long `stop_orphaned_launch` waits for the supervisor before it gives
/// up and logs. A stop takes longer than its deadline: the supervisor first
/// waits up to 5 s for a self-exit verdict already being settled, then the
/// deadline, then a 500 ms kill grace and a descendant sweep of two 300 ms
/// rounds -- about 11.1 s with [`ORPHAN_STOP_DEADLINE`]. The rest is margin
/// for a supervisor held up by another command, the scenario this serves.
/// Those figures are `omnifrons-supervisor`'s `ReapPacing::settle_wait`,
/// `KILL_GRACE` and `descendants::SWEEP_GRACE`; this crate cannot name
/// them, so a change there must be carried here by hand.
const ORPHAN_STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Stops the child of a launch whose caller was already answered (or whose
/// task died) and logs the result with the process id: a failed stop is the
/// one case that leaves a process running with no panel attached.
fn stop_orphaned_launch(app: &AppHandle, id: ProcessId) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = tokio::time::timeout(
            ORPHAN_STOP_TIMEOUT,
            // Nobody awaits this stop but the log below, so a panicked task
            // needs no error of its own.
            with_supervisor(
                app,
                || (),
                move |supervisor| supervisor.stop(id, ORPHAN_STOP_DEADLINE),
            ),
        )
        .await;
        match outcome {
            Err(_elapsed) => tracing::error!(
                process_id = ?id,
                "the supervisor did not answer a stop for a harness process whose launch had \
                 already been answered; it may still be running with no panel attached"
            ),
            Ok(Ok(Ok(state))) => tracing::warn!(
                process_id = ?id,
                state = ?state,
                "stopped a harness process whose launch had already been answered"
            ),
            Ok(Ok(Err(error))) => tracing::error!(
                process_id = ?id,
                error = ?error,
                "could not stop a harness process whose launch had already been answered; \
                 it may still be running with no panel attached"
            ),
            Ok(Err(())) => tracing::error!(
                process_id = ?id,
                "the supervisor task panicked stopping a harness process whose launch had \
                 already been answered; it may still be running with no panel attached"
            ),
        }
    });
}

/// The body of [`harness_spawn`], dispatching on the requested kind.
async fn launch_harness(
    app: AppHandle,
    kind: HarnessKindDto,
    on_frame: Channel<HarnessFrame>,
    progress: LaunchProgress,
    origin: LaunchOrigin,
) -> Result<ProcessIdDto, ShellError> {
    // Held for the whole launch, so a switch cannot start while it is in
    // flight; refused while a switch holds the slot, unless `origin` is it.
    // `origin` itself is owned for the whole launch too: a switch's origin
    // holds a share of its step's ticket, so the slot outlives a launch
    // its caller was told timed out until this task ends.
    let _launch = take_launch_ticket(&app.state::<AdapterState>().runs, &origin)?;
    match kind {
        HarnessKindDto::DemoLines { rate_hz, lines } => {
            spawn_demo_harness(
                app,
                HarnessKind::DemoLines,
                rate_hz,
                lines,
                on_frame,
                &progress,
            )
            .await
        }
        HarnessKindDto::DemoIgnoresSigterm { rate_hz, lines } => {
            spawn_demo_harness(
                app,
                HarnessKind::DemoIgnoresSigterm,
                rate_hz,
                lines,
                on_frame,
                &progress,
            )
            .await
        }
        HarnessKindDto::Approved { approval_id } => {
            spawn_approved_harness(app, approval_id.into(), on_frame, &progress).await
        }
        HarnessKindDto::Adapter {
            adapter_id,
            approval_id,
            prompt,
        } => {
            spawn_adapter_harness(
                app,
                adapter_id,
                approval_id.into(),
                prompt,
                on_frame,
                &progress,
                &origin,
            )
            .await
        }
    }
}

/// Validates `rate_hz`/`lines` into an `HarnessRequest` for `kind`, spawns
/// and subscribes on a blocking thread, then starts the forwarder thread.
async fn spawn_demo_harness(
    app: AppHandle,
    kind: HarnessKind,
    rate_hz: u16,
    lines: u32,
    on_frame: Channel<HarnessFrame>,
    progress: &LaunchProgress,
) -> Result<ProcessIdDto, ShellError> {
    let request = HarnessRequest::new(kind, rate_hz, lines)?;

    progress.reach("spawn");
    let launch_progress = progress.clone();
    let (id, receiver) = with_supervisor(
        app,
        || progress.failed("panicked"),
        move |supervisor| {
            let id = supervisor.spawn_harness(&request)?;
            launch_progress.spawned(id);
            launch_progress.reach("subscribe");
            let receiver = supervisor.subscribe(id)?;
            Ok::<_, SupervisorError>((id, receiver))
        },
    )
    .await??;

    progress.reach("forwarder");
    forward_output(id, receiver, on_frame);
    Ok(ProcessIdDto::from(id))
}

/// Decide (via the managed `LaunchGate`) whether `approval_id` may launch
/// right now, and if so, spawn *the exact `ProbedExecutable` that decision
/// re-probed* with no arguments and stream its captured output over
/// `on_frame`.
///
/// Unlike an earlier version of this function, there is no separate
/// approval-store lookup for the canonical path once `decide` reports
/// `Allowed`: the decision itself already carries the identity and open
/// handle its own re-probe produced
/// (`omnifrons_app::launch_gate::GateDecision::Allowed`), so this hands
/// that straight to `spawn_approved` rather than re-opening the path a
/// second time by name, which would reopen a TOCTOU window `decide`'s own
/// re-probe had just closed.
///
/// # Errors
///
/// Returns the mapped [`DenialReason`] if the gate denies the launch, or
/// the mapped [`SupervisorError`] if the process could not be started.
async fn spawn_approved_harness(
    app: AppHandle,
    approval_id: ApprovalId,
    on_frame: Channel<HarnessFrame>,
    progress: &LaunchProgress,
) -> Result<ProcessIdDto, ShellError> {
    progress.reach("gate");
    let decision = with_gate(
        app.clone(),
        || progress.failed("panicked"),
        move |gate| gate.decide(approval_id),
    )
    .await?;
    let executable = match decision {
        GateDecision::Allowed { executable, .. } => executable,
        GateDecision::Denied(reason) => return Err(ShellError::from(reason)),
    };

    progress.reach("launch-plan");
    let display_path = executable.identity.canonical_path.clone();
    let plan = default_approved_plan()?;
    progress.reach("spawn");
    let launch_progress = progress.clone();
    let (id, receiver) = with_supervisor(
        app,
        || progress.failed("panicked"),
        move |supervisor| {
            let id = supervisor.spawn_approved(executable.handle, display_path, &plan)?;
            launch_progress.spawned(id);
            launch_progress.reach("subscribe");
            let receiver = supervisor.subscribe(id)?;
            Ok::<_, SupervisorError>((id, receiver))
        },
    )
    .await??;

    progress.reach("forwarder");
    forward_output(id, receiver, on_frame);
    Ok(ProcessIdDto::from(id))
}

/// The plan `kind: "approved"` launches with: empty argv (no arguments,
/// unchanged from the spike slice-2 spike), the same `env_clear()` plus
/// base-allowlist environment an adapter launch with no declared extras
/// gets (`EnvPlan::new(&[])` -- never `EnvPlan::Inherit`: an approved
/// executable is a caller-supplied program exactly like an adapter's, and
/// this shell's own environment can carry credentials no launch should
/// inherit by default; R1-001, fixed in review), no working-directory
/// override (this shell's own current directory, behaviorally identical
/// to never setting one), and `StdinPlan::Null` -- which was always this
/// method's own documented contract, even before `LaunchPlan` existed, and
/// this now actually enforces on every platform (`docs/spike-log.md` §
/// Slice 3). Both kinds then pass through `finish_spawn`'s single
/// secret-shaped re-check.
///
/// # Errors
///
/// Returns [`ShellError`] if this shell's own current directory could not
/// be resolved into a [`WorkspaceRoot`] -- expected never to happen in
/// practice -- or the mapped [`LaunchPlanError`] if the base allowlist
/// could not be built (structurally impossible: it declares no extra key).
fn default_approved_plan() -> Result<LaunchPlan, ShellError> {
    let cwd = std::env::current_dir().map_err(|_| {
        ShellError::new(
            ShellErrorCode::WorkspaceUnavailable,
            "this shell's own current directory could not be resolved",
        )
    })?;
    let workspace = WorkspaceRoot::new(cwd).map_err(|_| {
        ShellError::new(
            ShellErrorCode::WorkspaceUnavailable,
            "this shell's own current directory could not be resolved",
        )
    })?;
    let env = EnvPlan::new(&[])?;
    Ok(LaunchPlan {
        argv: vec![],
        env,
        cwd: workspace,
        stdin: StdinPlan::Null,
        prompt: None,
        scope_mode: ScopeMode::Advisory,
        transport: TransportClass::StructuredStreamingCli,
        // A plain approved launch declares no run subdirectory: only an
        // adapter launch prepares one (spike slice 5, HAP-001-R9 binds
        // every *adapter* launch plan).
        output_dir: None,
    })
}

/// Take `tracker`'s launch ticket for one launch of `origin`, refused
/// `run-active` while a switch step holds the launch slot, unless `origin`
/// is that step.
fn take_launch_ticket(
    tracker: &RunTracker,
    origin: &LaunchOrigin,
) -> Result<LaunchTicket, ShellError> {
    tracker
        .begin_launch(origin)
        .map_err(|refusal| slot_refused(SlotClaim::Launch, refusal))
}

/// The checks of an adapter launch that precede any process: the managed
/// `LaunchGate`'s decision on `approval_id` (a read-only re-probe), then the
/// adapter's own `build_launch` for `workspace` and `prompt`. Both
/// [`spawn_adapter_harness`] and [`preflight_adapter_launch`] run exactly
/// these, so the answer a switch's preflight gives is the one the launch
/// would. `progress` records the launch's stages.
///
/// A switch's restart runs them twice: in its preflight, before the started
/// mark, and again here, in the launch's own path, after it. Nothing holds
/// the gate's answer or the launch build between the two. If the executable
/// is replaced or revoked, or the launch no longer builds, in that narrow
/// window, the second run refuses after the mark, and the restart records
/// that as a failed spawn: `uncertain`, never `claimed`, which is what a
/// refusal on the single run of the baseline gave (#333). The window is
/// accepted, not closed: the mark must precede the spawn, and the second
/// run is the one the spawn depends on.
///
/// # Errors
///
/// The mapped [`DenialReason`] if the gate denies the launch; the mapped
/// [`LaunchPlanError`] if the adapter's `build_launch` fails.
async fn check_adapter_launch(
    app: &AppHandle,
    adapter_id: &AdapterId,
    approval_id: ApprovalId,
    prompt: AgentPrompt,
    workspace: &WorkspaceRoot,
    progress: &LaunchProgress,
) -> Result<(ProbedExecutable, LaunchPlan), ShellError> {
    let state = app.state::<AdapterState>();
    check_adapter_launch_with(
        &state.catalog,
        |approval_id| decide_through_gate(app.clone(), progress.clone(), approval_id),
        adapter_id,
        approval_id,
        prompt,
        workspace,
        progress,
    )
    .await
}

/// The managed `LaunchGate`'s decision on `approval_id`, on a blocking
/// thread ([`with_gate`]); a panicking task answers the launch's own
/// `launch-panicked`.
async fn decide_through_gate(
    app: AppHandle,
    progress: LaunchProgress,
    approval_id: ApprovalId,
) -> Result<GateDecision, ShellError> {
    with_gate(
        app,
        move || progress.failed("panicked"),
        move |gate| gate.decide(approval_id),
    )
    .await
}

/// [`check_adapter_launch`] over the pieces it uses instead of the app
/// handle: the adapter `catalog` and `decide`, the gate's decision on an
/// approval id. The shell's tests run the production steps through it with
/// a real gate and catalog, as no `AppHandle` can be built there.
pub(crate) async fn check_adapter_launch_with<Decide, DecideFut>(
    catalog: &AdapterCatalog,
    decide: Decide,
    adapter_id: &AdapterId,
    approval_id: ApprovalId,
    prompt: AgentPrompt,
    workspace: &WorkspaceRoot,
    progress: &LaunchProgress,
) -> Result<(ProbedExecutable, LaunchPlan), ShellError>
where
    Decide: FnOnce(ApprovalId) -> DecideFut,
    DecideFut: std::future::Future<Output = Result<GateDecision, ShellError>>,
{
    progress.reach("gate");
    let executable = match decide(approval_id).await? {
        GateDecision::Allowed { executable, .. } => executable,
        GateDecision::Denied(reason) => return Err(ShellError::from(reason)),
    };

    progress.reach("launch-plan");
    let adapter = catalog
        .get(adapter_id)
        .expect("adapter_id was already validated via AdapterId::parse against the catalog");
    let request = LaunchRequest {
        prompt,
        workspace: workspace.clone(),
    };
    let plan = adapter.build_launch(&request)?;
    Ok((executable, plan))
}

/// Every check that can refuse an adapter launch before a process starts,
/// run without launching: the approval gate, the launch's build and the
/// outbox's policy. A switch's restart runs it before it marks the switch
/// started, so a refusal here leaves the checkpoint restartable instead of
/// concluding it `uncertain` for a target that never ran. Nothing is
/// created: the run subdirectory is prepared only by the launch itself.
///
/// # Errors
///
/// [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is active;
/// [`check_adapter_launch`]'s errors; [`ShellErrorCode::OutboxUnavailable`]
/// if the project's classification policy cannot be loaded.
pub(crate) async fn preflight_adapter_launch(
    app: AppHandle,
    adapter_id: AdapterId,
    approval_id: ApprovalId,
    prompt: AgentPrompt,
) -> Result<(), ShellError> {
    bounded_preflight(LAUNCH_BUDGET, move |progress| async move {
        let adapter_state = app.state::<AdapterState>();
        let policy_store = app.state::<OutboxState>().policy_store;
        run_launch_preflight(
            &adapter_state,
            policy_store,
            |approval_id| decide_through_gate(app.clone(), progress.clone(), approval_id),
            &adapter_id,
            approval_id,
            prompt,
            &progress,
        )
        .await
    })
    .await
}

/// The body of [`preflight_adapter_launch`] over the pieces it uses
/// instead of the app handle: the managed `adapter_state`, the outbox's
/// `policy_store` and `decide`, the gate's decision on an approval id. It
/// holds no state and creates nothing: the run subdirectory is prepared
/// only by the launch.
///
/// # Errors
///
/// As [`preflight_adapter_launch`], within no budget of its own.
pub(crate) async fn run_launch_preflight<Decide, DecideFut>(
    adapter_state: &AdapterState,
    policy_store: JsonOutboxPolicyStore,
    decide: Decide,
    adapter_id: &AdapterId,
    approval_id: ApprovalId,
    prompt: AgentPrompt,
    progress: &LaunchProgress,
) -> Result<(), ShellError>
where
    Decide: FnOnce(ApprovalId) -> DecideFut,
    DecideFut: std::future::Future<Output = Result<GateDecision, ShellError>>,
{
    let workspace = active_workspace_in(adapter_state)?;
    check_adapter_launch_with(
        &adapter_state.catalog,
        decide,
        adapter_id,
        approval_id,
        prompt,
        &workspace,
        progress,
    )
    .await?;
    run_blocking(
        || progress.failed("panicked"),
        move || load_outbox_policy(&policy_store, &workspace),
    )
    .await?
    .map(|_policy| ())
}

/// Runs `check`, a preflight of a launch, under the launch's own watchdog
/// ([`run_launch_watchdog`]) so it never stays pending: the gate's
/// re-probe reads an executable, which an unresponsive mount can stall
/// forever, and before a switch checked it first it ran inside
/// [`spawn_harness`]'s budget. `check` is handed the progress it records
/// its steps in. A check that outlasts `budget` answers
/// [`ShellErrorCode::LaunchTimedOut`] naming the last step reached, and one
/// that panics [`ShellErrorCode::LaunchPanicked`]; its own result passes
/// through otherwise. The preflight forks nothing, so a late outcome is
/// dropped and no child is stopped.
///
/// # Errors
///
/// `check`'s own errors, or the watchdog's, as above.
pub(crate) async fn bounded_preflight<Check, Fut>(
    budget: Duration,
    check: Check,
) -> Result<(), ShellError>
where
    Check: FnOnce(LaunchProgress) -> Fut,
    Fut: std::future::Future<Output = Result<(), ShellError>> + Send + 'static,
{
    let progress = LaunchProgress::new();
    run_launch_watchdog(
        budget,
        progress.clone(),
        check(progress),
        |_late| {},
        |_id| {},
    )
    .await
}

/// Validate `adapter_id`/`prompt` and an active workspace, decide (via the
/// managed `LaunchGate`) whether `approval_id` may launch right now, build
/// that adapter's own [`LaunchPlan`] for the current workspace and prompt,
/// and spawn it -- streaming captured output over `on_frame` through
/// [`forward_adapter_output`] rather than raw (`docs/spike-log.md` §
/// Slice 3).
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::UnknownAdapter`] if
/// `adapter_id` is not one of the closed, built-in adapters; the mapped
/// [`PromptError`] if `prompt` is invalid;
/// [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is active; the
/// mapped [`DenialReason`] if the `LaunchGate` denies the launch; the
/// mapped [`LaunchPlanError`] if the adapter's own `build_launch` fails;
/// or the mapped [`SupervisorError`] if the process could not be started.
async fn spawn_adapter_harness(
    app: AppHandle,
    adapter_id: String,
    approval_id: ApprovalId,
    prompt: String,
    on_frame: Channel<HarnessFrame>,
    progress: &LaunchProgress,
    origin: &LaunchOrigin,
) -> Result<ProcessIdDto, ShellError> {
    let adapter_id = AdapterId::parse(&adapter_id).ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::UnknownAdapter,
            "the requested adapter is not recognized",
        )
    })?;
    let prompt = AgentPrompt::new(prompt)?;
    // Kept for the run's record, should a switch leave it
    // (`crate::ipc::switch`).
    let launched_prompt = prompt.clone();

    progress.reach("workspace");
    let workspace = active_workspace(&app)?;
    let run_workspace = workspace.clone();

    // The second run of these checks for a switch's restart (its preflight
    // ran them before the started mark): a refusal here comes after the
    // mark and is recorded as a failed spawn, `uncertain` (#333).
    let (executable, plan) =
        check_adapter_launch(&app, &adapter_id, approval_id, prompt, &workspace, progress).await?;

    // The run subdirectory is prepared before spawn and declared on the
    // plan (HAP-001-R9, R10; spike slice 5): the id is minted here, the
    // filesystem work runs on the blocking thread with the spawn itself,
    // and a failure at any step refuses the launch with
    // `outbox-unavailable` before anything is spawned (D14).
    let (store, preparer, run_id) = {
        let outbox_state = app.state::<OutboxState>();
        (
            outbox_state.policy_store,
            outbox_state.preparer,
            crate::outbox_state::mint_next_run_id(),
        )
    };
    let minted_run_id = run_id.clone();
    let display_path = executable.identity.canonical_path.clone();
    progress.reach("run-preparation");
    let launch_progress = progress.clone();
    let (launched, receiver) = with_supervisor(
        app.clone(),
        || progress.failed("panicked"),
        move |supervisor| {
            let launched = launch_with_run_subdirectory(
                &store,
                &preparer,
                &workspace,
                &run_id,
                plan,
                |plan| {
                    launch_progress.reach("spawn");
                    let id = supervisor.spawn_approved(executable.handle, display_path, plan)?;
                    launch_progress.spawned(id);
                    Ok::<_, SupervisorError>(id)
                },
            )?;
            launch_progress.reach("subscribe");
            let receiver = supervisor.subscribe(launched.id)?;
            Ok::<_, ShellError>((launched, receiver))
        },
    )
    .await??;

    let id = launched.id;
    // The record keeps the launch's provenance -- the adapter and the
    // executable approval that governed it -- for the Catalog record of an
    // attributed entry (HAP-001-R11, R36; spike slice 5b).
    crate::lock_recovery::lock(&app.state::<OutboxState>().runs, "runs").insert(
        id,
        RunRecord::with_provenance(
            launched.subdirectory,
            launched.policy,
            Some(adapter_id.clone()),
            Some(approval_id),
        ),
    );

    // Recorded before the forwarder starts, so its end always finds the
    // record (`crate::adapter_state::RunTracker`).
    app.state::<AdapterState>()
        .runs
        .record_live(TrackedRun::launched(
            origin,
            id,
            minted_run_id.clone(),
            adapter_id.clone(),
            &launched_prompt,
            run_workspace,
        ));

    // Kept from here, before the forwarder can send its first frame, so a
    // window restarted at once still finds the run; a launch refused above
    // leaves the previous run kept.
    let kept = keep_run(
        &app.state::<KeptRuns>(),
        progress,
        KeptRunInfo {
            process: ProcessIdDto::from(id),
            run_id: minted_run_id.clone(),
            adapter: adapter_id.clone(),
            prompt: launched_prompt,
        },
        channel_sink(on_frame),
    );

    progress.reach("forwarder");
    forward_adapter_output(id, adapter_id, minted_run_id, receiver, kept, app);
    Ok(ProcessIdDto::from(id))
}

/// What a successful [`launch_with_run_subdirectory`] hands back: the
/// process id, the prepared run subdirectory with its held handle, and the
/// policy in force at launch.
#[derive(Debug)]
struct LaunchedRun {
    id: ProcessId,
    subdirectory: PreparedRunSubdirectory,
    policy: OutboxPolicy,
}

/// The launch sequence after the gate decision, as one plain function the
/// tests drive with a fake `spawn`: prepare the run subdirectory
/// ([`prepare_run`]), declare it on `plan` (HAP-001-R9), then `spawn`. If
/// the declaration or the spawn fails, the subdirectory just created is
/// removed again -- only if still empty
/// ([`remove_empty_run_subdirectory`]) -- and the error is returned with
/// nothing spawned; a failed preparation itself created nothing.
fn launch_with_run_subdirectory<E>(
    store: &dyn OutboxPolicyStore,
    preparer: &dyn RunOutboxPreparer,
    workspace: &WorkspaceRoot,
    run_id: &RunId,
    mut plan: LaunchPlan,
    spawn: impl FnOnce(&LaunchPlan) -> Result<ProcessId, E>,
) -> Result<LaunchedRun, ShellError>
where
    ShellError: From<E>,
{
    let (subdirectory, policy) = prepare_run(store, preparer, workspace, run_id)?;
    let launched = plan
        .declare_output_dir(subdirectory.path.clone())
        .map_err(<ShellError as From<LaunchPlanError>>::from)
        .and_then(|()| spawn(&plan).map_err(Into::into));
    match launched {
        Ok(id) => Ok(LaunchedRun {
            id,
            subdirectory,
            policy,
        }),
        Err(error) => {
            remove_empty_run_subdirectory(&subdirectory.path);
            Err(error)
        }
    }
}

/// Remove the run subdirectory a failed launch leaves behind, only while
/// it is still empty: `remove_dir` refuses a non-empty directory, so
/// nothing a same-user process dropped in after creation is ever deleted
/// (TM-001 A6). A refusal is logged by kind only, at debug level.
fn remove_empty_run_subdirectory(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_dir(path) {
        tracing::debug!(
            kind = ?error.kind(),
            "the run subdirectory of a failed launch was left in place"
        );
    }
}

/// Load the project's classification policy: one that cannot be loaded
/// blocks a launch as `outbox-unavailable` (HAP-001-R10).
fn load_outbox_policy(
    store: &dyn OutboxPolicyStore,
    workspace: &WorkspaceRoot,
) -> Result<OutboxPolicy, ShellError> {
    store.load(workspace).map_err(|_| {
        ShellError::new(
            ShellErrorCode::OutboxUnavailable,
            "the classification policy could not be loaded, so no run subdirectory can be declared",
        )
    })
}

/// Load the project's policy and prepare `run_id`'s subdirectory under
/// its outbox (HAP-001-R8, R10). A policy that cannot be loaded blocks the
/// launch as `outbox-unavailable` (HAP-001-R10: an invalid outbox renders
/// `outbox-unavailable` at launch), and so does every preparation failure.
fn prepare_run(
    store: &dyn OutboxPolicyStore,
    preparer: &dyn RunOutboxPreparer,
    workspace: &WorkspaceRoot,
    run_id: &RunId,
) -> Result<(PreparedRunSubdirectory, OutboxPolicy), ShellError> {
    let policy = load_outbox_policy(store, workspace)?;
    let subdirectory = preparer.prepare(workspace, policy.outbox(), run_id)?;
    Ok((subdirectory, policy))
}

/// The outbox's status for `project` (`outbox_status`, spike slice 5):
/// the policy's declaration validated against the project root, with the
/// canonical path shown only for a valid, existing outbox.
fn outbox_status_for(project: &WorkspaceRoot, store: JsonOutboxPolicyStore) -> OutboxStatusDto {
    let policy_path = POLICY_FILE_PATH.to_string();
    let policy = match store.load(project) {
        Ok(policy) => policy,
        Err(error) => {
            return OutboxStatusDto {
                declared: None,
                outbox: None,
                exists: false,
                state: OutboxStateTag::OutboxInvalid,
                reason: Some(match error {
                    PolicyError::Unreadable => OutboxReasonTag::PolicyUnreadable,
                    PolicyError::Corrupt => OutboxReasonTag::PolicyCorrupt,
                    PolicyError::Invalid(_)
                    | PolicyError::InvalidOutboxPath(_)
                    | PolicyError::TooLarge => OutboxReasonTag::PolicyInvalid,
                }),
                policy_path,
                asset_root_id: None,
            };
        }
    };
    let declared = Some(policy.outbox().to_string());
    // The destination shown before the decision (HAP-001-R22): the asset
    // root identity token, never a path.
    let asset_root_id = policy.asset_root_id().map(|id| id.as_str().to_string());
    match validate_outbox_declaration(project, policy.outbox()) {
        Ok(OutboxLocation::Present(canonical)) => OutboxStatusDto {
            declared,
            outbox: Some(canonical.to_string_lossy().into_owned()),
            exists: true,
            state: OutboxStateTag::Valid,
            reason: None,
            policy_path,
            asset_root_id,
        },
        Ok(OutboxLocation::Missing(_)) => OutboxStatusDto {
            declared,
            outbox: None,
            exists: false,
            state: OutboxStateTag::Valid,
            reason: None,
            policy_path,
            asset_root_id,
        },
        Err(error) => OutboxStatusDto {
            declared,
            outbox: None,
            exists: true,
            state: match error.failure() {
                OutboxFailure::OutboxInvalid => OutboxStateTag::OutboxInvalid,
                OutboxFailure::OutboxUnavailable => OutboxStateTag::OutboxUnavailable,
            },
            reason: Some(match error {
                OutboxDeclarationError::OutsideProject => OutboxReasonTag::OutsideProject,
                OutboxDeclarationError::IsLink => OutboxReasonTag::Link,
                OutboxDeclarationError::NotADirectory => OutboxReasonTag::NotADirectory,
                OutboxDeclarationError::Unreadable => OutboxReasonTag::Unreadable,
            }),
            policy_path,
            asset_root_id,
        },
    }
}

/// The whole-outbox inventory (`candidates_list` without a run id; the
/// session-start proposal of HAP-001-R12): every entry at the outbox root
/// and one level down, under a run subdirectory (D20), listed as an
/// unattributed candidate named relative to the outbox -- a proposal
/// only. A directory at the root whose name is not a run id, and any
/// deeper directory, is a non-regular entry (`outbox-escape`,
/// HAP-001-R15). No handle is held for these entries: publication (slice
/// 5b) re-opens each under HAP-001-R15 when its turn comes. An outbox
/// that does not exist yet is an empty inventory.
///
/// # Errors
///
/// `outbox-invalid` if the policy cannot be loaded or the declaration
/// resolves outside the project or is a link; `outbox-unavailable` if the
/// outbox cannot be opened or listed.
pub(crate) fn inventory_whole_outbox(
    project: &WorkspaceRoot,
    store: JsonOutboxPolicyStore,
    preparer: FsRunOutboxPreparer,
    inventory: FsOutboxInventory,
) -> Result<Vec<CandidateDto>, ShellError> {
    let policy = store.load(project)?;
    let outbox = match preparer.open_outbox(project, policy.outbox(), false) {
        Ok(outbox) => outbox,
        Err(PrepareError::OutboxMissing) => return Ok(Vec::new()),
        Err(PrepareError::Declaration(error)) => return Err(ShellError::from(error)),
        Err(error) => return Err(ShellError::from(error)),
    };
    let unavailable = || {
        ShellError::new(
            ShellErrorCode::OutboxUnavailable,
            "the outbox could not be listed",
        )
    };
    let entries = inventory
        .inventory(&outbox.handle, &outbox.path)
        .map_err(|_| unavailable())?;

    let mut root_entries: Vec<InventoriedEntry> = Vec::new();
    let mut subdirectories = Vec::new();
    for entry in entries {
        let run_id = RunId::new(entry.name.to_string_lossy()).ok();
        if let (CandidateProbe::Escape(EscapeReason::NotRegular), Some(run_id)) =
            (&entry.probe, run_id)
        {
            match inventory.open_subdirectory(&outbox.handle, &outbox.path, &entry.name) {
                Ok(handle) => subdirectories.push((run_id, handle)),
                Err(_) => root_entries.push(entry),
            }
        } else {
            root_entries.push(entry);
        }
    }

    let mut listed: Vec<CandidateDto> = Vec::new();
    let root = assemble_unattributed_candidates(None, root_entries, &policy);
    listed.extend(
        root.candidates
            .iter()
            .map(|candidate| CandidateDto::from_candidate(&candidate.entry, candidate.state)),
    );
    for (run_id, handle) in subdirectories {
        let path = outbox.path.join(run_id.as_str());
        let entries = inventory
            .inventory(&handle, &path)
            .map_err(|_| unavailable())?;
        let assembled = assemble_unattributed_candidates(Some(&run_id), entries, &policy);
        listed.extend(
            assembled
                .candidates
                .iter()
                .map(|candidate| CandidateDto::from_candidate(&candidate.entry, candidate.state)),
        );
    }
    Ok(listed)
}

/// The candidates `candidates_list` returns for one run named by `token`:
/// the inventory taken at that run's end. `invalid-request` for a token
/// that is not a run id, a run the table does not remember, or a run that
/// has not ended yet (no inventory taken).
fn candidates_for_run(table: &RunTable, token: &str) -> Result<Vec<CandidateDto>, ShellError> {
    let run_id = RunId::new(token)
        .map_err(|_| ShellError::new(ShellErrorCode::InvalidRequest, "the run id is not valid"))?;
    let record = table.find_by_run_id(&run_id).ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::InvalidRequest,
            "no run with that id is remembered",
        )
    })?;
    let candidates = record.candidates().ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::InvalidRequest,
            "the run has not ended yet, so its subdirectory has not been inventoried",
        )
    })?;
    Ok(candidates
        .iter()
        .map(|candidate| CandidateDto::from_candidate(&candidate.entry, candidate.state))
        .collect())
}

/// The active workspace, or `workspace-unavailable`.
pub(crate) fn active_workspace(app: &AppHandle) -> Result<WorkspaceRoot, ShellError> {
    active_workspace_in(&app.state::<AdapterState>())
}

/// [`active_workspace`], over the managed state itself.
fn active_workspace_in(adapter_state: &AdapterState) -> Result<WorkspaceRoot, ShellError> {
    crate::lock_recovery::lock(&adapter_state.active_workspace, "active_workspace")
        .clone()
        .ok_or_else(|| {
            ShellError::new(
                ShellErrorCode::WorkspaceUnavailable,
                "no workspace has been picked yet",
            )
        })
}

/// The active workspace's outbox status (spike slice 5): the declared
/// path, whether it is valid, whether it exists, and -- for a valid,
/// existing outbox only -- its canonical path as identity evidence.
///
/// # Errors
///
/// Returns [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is
/// active.
#[tauri::command]
pub async fn outbox_status(app: AppHandle) -> Result<OutboxStatusDto, ShellError> {
    let workspace = active_workspace(&app)?;
    let store = app.state::<OutboxState>().policy_store;
    run_blocking(
        task_panicked(
            ShellErrorCode::OutboxUnavailable,
            "the outbox status could not be computed",
        ),
        move || outbox_status_for(&workspace, store),
    )
    .await
}

/// The candidate entries of one run (`run_id` given: the inventory taken
/// at that run's end, attributed by the run's own proposals) or of the
/// whole outbox (`run_id` absent: every entry, unattributed, as a
/// proposal only). Never a device path.
///
/// # Errors
///
/// Returns [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is
/// active; [`ShellErrorCode::InvalidRequest`] if `run_id` names no
/// remembered run, or a run whose inventory has not been taken yet;
/// [`ShellErrorCode::OutboxInvalid`]/[`ShellErrorCode::OutboxUnavailable`]
/// if the whole-outbox inventory cannot run.
#[tauri::command]
pub async fn candidates_list(
    app: AppHandle,
    run_id: Option<String>,
) -> Result<Vec<CandidateDto>, ShellError> {
    if let Some(token) = run_id {
        {
            let outbox_state = app.state::<OutboxState>();
            let table = crate::lock_recovery::lock(&outbox_state.runs, "runs");
            candidates_for_run(&table, &token)
        }
    } else {
        {
            let workspace = active_workspace(&app)?;
            let (store, preparer, inventory) = {
                let outbox_state = app.state::<OutboxState>();
                (
                    outbox_state.policy_store,
                    outbox_state.preparer,
                    outbox_state.inventory,
                )
            };
            run_blocking(
                task_panicked(
                    ShellErrorCode::OutboxUnavailable,
                    "the outbox could not be listed",
                ),
                move || inventory_whole_outbox(&workspace, store, preparer, inventory),
            )
            .await?
        }
    }
}

/// Run `f` against a locked handle to the managed `LaunchGate`, on a
/// blocking thread, so `decide` (which re-probes the filesystem) and
/// `approve_candidate`/`revoke` (which touch the approval store) never
/// stall the async executor.
///
/// # Errors
///
/// `panicked()`, the calling command's own error, when the blocking task
/// panicked ([`run_blocking`]). A gate whose lock a prior panic poisoned is
/// taken all the same ([`ExecutableState::gate`]), so one panicking call
/// never fails every later one.
pub(crate) async fn with_gate<T, E, F, Panicked>(
    app: AppHandle,
    panicked: Panicked,
    f: F,
) -> Result<T, E>
where
    F: FnOnce(&mut ShellLaunchGate) -> T + Send + 'static,
    T: Send + 'static,
    Panicked: FnOnce() -> E,
{
    run_blocking(panicked, move || {
        let state = app.state::<ExecutableState>();
        let mut gate = state.gate();
        f(&mut gate)
    })
    .await
}

/// The answer of an approval-store command whose blocking task panicked:
/// the store's own catalogue error, as whether it was written is unknown.
fn approval_store_panicked() -> ShellError {
    ShellError::new(
        ShellErrorCode::ApprovalStoreUnavailable,
        "the approval store is unavailable",
    )
}

/// Look up `candidate_id` in `candidates`, or the catalogue `no-candidate`
/// error if it is not known (never probed, or evicted from the bounded
/// table).
fn find_candidate(
    candidates: &CandidateTable,
    candidate_id: CandidateIdDto,
) -> Result<omnifrons_domain::executable::ExecutableIdentity, ShellError> {
    candidates
        .get(CandidateId::from_raw(candidate_id.0))
        .cloned()
        .ok_or_else(|| {
            ShellError::new(
                ShellErrorCode::NoCandidate,
                "no probed candidate with that id is known",
            )
        })
}

/// Open the native file picker and probe whatever the user selected.
///
/// The picker itself and the probe both run on a blocking thread
/// (`tauri::async_runtime::spawn_blocking`): `blocking_pick_file` would
/// deadlock if called directly from the async executor's own thread (it
/// dispatches the dialog back to the platform main thread and blocks
/// waiting for a response), and probing streams a file's content through a
/// synchronous hasher.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::NoCandidate`] if no file
/// was selected or its path could not be resolved;
/// [`ShellErrorCode::ProbeFailed`] if the picker's or the probe's blocking
/// task panicked (a real error, unlike a canceled dialog); or the mapped
/// [`ProbeOutcome`] failure otherwise.
#[tauri::command]
pub async fn executable_pick_and_probe(app: AppHandle) -> Result<ProbeResultDto, ShellError> {
    let dialog_app = app.clone();
    let picked = run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the file picker could not be shown",
        ),
        move || dialog_app.dialog().file().blocking_pick_file(),
    )
    .await?;

    let Some(picked) = picked else {
        return Err(ShellError::new(
            ShellErrorCode::NoCandidate,
            "no file was selected",
        ));
    };
    let candidate_path = picked.into_path().map_err(|_| {
        ShellError::new(
            ShellErrorCode::NoCandidate,
            "the selected file's path could not be resolved",
        )
    })?;

    let outcome = run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the executable could not be probed",
        ),
        move || omnifrons_adapters::FsExecutableProber::new().probe(&candidate_path),
    )
    .await?;

    match outcome {
        omnifrons_app::ProbeOutcome::Identity(executable) => {
            // Only the identity is kept in the candidate table -- the
            // handle this probe opened is dropped here. Approval re-probes
            // at launch time anyway (`LaunchGate::decide`), so a stale
            // handle held from pick-and-probe time would buy nothing.
            let identity = executable.identity;
            let state = app.state::<ExecutableState>();
            let candidate_id = state.candidates().insert(identity.clone());
            Ok(ProbeResultDto {
                candidate_id: CandidateIdDto(candidate_id.raw()),
                evidence: EvidenceDto::from_identity(&identity),
            })
        }
        other => {
            let failure = other
                .as_domain_failure()
                .expect("a non-Identity ProbeOutcome always maps to a domain failure");
            Err(ShellError::from_probe_failure(&failure))
        }
    }
}

/// Approve a previously probed candidate.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::NoCandidate`] if
/// `candidate_id` is not known, the mapped [`ApprovalStoreError`] if the
/// approval could not be recorded, or
/// [`ShellErrorCode::ApprovalStoreUnavailable`] if its blocking task
/// panicked.
#[tauri::command]
pub async fn executable_approve(
    app: AppHandle,
    candidate_id: CandidateIdDto,
) -> Result<ApprovalDto, ShellError> {
    let identity = {
        let state = app.state::<ExecutableState>();
        find_candidate(&state.candidates(), candidate_id)?
    };

    let approval = with_gate(app, approval_store_panicked, move |gate| {
        gate.approve_candidate(identity)
            .map(|record| approval_dto(&record))
    })
    .await?
    .map_err(ShellError::from)?;

    Ok(approval)
}

/// The DTO for `record`: an active approval carries its executable's
/// presence, judged now from the metadata at its canonical path (#184),
/// so the approval lists can mark a file that is gone or changed before the
/// operator picks it; a revoked one carries none. Blocking I/O -- called
/// from the commands' own blocking tasks.
fn approval_dto(record: &omnifrons_domain::executable::ApprovalRecord) -> ApprovalDto {
    use omnifrons_domain::executable::ApprovalStatus;
    let presence = match record.status {
        ApprovalStatus::Active => Some(omnifrons_adapters::fs_prober::executable_presence(
            &record.identity,
        )),
        ApprovalStatus::Revoked { .. } => None,
    };
    ApprovalDto::from_record(record, presence)
}

/// Revoke a previously recorded approval.
///
/// A no-op, not an error, if `approval_id` is not on record at all (see
/// `omnifrons_app::ApprovalStore::revoke`'s own contract).
///
/// # Errors
///
/// Returns the mapped [`ApprovalStoreError`] if the revocation could not
/// be written, or [`ShellErrorCode::ApprovalStoreUnavailable`] if its
/// blocking task panicked.
#[tauri::command]
pub async fn executable_revoke(
    app: AppHandle,
    approval_id: crate::ipc::dto::ApprovalIdDto,
) -> Result<(), ShellError> {
    with_gate(app, approval_store_panicked, move |gate| {
        gate.revoke(approval_id.into())
    })
    .await?
    .map_err(ShellError::from)
}

/// List every approval on record.
///
/// # Errors
///
/// Returns the mapped [`ApprovalStoreError`] if the store could not be
/// read, or [`ShellErrorCode::ApprovalStoreUnavailable`] if its blocking
/// task panicked.
#[tauri::command]
pub async fn approvals_list(app: AppHandle) -> Result<Vec<ApprovalDto>, ShellError> {
    run_blocking(approval_store_panicked, move || {
        let state = app.state::<ExecutableState>();
        let store = state.open_store()?;
        let records = ApprovalStore::list(&store)?;
        Ok::<_, ApprovalStoreError>(records.iter().map(approval_dto).collect())
    })
    .await?
    .map_err(ShellError::from)
}

/// Open the native folder picker and, if a folder was selected, resolve it
/// into a [`WorkspaceRoot`] and make it this shell's single active
/// workspace, replacing any previously active one.
///
/// Run on a blocking thread (`tauri::async_runtime::spawn_blocking`):
/// `blocking_pick_folder` would deadlock if called directly from the async
/// executor's own thread, exactly like `executable_pick_and_probe`'s own
/// `blocking_pick_file` above.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::NoWorkspace`] if no
/// folder was selected (canceled) or if the selected path could not be
/// resolved into a valid, existing directory;
/// [`ShellErrorCode::WorkspaceUnavailable`] if the picker's blocking task
/// panicked (a real error, unlike a canceled dialog); [`pick_workspace`]'s
/// [`ShellErrorCode::RunActive`] while a model switch step is in progress.
#[tauri::command]
pub async fn workspace_pick(app: AppHandle) -> Result<WorkspaceDto, ShellError> {
    let dialog_app = app.clone();
    let picked = run_blocking(
        task_panicked(
            ShellErrorCode::WorkspaceUnavailable,
            "the folder picker could not be shown",
        ),
        move || dialog_app.dialog().file().blocking_pick_folder(),
    )
    .await?;

    let no_workspace = || ShellError::new(ShellErrorCode::NoWorkspace, "no folder was selected");

    let picked = picked.ok_or_else(no_workspace)?;
    let candidate_path = picked.into_path().map_err(|_| no_workspace())?;
    let workspace = WorkspaceRoot::new(candidate_path).map_err(|_| no_workspace())?;

    pick_workspace(
        &app.state::<AdapterState>(),
        &app.state::<OutboxState>(),
        &app.state::<PublicationState>(),
        &app.state::<std::sync::Arc<crate::wrong_root_state::WrongRootState>>(),
        workspace,
    )
}

/// [`activate_workspace`], unless a model switch step holds the launch
/// slot: a switch's checkpoint and target belong to the workspace it read,
/// so the workspace may not change under it (`crate::ipc::switch`). The
/// pick holds its own ticket while it runs, so no switch step can start
/// half-way either. With no switch in progress it answers exactly what
/// [`activate_workspace`] answers.
///
/// # Errors
///
/// [`ShellErrorCode::RunActive`] while a switch step holds the slot;
/// nothing is changed.
pub(crate) fn pick_workspace(
    adapter_state: &AdapterState,
    outbox_state: &OutboxState,
    publication_state: &PublicationState,
    wrong_root_state: &crate::wrong_root_state::WrongRootState,
    workspace: WorkspaceRoot,
) -> Result<WorkspaceDto, ShellError> {
    let _change = adapter_state
        .runs
        .begin_workspace_change()
        .map_err(|refusal| slot_refused(SlotClaim::WorkspaceChange, refusal))?;
    Ok(activate_workspace(
        adapter_state,
        outbox_state,
        publication_state,
        wrong_root_state,
        workspace,
    ))
}

/// The product work area's state against `workspace` (HAP-001-R7): checked
/// without creating anything, on every registration and on every
/// `workspace_current` read.
pub(crate) fn work_area_state(
    publication: &PublicationState,
    workspace: &WorkspaceRoot,
) -> WorkAreaStateTag {
    match WorkAreaRoot::check_configured(&publication.work_area, &[workspace]) {
        Ok(()) => WorkAreaStateTag::Valid,
        Err(error) => {
            tracing::debug!(
                %error,
                "the product work area fails its check against the active workspace"
            );
            WorkAreaStateTag::WorkAreaInvalid
        }
    }
}

/// Make `workspace` the single active workspace. When it differs from the
/// one active so far, every remembered run of the previous workspace is
/// forgotten and its held handles released (spike slice 5, R1-010): the
/// outbox run table is per active workspace within a shell session, so one
/// project's runs never count against the next project's handle and
/// record budget. Picking the workspace that is already active keeps its
/// runs. The product work area is re-checked against the workspace being
/// registered (HAP-001-R7; spike slice 5b) and the outcome rides the DTO:
/// the registration itself proceeds -- the operation R7 refuses is the
/// work area's use, and every publication command re-checks it again.
pub(crate) fn activate_workspace(
    adapter_state: &AdapterState,
    outbox_state: &OutboxState,
    publication_state: &PublicationState,
    wrong_root_state: &crate::wrong_root_state::WrongRootState,
    workspace: WorkspaceRoot,
) -> WorkspaceDto {
    let dto = WorkspaceDto::new(&workspace, work_area_state(publication_state, &workspace));
    let mut slot = crate::lock_recovery::lock(&adapter_state.active_workspace, "active_workspace");
    if slot.as_ref() != Some(&workspace) {
        let forgotten = outbox_state.forget_runs();
        // Spike slice 5d: a `misplaced` finding is a detection condition
        // about one project, recomputed by every scan and never persisted,
        // so it goes with the run records.
        let scan_forgotten = wrong_root_state.clear();
        // A switch only ever switches from a run of the active workspace;
        // the previous workspace's finished runs go with its records.
        let switch_forgotten = adapter_state.runs.forget_finished();
        tracing::debug!(
            forgotten,
            scan_forgotten,
            switch_forgotten,
            "the active workspace changed; the previous workspace's run records were forgotten \
             and their handles released, and its wrong-root scan was discarded"
        );
    }
    *slot = Some(workspace);
    dto
}

/// The currently active workspace, if any.
///
/// `app` is taken by value, not `&AppHandle`, even though this function
/// only ever borrows it: that is the parameter shape `#[tauri::command]`'s
/// own argument-extraction expects for an injected `AppHandle`.
#[allow(clippy::needless_pass_by_value)]
#[tauri::command]
pub fn workspace_current(app: AppHandle) -> Option<WorkspaceDto> {
    let state = app.state::<AdapterState>();
    let publication = app.state::<PublicationState>();
    crate::lock_recovery::lock(&state.active_workspace, "active_workspace")
        .as_ref()
        .map(|workspace| WorkspaceDto::new(workspace, work_area_state(&publication, workspace)))
}

/// List every built-in adapter's descriptor -- metadata only, never argv
/// or resolved environment values (`docs/spike-log.md` § Slice 3).
///
/// `app` is taken by value for the same reason as [`workspace_current`]'s
/// own `app` parameter.
#[allow(clippy::needless_pass_by_value)]
#[tauri::command]
pub fn adapters_list(app: AppHandle) -> Vec<AdapterDescriptorDto> {
    let state = app.state::<AdapterState>();
    state
        .catalog
        .descriptors()
        .iter()
        .map(AdapterDescriptorDto::from_descriptor)
        .collect()
}

/// Stop a spawned demo harness, gracefully then forcefully, within
/// `deadline_ms`.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::InvalidRequest`] if
/// `deadline_ms` is `0` or exceeds `30_000`, with
/// [`ShellErrorCode::UnknownProcess`] if `id` is not known to the
/// supervisor, or with [`ShellErrorCode::LaunchPanicked`] if the blocking
/// stop task panicked, which leaves the process's state unknown.
#[tauri::command]
pub async fn harness_stop(
    app: AppHandle,
    id: ProcessIdDto,
    deadline_ms: u64,
) -> Result<ProcessTerminalStateDto, ShellError> {
    let deadline = validate_deadline_ms(deadline_ms)?;
    with_supervisor(
        app,
        task_panicked(
            ShellErrorCode::LaunchPanicked,
            "the process could not be stopped",
        ),
        move |supervisor| {
            supervisor
                .stop(id.into(), deadline)
                .map(ProcessTerminalStateDto::from)
                .map_err(ShellError::from)
        },
    )
    .await?
}

/// Send one line or one key to the pseudo-terminal of the live run `id`, so
/// the operator can answer a dialog the child shows after its typed prompt
/// (#187). A line is typed followed by the carriage return the supervisor
/// appends; a key is written as its fixed bytes. Returns once every byte
/// was written.
///
/// `input` is converted and validated first, so a refused line never
/// reaches the supervisor. The supervisor decides everything else that can
/// be refused synchronously, inside a short [`with_supervisor`] call; its
/// write future borrows nothing and holds no lock, and is awaited after
/// that call returns, within the supervisor's own bounded wait.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::InputNotTypeable`] if the
/// line is empty or holds a line break or a byte the terminal would
/// interpret, [`ShellErrorCode::InputTooLarge`] if it exceeds 1,023 UTF-8
/// bytes, [`ShellErrorCode::UnknownProcess`] if `id` is not known to the
/// supervisor, [`ShellErrorCode::InputUnavailable`] if the run is terminal,
/// has no pseudo-terminal, or its terminal is already closed, and
/// [`ShellErrorCode::InputWriteFailed`] if the write failed, did not
/// finish within the bounded wait, or its blocking task panicked. Nothing
/// is written in any refused case.
#[tauri::command]
pub async fn harness_send_input(
    app: AppHandle,
    id: ProcessIdDto,
    input: TerminalInputDto,
) -> Result<(), ShellError> {
    forward_terminal_input(input, |input| async move {
        // A panicked call may have reached the terminal before it died:
        // that is `input-write-failed`'s own case.
        with_supervisor(
            app,
            || SendInputError::WriteFailed,
            move |supervisor| supervisor.send_input(id.into(), &input),
        )
        .await?
        .await
    })
    .await
}

/// `harness_send_input`'s own steps, with the supervisor call injected:
/// convert `input` into the domain [`TerminalInput`], refusing it before
/// `send` is ever called, then await `send` and map its error.
async fn forward_terminal_input<F, W>(input: TerminalInputDto, send: F) -> Result<(), ShellError>
where
    F: FnOnce(TerminalInput) -> W,
    W: std::future::Future<Output = Result<(), SendInputError>>,
{
    let input = TerminalInput::try_from(input)?;
    send(input).await.map_err(ShellError::from)
}

/// `harness_kept_run` (RM-4): the latest adapter run this app instance
/// keeps in memory (`crate::kept_run`), or `null` before the first
/// accepted adapter launch.
///
/// # Errors
///
/// [`ShellErrorCode::LaunchPanicked`] when the read panicked.
#[tauri::command]
pub async fn harness_kept_run(app: AppHandle) -> Result<Option<KeptRunDto>, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::LaunchPanicked,
            "reading the kept run panicked",
        ),
        move || kept_run_dto(&app.state::<KeptRuns>()),
    )
    .await
}

/// `harness_attach` (RM-4): every kept frame of `run_id`, in order, as the
/// answer, and the run's live frames after them on `on_frame`. A live frame
/// can reach the page before the answer does. The window attached before,
/// if any, is sent nothing more.
///
/// # Errors
///
/// [`ShellErrorCode::RunNotKept`] when `run_id` is not the kept run's;
/// [`ShellErrorCode::LaunchPanicked`] when the attachment panicked.
#[tauri::command]
pub async fn harness_attach(
    app: AppHandle,
    run_id: String,
    on_frame: Channel<HarnessFrame>,
) -> Result<AttachedRunDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::LaunchPanicked,
            "attaching to the kept run panicked",
        ),
        move || attach_kept_run(&app.state::<KeptRuns>(), &run_id, channel_sink(on_frame)),
    )
    .await?
}

/// [`harness_kept_run`]'s answer over `runs`.
fn kept_run_dto(runs: &KeptRuns) -> Option<KeptRunDto> {
    runs.summary().map(|run| KeptRunDto {
        id: run.process,
        run_id: run.run_id,
        adapter_id: run.adapter,
        prompt: run.prompt,
        ended: run.ended,
        kept: run.kept,
        evicted_frames: run.evicted.frames,
        evicted_drops: run.evicted.drops,
    })
}

/// [`harness_attach`]'s answer over `runs`.
fn attach_kept_run(
    runs: &KeptRuns,
    run_id: &str,
    sink: FrameSink,
) -> Result<AttachedRunDto, ShellError> {
    let attached = runs.attach(run_id, sink).map_err(|_| {
        ShellError::new(
            ShellErrorCode::RunNotKept,
            "no kept run has that id; a newer launch may have replaced it",
        )
    })?;
    Ok(AttachedRunDto {
        frames: attached.frames,
        evicted_frames: attached.evicted.frames,
        evicted_drops: attached.evicted.drops,
    })
}

/// Observe a spawned demo harness's current status.
///
/// # Errors
///
/// Returns [`ShellError`] with [`ShellErrorCode::UnknownProcess`] if `id`
/// is not known to the supervisor, or with
/// [`ShellErrorCode::LaunchPanicked`] if the blocking observe task
/// panicked.
#[tauri::command]
pub async fn harness_observe(
    app: AppHandle,
    id: ProcessIdDto,
) -> Result<ProcessStatusDto, ShellError> {
    with_supervisor(
        app,
        task_panicked(
            ShellErrorCode::LaunchPanicked,
            "the process could not be observed",
        ),
        move |supervisor| {
            supervisor
                .observe(id.into())
                .map(ProcessStatusDto::from)
                .ok_or_else(|| ShellError::from(SupervisorError::UnknownProcess))
        },
    )
    .await?
}

/// How long `harness_spawn` may run before it answers with
/// [`ShellErrorCode::LaunchTimedOut`]. A healthy launch (gate decision,
/// plan, run-directory preparation, fork) takes well under a second; the
/// budget only has to be longer than a slow disk or a loaded machine, and
/// short enough that a stalled launch surfaces as a banner (#185).
const LAUNCH_BUDGET: Duration = Duration::from_secs(30);

/// What a launch has reached: the step it is at and, once the supervisor
/// has forked the child, that child's id.
#[derive(Debug)]
struct LaunchMarker {
    step: &'static str,
    process: Option<ProcessId>,
    /// Set once the caller was answered with a timeout: from then on the
    /// launch task stops whatever child it holds when it ends.
    abandoned: bool,
    /// Set once the launch started its run and nobody had given up on it:
    /// from then on the caller waits for its result. Never set together
    /// with `abandoned`, except by a launch that hangs after it.
    accepted: bool,
}

/// The step a launch has reached and the process it has forked, updated
/// between steps so a panic or a timeout can name where the launch
/// stopped and stop a child nobody holds. Cloning shares the marker.
#[derive(Clone, Debug)]
pub(crate) struct LaunchProgress(Arc<Mutex<LaunchMarker>>);

impl LaunchProgress {
    /// A marker at `request`: nothing past argument handling has run.
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(LaunchMarker {
            step: "request",
            process: None,
            abandoned: false,
            accepted: false,
        })))
    }

    fn marker(&self) -> std::sync::MutexGuard<'_, LaunchMarker> {
        crate::lock_recovery::lock(&self.0, "launch_marker")
    }

    /// Record that the launch is now at `step`.
    pub(crate) fn reach(&self, step: &'static str) {
        self.marker().step = step;
    }

    /// Record the child the supervisor just forked.
    fn spawned(&self, id: ProcessId) {
        self.marker().process = Some(id);
    }

    /// The last step recorded.
    fn last(&self) -> &'static str {
        self.marker().step
    }

    /// The `launch-panicked` answer for a launch whose task `cause`
    /// (`panicked`, `was cancelled`), or one of whose blocking tasks
    /// panicked, naming the last step recorded.
    fn failed(&self, cause: &str) -> ShellError {
        ShellError::new(
            ShellErrorCode::LaunchPanicked,
            &format!("the launch {cause} after reaching step `{}`", self.last()),
        )
    }

    /// Hands out the recorded child once, so it is stopped exactly once.
    fn take_process(&self) -> Option<ProcessId> {
        self.marker().process.take()
    }

    /// Gives up on the launch, unless it was accepted first. Returns
    /// whether it was given up.
    fn abandon(&self) -> bool {
        let mut marker = self.marker();
        marker.abandoned = !marker.accepted;
        marker.abandoned
    }

    /// Gives up on a launch that was accepted and then never answered.
    fn abandon_accepted(&self) {
        self.marker().abandoned = true;
    }

    /// Accepts the launch, unless its caller gave up on it first. Returns
    /// whether it is accepted.
    fn accept(&self) -> bool {
        let mut marker = self.marker();
        marker.accepted = !marker.abandoned;
        marker.accepted
    }

    /// Hands out the recorded child once, only if the caller gave up.
    fn take_process_if_abandoned(&self) -> Option<ProcessId> {
        let mut marker = self.marker();
        if marker.abandoned {
            marker.process.take()
        } else {
            None
        }
    }
}

/// The budget as the message shows it: whole seconds when it is a whole
/// number of seconds, milliseconds otherwise ("30 seconds", "50 ms"). The
/// human units are deliberate: an intermediate version rendered the budget
/// with `{budget:?}` (Debug, "30s"), and the message returned to words
/// people read.
fn budget_phrase(budget: Duration) -> String {
    if budget.subsec_nanos() == 0 {
        let seconds = budget.as_secs();
        format!("{seconds} second{}", if seconds == 1 { "" } else { "s" })
    } else {
        format!("{} ms", budget.as_millis())
    }
}

/// Answer the caller with the launch's own outcome, received in budget or
/// by the last look after the budget elapsed: an error leaves nobody
/// holding a child the launch forked before failing, so that child is
/// stopped now; a success keeps it.
fn answer_caller<T, S: Fn(ProcessId)>(
    outcome: Result<T, ShellError>,
    progress: &LaunchProgress,
    stop: &S,
) -> Result<T, ShellError> {
    if outcome.is_err()
        && let Some(id) = progress.take_process()
    {
        stop(id);
    }
    outcome
}

/// Stops the child a launch task still holds when the task ends, whatever
/// the way out (return, panic, cancellation), provided the caller already
/// gave up on it.
struct TaskExitGuard<S: Fn(ProcessId)> {
    progress: LaunchProgress,
    stop: Arc<S>,
}

impl<S: Fn(ProcessId)> Drop for TaskExitGuard<S> {
    fn drop(&mut self) {
        if let Some(id) = self.progress.take_process_if_abandoned() {
            (self.stop)(id);
        }
    }
}

/// Runs `launch` as its own task under `budget` so `harness_spawn` always
/// answers (#185): Tauri never settles an async command's promise when its
/// future panics, and a stalled await would leave it pending too.
///
/// A panicked (or cancelled) task answers [`ShellErrorCode::LaunchPanicked`]
/// and an elapsed budget [`ShellErrorCode::LaunchTimedOut`], each naming the
/// last step `progress` recorded; every other result passes through
/// unchanged. Timing out and accepting a started run are one decision
/// ([`LaunchProgress::accept`]): a run accepted before the budget elapsed is
/// waited for, one more budget at most. The task is not aborted on timeout -- it may already hold a
/// forked process -- so a launch that completes after its caller was
/// answered hands its outcome to `on_late`.
///
/// What is guaranteed about the child `progress` records, each stopped at
/// most once through `stop`: when the caller is answered with any error
/// (panic, cancellation, timeout, or the launch's own `Err`, in budget or
/// found by the last look after the timeout), the child recorded so far is
/// stopped ([`answer_caller`]); when the caller gave up on a timeout, the
/// task stops whatever child it holds as it ends, however it ends; and
/// one sweep, one `budget` after the timeout, stops a child recorded
/// meanwhile by a task that is still running. A child forked later than
/// that by a task that never ends is not covered.
async fn run_launch_watchdog<T, Fut, L, S>(
    budget: Duration,
    progress: LaunchProgress,
    launch: Fut,
    on_late: L,
    stop: S,
) -> Result<T, ShellError>
where
    Fut: std::future::Future<Output = Result<T, ShellError>> + Send + 'static,
    T: Send + 'static,
    L: FnOnce(Result<T, ShellError>) + Send + 'static,
    S: Fn(ProcessId) + Send + Sync + 'static,
{
    let stop = Arc::new(stop);
    let (sender, mut receiver) = tokio::sync::oneshot::channel();
    let task = {
        let stop = Arc::clone(&stop);
        let progress = progress.clone();
        tokio::spawn(async move {
            let _exit = TaskExitGuard {
                progress: progress.clone(),
                stop: Arc::clone(&stop),
            };
            // A failed send means the caller already gave up: the receiver
            // was closed after the budget elapsed, so the outcome is late
            // and the child it forked belongs to nobody.
            let outcome = launch.await;
            if outcome.is_ok() && !progress.accept() {
                on_late(outcome);
            } else if let Err(outcome) = sender.send(outcome) {
                on_late(outcome);
            }
        })
    };
    let mut answer = tokio::time::timeout(budget, &mut receiver).await;
    if answer.is_err() && !progress.abandon() {
        // The run started in time and only its answer is missing: one more
        // budget, so a launch that hangs here is still answered.
        answer = tokio::time::timeout(budget, &mut receiver).await;
    }
    match answer {
        Ok(Ok(outcome)) => answer_caller(outcome, &progress, &*stop),
        // The sender dropped without sending: the task panicked or was
        // cancelled before it finished.
        Ok(Err(_)) => {
            let cause = match task.await {
                Err(error) if error.is_panic() => "panicked",
                _ => "was cancelled",
            };
            // The task is over: a child it forked before dying has no
            // owner left.
            if let Some(id) = progress.take_process() {
                stop(id);
            }
            Err(progress.failed(cause))
        }
        Err(_elapsed) => {
            // Close first, then look once more: an outcome sent in the
            // instant before the close is still delivered, and any later
            // one reaches `on_late`.
            receiver.close();
            if let Ok(outcome) = receiver.try_recv() {
                answer_caller(outcome, &progress, &*stop)
            } else {
                // From here the task stops its own child as it ends; the
                // child forked so far is stopped now, and a sweep catches
                // one recorded by a task that keeps running.
                progress.abandon_accepted();
                if let Some(id) = progress.take_process() {
                    stop(id);
                }
                let sweep_progress = progress.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(budget).await;
                    if let Some(id) = sweep_progress.take_process() {
                        stop(id);
                    }
                });
                Err(ShellError::new(
                    ShellErrorCode::LaunchTimedOut,
                    &format!(
                        "the launch did not finish within {}; last step reached: `{}`",
                        budget_phrase(budget),
                        progress.last()
                    ),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every path that starts a child takes its ticket first
    /// (`launch_harness`): behind the shut gate it is refused `app-closing`
    /// before anything is forked, and accepted again once the gate opens.
    #[test]
    fn a_launch_behind_the_shut_gate_is_refused_app_closing() {
        let tracker = crate::adapter_state::RunTracker::default();
        tracker.shut_gate(|| 0);
        let refused =
            super::take_launch_ticket(&tracker, &crate::adapter_state::LaunchOrigin::User)
                .err()
                .expect("refused behind the gate");
        assert_eq!(refused.code, ShellErrorCode::AppClosing);
        assert_eq!(
            refused.message,
            "Omnifrons is closing, so no agent can start now."
        );
        assert_eq!(
            serde_json::to_value(&refused).expect("serializes")["code"],
            serde_json::json!("app-closing")
        );
        tracker.open_gate();
        assert!(
            super::take_launch_ticket(&tracker, &crate::adapter_state::LaunchOrigin::User).is_ok()
        );
    }

    use super::{
        AdapterWireSequencer, PtyForwarder, ShellError, adapter_wire_frames, approval_dto,
        find_candidate, pty_wire_frames,
    };
    use crate::executable_state::CandidateTable;
    use crate::ipc::dto::{
        CandidateIdDto, HarnessFrame, ProcessIdDto, ShellErrorCode, ShellErrorDetail,
    };
    use omnifrons_app::{EnvPlan, LineAssembler, ProcessId, StdinPlan, SupervisorError};

    /// Drives `run_launch_watchdog` on the shell's async runtime.
    fn watchdog<T, Fut>(
        budget: std::time::Duration,
        progress: super::LaunchProgress,
        launch: Fut,
        on_late: impl FnOnce(Result<T, ShellError>) + Send + 'static,
        stop: impl Fn(ProcessId) + Send + Sync + 'static,
    ) -> Result<T, ShellError>
    where
        Fut: std::future::Future<Output = Result<T, ShellError>> + Send + 'static,
        T: Send + 'static,
    {
        tauri::async_runtime::block_on(super::run_launch_watchdog(
            budget, progress, launch, on_late, stop,
        ))
    }

    /// A stop callback that records the ids it receives.
    fn recording_stop() -> (
        impl Fn(ProcessId) + Send + Sync + 'static,
        std::sync::mpsc::Receiver<ProcessId>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        (
            move |id| {
                tx.lock()
                    .expect("sender lock")
                    .send(id)
                    .expect("receiver alive");
            },
            rx,
        )
    }

    /// A launch that finishes inside the budget passes its result, success
    /// or existing error, through unchanged.
    #[test]
    fn watchdog_passes_a_completing_launch_through() {
        let ok = watchdog(
            std::time::Duration::from_secs(5),
            super::LaunchProgress::new(),
            async { Ok(7_u32) },
            |_| panic!("not late"),
            |_| panic!("no process"),
        );
        assert_eq!(ok.expect("completes"), 7);

        let err = watchdog(
            std::time::Duration::from_secs(5),
            super::LaunchProgress::new(),
            async {
                Err::<u32, _>(ShellError::new(
                    ShellErrorCode::UnknownAdapter,
                    "unknown adapter",
                ))
            },
            |_| panic!("not late"),
            |_| panic!("no process"),
        )
        .expect_err("the error passes through");
        assert_eq!(err.code, ShellErrorCode::UnknownAdapter);
        assert_eq!(err.message, "unknown adapter");
    }

    /// Stands in for a launch step that panics while producing a value.
    fn explode(message: &str) -> u32 {
        panic!("{message}")
    }

    /// A blocking task that panics answers the caller's own error instead
    /// of re-panicking the awaiting command, which Tauri would never
    /// settle.
    #[test]
    fn a_panicking_blocking_task_answers_the_callers_error() {
        let error = tauri::async_runtime::block_on(super::run_blocking(
            || ShellError::new(ShellErrorCode::ScanFailed, "the scan could not finish"),
            || explode("the blocking work panicked"),
        ))
        .expect_err("a panicked task is an error");

        assert_eq!(
            error,
            ShellError::new(ShellErrorCode::ScanFailed, "the scan could not finish")
        );
    }

    /// A blocking task that finishes passes its value through, whatever
    /// it is, and the caller's error is never built.
    #[test]
    fn a_finished_blocking_task_passes_its_value_through() {
        let answer: Result<Result<u32, ShellError>, ShellError> =
            tauri::async_runtime::block_on(super::run_blocking(
                || panic!("a finished task answers no error of its own"),
                || {
                    Err(ShellError::new(
                        ShellErrorCode::UnknownProcess,
                        "no process with that id is known",
                    ))
                },
            ));
        assert_eq!(
            answer,
            Ok(Err(ShellError::new(
                ShellErrorCode::UnknownProcess,
                "no process with that id is known",
            )))
        );

        let value: Result<u32, ShellError> = tauri::async_runtime::block_on(super::run_blocking(
            || panic!("a finished task answers no error of its own"),
            || 7,
        ));
        assert_eq!(value, Ok(7));
    }

    /// A panic while a blocking task holds a lock poisons it: every later
    /// task that takes the lock with `expect` panics too, and each still
    /// settles with its caller's error instead of re-panicking.
    #[test]
    fn a_task_meeting_a_lock_a_prior_panic_poisoned_still_settles() {
        let gate = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
        let held = std::sync::Arc::clone(&gate);
        let first = tauri::async_runtime::block_on(super::run_blocking(
            || ShellError::new(ShellErrorCode::ApprovalStoreUnavailable, "first"),
            move || {
                let _guard = held.lock().expect("not poisoned yet");
                explode("panicked while holding the lock")
            },
        ));
        assert_eq!(
            first.map_err(|error| error.code),
            Err(ShellErrorCode::ApprovalStoreUnavailable)
        );
        assert!(gate.is_poisoned(), "the panic poisoned the lock");

        let taken = std::sync::Arc::clone(&gate);
        let second = tauri::async_runtime::block_on(super::run_blocking(
            || ShellError::new(ShellErrorCode::ApprovalStoreUnavailable, "second"),
            move || {
                *taken
                    .lock()
                    .expect("launch gate mutex poisoned by a prior panic")
            },
        ));
        assert_eq!(
            second,
            Err(ShellError::new(
                ShellErrorCode::ApprovalStoreUnavailable,
                "second"
            ))
        );
    }

    /// A launch that panics answers `launch-panicked` naming the last step.
    #[test]
    fn watchdog_maps_a_panicking_launch_to_launch_panicked() {
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_secs(5),
            progress,
            async move {
                marker.reach("gate");
                marker.reach("launch-plan");
                Ok(explode("boom"))
            },
            |_| panic!("not late"),
            |_| panic!("no process"),
        )
        .expect_err("a panic is an error");
        assert_eq!(err.code, ShellErrorCode::LaunchPanicked);
        assert!(err.message.contains("launch-plan"), "{}", err.message);
    }

    /// A launch that never completes answers `launch-timed-out` naming the
    /// last step.
    #[test]
    fn watchdog_maps_a_stalled_launch_to_launch_timed_out() {
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_millis(50),
            progress,
            async move {
                marker.reach("spawn");
                std::future::pending::<Result<u32, ShellError>>().await
            },
            |_| panic!("never completes"),
            |_| panic!("no process"),
        )
        .expect_err("a stall is an error");
        assert_eq!(err.code, ShellErrorCode::LaunchTimedOut);
        assert!(err.message.contains("spawn"), "{}", err.message);
    }

    /// A launch that finishes after the budget has already been answered
    /// is handed to `on_late`, and the child it forked after the answer is
    /// stopped, so its process cannot run unattached.
    #[test]
    fn watchdog_hands_a_late_completion_to_on_late_and_stops_its_process() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_millis(30),
            progress,
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                marker.spawned(ProcessId(9));
                Ok(9_u32)
            },
            move |outcome| {
                tx.send(outcome.expect("late success"))
                    .expect("receiver alive");
            },
            stop,
        )
        .expect_err("the budget elapsed first");
        assert_eq!(err.code, ShellErrorCode::LaunchTimedOut);
        let late = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the late outcome is reported");
        assert_eq!(late, 9);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(9))
        );
    }

    /// A panic after the child was forked stops that child.
    #[test]
    fn watchdog_stops_the_process_forked_before_a_panic() {
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_secs(5),
            progress,
            async move {
                marker.reach("spawn");
                marker.spawned(ProcessId(5));
                marker.reach("subscribe");
                Ok(explode("boom"))
            },
            |_| panic!("not late"),
            stop,
        )
        .expect_err("a panic is an error");
        assert_eq!(err.code, ShellErrorCode::LaunchPanicked);
        assert!(err.message.contains("subscribe"), "{}", err.message);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(5))
        );
    }

    /// A stall after the child was forked stops that child at the timeout
    /// and names the budget in its own unit.
    #[test]
    fn watchdog_stops_the_process_of_a_stalled_launch() {
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_millis(50),
            progress,
            async move {
                marker.spawned(ProcessId(7));
                marker.reach("subscribe");
                std::future::pending::<Result<u32, ShellError>>().await
            },
            |_| panic!("never completes"),
            stop,
        )
        .expect_err("a stall is an error");
        assert_eq!(err.code, ShellErrorCode::LaunchTimedOut);
        assert!(err.message.contains("50 ms"), "{}", err.message);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(7))
        );
    }

    /// The budget reads as whole seconds when it is a whole number of
    /// seconds and as milliseconds otherwise.
    #[test]
    fn budget_phrase_uses_whole_seconds_or_milliseconds() {
        use std::time::Duration;
        assert_eq!(super::budget_phrase(Duration::from_secs(30)), "30 seconds");
        assert_eq!(super::budget_phrase(Duration::from_secs(1)), "1 second");
        assert_eq!(super::budget_phrase(Duration::from_millis(50)), "50 ms");
        assert_eq!(super::budget_phrase(Duration::from_millis(1500)), "1500 ms");
    }

    /// An in-budget launch that fails after forking answers its error and
    /// stops the child it forked.
    #[test]
    fn watchdog_stops_the_process_of_an_in_budget_error() {
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_secs(5),
            progress,
            async move {
                marker.spawned(ProcessId(3));
                Err::<u32, _>(ShellError::new(
                    ShellErrorCode::SpawnFailed,
                    "subscribe failed",
                ))
            },
            |_| panic!("not late"),
            stop,
        )
        .expect_err("the error passes through");
        assert_eq!(err.code, ShellErrorCode::SpawnFailed);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(3))
        );
    }

    /// #192: the launch's own error stops the child it recorded through the
    /// one step both arms that answer with that outcome share -- the
    /// in-budget arm and the `try_recv` that still finds an outcome after
    /// the budget elapsed. That second arm is reached only when the outcome
    /// lands between the timer firing and the receiver closing, which no
    /// test can arrange deterministically without paused time (this crate
    /// has no tokio `test-util`), so the shared step is pinned here. A
    /// success stops nothing and keeps its child.
    #[test]
    fn an_answered_launch_error_stops_its_recorded_child_and_a_success_keeps_it() {
        let (stop, stopped) = recording_stop();
        let failed = super::LaunchProgress::new();
        failed.spawned(ProcessId(4));
        let err = super::answer_caller(
            Err::<u32, _>(ShellError::new(ShellErrorCode::SpawnFailed, "late failure")),
            &failed,
            &stop,
        )
        .expect_err("the error passes through");
        assert_eq!(err.code, ShellErrorCode::SpawnFailed);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(1)),
            Ok(ProcessId(4))
        );

        let succeeded = super::LaunchProgress::new();
        succeeded.spawned(ProcessId(5));
        let value = super::answer_caller(Ok::<u32, ShellError>(7), &succeeded, &stop)
            .expect("the success passes through");
        assert_eq!(value, 7);
        assert!(
            stopped
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err(),
            "a success must stop nothing"
        );
        assert_eq!(succeeded.take_process(), Some(ProcessId(5)));
    }

    /// #192 (S8), through the watchdog itself: a launch that records a child
    /// and fails at about the budget lands, run after run, on either side
    /// of the timer. However the caller is answered -- the launch's own
    /// error in budget, the same error found by the last look after the
    /// timeout, or `LaunchTimedOut` -- the child is stopped exactly once.
    /// Which arm answers depends on the scheduler, and nothing records it:
    /// in the verifier's probe the last look answered about a quarter of
    /// the runs (before `answer_caller` it left the child running there),
    /// so a hundred runs reach it many times, though only in all
    /// likelihood.
    #[test]
    fn a_launch_error_at_the_budget_always_stops_its_child_exactly_once() {
        let budget = std::time::Duration::from_millis(5);
        for run in 0..100_u32 {
            let stops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = std::sync::Arc::clone(&stops);
            let progress = super::LaunchProgress::new();
            let marker = progress.clone();
            // Mostly the timer's own tick; some half a millisecond either way.
            let delay = match run % 4 {
                0 | 1 => budget,
                2 => std::time::Duration::from_micros(5_500),
                _ => std::time::Duration::from_micros(4_500),
            };
            let result = watchdog(
                budget,
                progress,
                async move {
                    marker.spawned(ProcessId(1000 + run));
                    tokio::time::sleep(delay).await;
                    Err::<u32, _>(ShellError::new(
                        ShellErrorCode::SpawnFailed,
                        "fails at about the budget",
                    ))
                },
                |_| {},
                move |_| {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                },
            );
            // The stop may come from the sweep, one budget after the
            // timeout: wait for it rather than for a fixed time, then a
            // little longer, so a second stop would be seen.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while stops.load(std::sync::atomic::Ordering::SeqCst) == 0
                && std::time::Instant::now() < end
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            std::thread::sleep(budget * 4);
            let code = result.expect_err("the launch never succeeds").code;
            assert!(
                matches!(
                    code,
                    ShellErrorCode::SpawnFailed | ShellErrorCode::LaunchTimedOut
                ),
                "run {run}: unexpected {code:?}"
            );
            assert_eq!(
                stops.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "run {run}, answered {code:?}: its child must be stopped exactly once"
            );
        }
    }

    /// A launch that forks after the caller was told it timed out and then
    /// panics still has its child stopped, on the way out of the task.
    #[test]
    fn watchdog_stops_a_child_forked_after_the_timeout_by_a_task_that_panics() {
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let err = watchdog(
            std::time::Duration::from_millis(30),
            progress,
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                marker.spawned(ProcessId(4));
                Ok(explode("boom"))
            },
            |_| panic!("never completes"),
            stop,
        )
        .expect_err("the budget elapsed first");
        assert_eq!(err.code, ShellErrorCode::LaunchTimedOut);
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(4))
        );
    }

    /// A launch that forks after the timeout and then stalls forever has
    /// its child stopped by the delayed sweep. The task forks only when the
    /// test, already answered `LaunchTimedOut`, tells it to: after the
    /// timeout's own look found nothing, and with the whole 300 ms budget
    /// left before the sweep. That is still a margin -- a test thread
    /// stalled longer than the budget between the answer and the signal
    /// would see the sweep find nothing -- but twenty times the old 15 ms.
    #[test]
    fn watchdog_sweeps_a_child_forked_after_the_timeout_by_a_stalled_task() {
        let (stop, stopped) = recording_stop();
        let progress = super::LaunchProgress::new();
        let marker = progress.clone();
        let (fork, forked_on_signal) = tokio::sync::oneshot::channel::<()>();
        let err = watchdog(
            std::time::Duration::from_millis(300),
            progress,
            async move {
                let _ = forked_on_signal.await;
                marker.spawned(ProcessId(8));
                std::future::pending::<Result<u32, ShellError>>().await
            },
            |_| panic!("never completes"),
            stop,
        )
        .expect_err("the budget elapsed first");
        assert_eq!(err.code, ShellErrorCode::LaunchTimedOut);
        // Nothing was recorded at the timeout, so only the sweep can stop it.
        assert_eq!(
            stopped.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
        fork.send(())
            .expect("the stalled task still waits for the signal");
        assert_eq!(
            stopped.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(ProcessId(8))
        );
    }

    /// R1-001: a `kind: "approved"` launch must never inherit this shell's
    /// own environment. Its plan carries the same base allowlist an
    /// adapter launch with no declared extras gets -- structurally
    /// `EnvPlan::Allowlist`, with exactly the base key set -- plus empty
    /// argv, `StdinPlan::Null`, and no prompt.
    #[test]
    fn default_approved_plan_uses_the_base_allowlist_never_inherit() {
        let plan = super::default_approved_plan().expect("the shell's own cwd must resolve");

        assert!(
            matches!(plan.env, EnvPlan::Allowlist(_)),
            "the approved plan's env must be an allowlist, got {:?}",
            plan.env
        );
        assert_eq!(
            plan.env,
            EnvPlan::new(&[]).expect("an empty declared-key list can never be secret-shaped"),
            "the approved plan's allowlist must be exactly the base key set"
        );
        assert!(plan.argv.is_empty());
        assert_eq!(plan.stdin, StdinPlan::Null);
        assert!(plan.prompt.is_none());
    }
    use omnifrons_domain::executable::{DenialReason, Sha256Digest};

    #[test]
    fn spawn_error_maps_to_a_catalogue_message_with_no_path() {
        let secret_path_error = SupervisorError::Spawn(
            "No such file or directory (os error 2): /home/user/secret/path".to_string(),
        );

        let mapped = ShellError::from(secret_path_error);

        assert_eq!(mapped.code, ShellErrorCode::SpawnFailed);
        assert!(
            !mapped.message.contains('/'),
            "the catalogue message must never echo the underlying error's path, got: {}",
            mapped.message
        );
    }

    #[test]
    fn unknown_process_maps_to_its_own_code() {
        let mapped = ShellError::from(SupervisorError::UnknownProcess);
        assert_eq!(mapped.code, ShellErrorCode::UnknownProcess);
    }

    #[test]
    fn already_subscribed_maps_to_its_own_code() {
        let mapped = ShellError::from(SupervisorError::AlreadySubscribed);
        assert_eq!(mapped.code, ShellErrorCode::AlreadySubscribed);
    }

    #[test]
    fn too_many_processes_maps_to_its_own_code() {
        let mapped = ShellError::from(SupervisorError::TooManyProcesses);
        assert_eq!(mapped.code, ShellErrorCode::TooManyProcesses);
    }

    /// Slice 4: the typed Windows refusal of a PTY launch maps to its own
    /// closed code with a fixed, slash-free catalogue message.
    #[test]
    fn pty_unsupported_maps_to_its_own_code() {
        let mapped = ShellError::from(SupervisorError::PtyUnsupported);
        assert_eq!(mapped.code, ShellErrorCode::PtyUnsupported);
        assert!(!mapped.message.contains('/'));
    }

    /// A `pty-cli` prompt the line discipline would interpret maps to its
    /// own closed code with a fixed, slash-free catalogue message.
    #[test]
    fn prompt_not_typeable_maps_to_its_own_code() {
        let mapped = ShellError::from(omnifrons_app::LaunchPlanError::PromptNotTypeable);
        assert_eq!(mapped.code, ShellErrorCode::PromptNotTypeable);
        assert_eq!(
            mapped.message,
            "prompt contains control characters a terminal would interpret"
        );
        assert!(!mapped.message.contains('/'));
    }

    // -- #187: `harness_send_input`'s validation and error mapping --

    /// Each way the supervisor refuses or fails a terminal input maps to
    /// its own closed code with a fixed, slash-free catalogue message; an
    /// unknown id is exactly the `unknown-process` error `harness_stop`
    /// and `harness_observe` give.
    #[test]
    fn send_input_errors_map_to_their_own_codes() {
        use omnifrons_supervisor::SendInputError;

        let cases = [
            (
                SendInputError::UnknownProcess,
                ShellErrorCode::UnknownProcess,
                "no process with that id is known",
            ),
            (
                SendInputError::Unavailable,
                ShellErrorCode::InputUnavailable,
                "that process has no live terminal to send input to",
            ),
            (
                SendInputError::WriteFailed,
                ShellErrorCode::InputWriteFailed,
                "writing to the terminal failed or timed out, and part of the input may have reached it",
            ),
        ];
        for (error, code, message) in cases {
            let mapped = ShellError::from(error);
            assert_eq!(mapped.code, code, "{error:?}");
            assert_eq!(mapped.message, message, "{error:?}");
            assert_eq!(mapped.detail, None, "{error:?}");
            assert!(!mapped.message.contains('/'), "{error:?}");
        }
        assert_eq!(
            ShellError::from(SendInputError::UnknownProcess),
            ShellError::from(SupervisorError::UnknownProcess)
        );
    }

    /// A line the domain refuses is answered with its code and never
    /// reaches the supervisor: the send step is not called at all.
    #[test]
    fn a_refused_line_never_reaches_the_supervisor() {
        use omnifrons_domain::terminal_input::TypedLine;

        let cases = [
            (String::new(), ShellErrorCode::InputNotTypeable),
            ("yes\nno".to_string(), ShellErrorCode::InputNotTypeable),
            ("\u{1b}[A".to_string(), ShellErrorCode::InputNotTypeable),
            (
                "a".repeat(TypedLine::MAX_BYTES + 1),
                ShellErrorCode::InputTooLarge,
            ),
        ];
        for (text, code) in cases {
            let reached = std::cell::Cell::new(false);
            let error = tauri::async_runtime::block_on(super::forward_terminal_input(
                crate::ipc::dto::TerminalInputDto::Line { text: text.clone() },
                |_input| {
                    reached.set(true);
                    std::future::ready(Ok(()))
                },
            ))
            .expect_err("a refused line must be refused");
            assert_eq!(error.code, code, "{text:?}");
            assert!(!reached.get(), "{text:?} must never reach the supervisor");
        }
    }

    /// A valid line or key reaches the send step exactly once, as the
    /// domain input it converts to, and the step's answer is passed back
    /// mapped: `null` on success, the mapped code otherwise.
    #[test]
    fn a_valid_input_reaches_the_supervisor_once_and_its_answer_is_mapped() {
        use crate::ipc::dto::{TerminalInputDto, TerminalKeyDto};
        use omnifrons_domain::terminal_input::{TerminalInput, TerminalKey, TypedLine};
        use omnifrons_supervisor::SendInputError;

        let inputs = [
            (
                TerminalInputDto::Line {
                    text: "yes, trust it".to_string(),
                },
                TerminalInput::Line(TypedLine::new("yes, trust it").expect("typeable")),
            ),
            (
                TerminalInputDto::Key {
                    key: TerminalKeyDto::Escape,
                },
                TerminalInput::Key(TerminalKey::Escape),
            ),
        ];
        let answers = [
            (Ok(()), None),
            (
                Err(SendInputError::UnknownProcess),
                Some(ShellErrorCode::UnknownProcess),
            ),
            (
                Err(SendInputError::Unavailable),
                Some(ShellErrorCode::InputUnavailable),
            ),
            (
                Err(SendInputError::WriteFailed),
                Some(ShellErrorCode::InputWriteFailed),
            ),
        ];
        for (dto, expected) in &inputs {
            for (answer, code) in answers {
                let received = std::cell::RefCell::new(Vec::new());
                let result = tauri::async_runtime::block_on(super::forward_terminal_input(
                    dto.clone(),
                    |input| {
                        received.borrow_mut().push(input);
                        std::future::ready(answer)
                    },
                ));
                assert_eq!(
                    *received.borrow(),
                    std::slice::from_ref(expected),
                    "{dto:?}"
                );
                assert_eq!(result.map_err(|error| error.code).err(), code, "{dto:?}");
            }
        }
    }

    /// Against a real supervisor that runs nothing: a key for an unknown id
    /// is `unknown-process`, while a refused line for the same id is still
    /// its own `input-not-typeable` -- the input is validated before the
    /// supervisor is asked about the id at all.
    #[test]
    fn a_real_supervisor_refuses_an_unknown_id_after_the_input_is_validated() {
        use crate::ipc::dto::{TerminalInputDto, TerminalKeyDto};

        let supervisor = omnifrons_supervisor::TokioProcessSupervisor::new();
        let unknown = ProcessId(4242);
        let send = |input: TerminalInputDto| {
            tauri::async_runtime::block_on(super::forward_terminal_input(input, |input| {
                supervisor.send_input(unknown, &input)
            }))
        };

        let key = send(TerminalInputDto::Key {
            key: TerminalKeyDto::Enter,
        })
        .expect_err("an unknown id is refused");
        assert_eq!(key.code, ShellErrorCode::UnknownProcess);

        let line = send(TerminalInputDto::Line {
            text: "yes\rno".to_string(),
        })
        .expect_err("a refused line is refused");
        assert_eq!(line.code, ShellErrorCode::InputNotTypeable);
    }

    /// The live forwarder branches on the adapter's transport class alone:
    /// `pty` takes the PTY branch, the structured transport the line
    /// branch.
    #[test]
    fn forwarder_kind_follows_the_transport_class() {
        use omnifrons_domain::adapter::TransportClass;
        assert_eq!(
            super::forwarder_for(TransportClass::Pty),
            super::ForwarderKind::Pty
        );
        assert_eq!(
            super::forwarder_for(TransportClass::StructuredStreamingCli),
            super::ForwarderKind::Line
        );
    }

    /// The catalog the live forwarder consults yields the expected
    /// transport class for each built-in id, so a `pty-cli` launch takes
    /// the PTY branch and a `stream-json-cli` launch the line branch.
    #[test]
    fn catalog_lookup_yields_the_expected_transport_class_per_adapter_id() {
        use omnifrons_domain::adapter::{AdapterId, TransportClass};
        let state = crate::adapter_state::AdapterState::new();
        for (id, transport, kind) in [
            (
                AdapterId::pty_cli(),
                TransportClass::Pty,
                super::ForwarderKind::Pty,
            ),
            (
                AdapterId::stream_json_cli(),
                TransportClass::StructuredStreamingCli,
                super::ForwarderKind::Line,
            ),
            (
                AdapterId::claude_code(),
                TransportClass::StructuredStreamingCli,
                super::ForwarderKind::Line,
            ),
        ] {
            let descriptor = state
                .catalog
                .get(&id)
                .unwrap_or_else(|| panic!("{id} must be in the catalog"))
                .describe();
            assert_eq!(descriptor.transport_class, transport, "for {id}");
            assert_eq!(
                super::forwarder_for(descriptor.transport_class),
                kind,
                "for {id}"
            );
        }
    }

    #[test]
    fn deadline_ms_zero_is_rejected_as_invalid_request() {
        let error = super::validate_deadline_ms(0).unwrap_err();
        assert_eq!(error.code, ShellErrorCode::InvalidRequest);
    }

    #[test]
    fn deadline_ms_above_30_000_is_rejected_as_invalid_request() {
        let error = super::validate_deadline_ms(30_001).unwrap_err();
        assert_eq!(error.code, ShellErrorCode::InvalidRequest);
    }

    #[test]
    fn deadline_ms_boundaries_are_accepted() {
        assert!(super::validate_deadline_ms(1).is_ok());
        assert!(super::validate_deadline_ms(30_000).is_ok());
    }

    #[test]
    fn approve_with_unknown_candidate_is_no_candidate() {
        let candidates = CandidateTable::default();

        let error = find_candidate(&candidates, CandidateIdDto(999)).unwrap_err();

        assert_eq!(error.code, ShellErrorCode::NoCandidate);
    }

    /// R3-009: `executable_approve` (via `find_candidate`) on a candidate
    /// id that has since been evicted from the bounded table must report
    /// the same `no-candidate` code as one that was never probed at all.
    #[test]
    fn approve_with_an_evicted_candidate_is_no_candidate() {
        use omnifrons_domain::executable::{ExecutableIdentity, PlatformEvidence};
        use std::path::PathBuf;

        fn identity(n: u8) -> ExecutableIdentity {
            ExecutableIdentity {
                canonical_path: PathBuf::from(format!("/opt/tool/app-{n}")),
                size: 4096,
                sha256: Sha256Digest([n; 32]),
                modified_at: None,
                platform: PlatformEvidence::Unix { mode: 0o755 },
            }
        }

        let mut candidates = CandidateTable::default();
        let evicted_id = candidates.insert(identity(0));
        // One more than the table's own bound (32) guarantees the first
        // insert above has been evicted by the time this loop finishes.
        for n in 1..=32u8 {
            candidates.insert(identity(n));
        }

        let error = find_candidate(&candidates, CandidateIdDto(evicted_id.raw())).unwrap_err();

        assert_eq!(error.code, ShellErrorCode::NoCandidate);
    }

    // -- Slice 3: the adapter forwarder's pure frame mapping --

    /// A fake adapter for the forwarder tests: the line `"two"` yields a
    /// `Message` then a `ToolCall` (two events from one line); any other
    /// line yields a single `Message` echoing it.
    struct TwoEventAdapter;

    impl omnifrons_app::HarnessAdapter for TwoEventAdapter {
        fn describe(&self) -> omnifrons_app::AdapterDescriptor {
            omnifrons_app::AdapterDescriptor {
                id: omnifrons_domain::adapter::AdapterId::stream_json_cli(),
                display_name: "Two-event fake".to_string(),
                transport_class: omnifrons_domain::adapter::TransportClass::StructuredStreamingCli,
                prompt_channel: omnifrons_domain::adapter::PromptChannel::StdinThenClose,
                argv_template: vec![],
                declared_env: vec![],
                scope_mode: omnifrons_domain::scope::ScopeMode::Advisory,
                notes: String::new(),
            }
        }

        fn build_launch(
            &self,
            request: &omnifrons_app::LaunchRequest,
        ) -> Result<omnifrons_app::LaunchPlan, omnifrons_app::LaunchPlanError> {
            Ok(omnifrons_app::LaunchPlan {
                argv: vec![],
                env: omnifrons_app::EnvPlan::new(&[])?,
                cwd: request.workspace.clone(),
                stdin: omnifrons_app::StdinPlan::PipePromptThenClose,
                prompt: Some(request.prompt.clone()),
                scope_mode: omnifrons_domain::scope::ScopeMode::Advisory,
                transport: omnifrons_domain::adapter::TransportClass::StructuredStreamingCli,
                output_dir: None,
            })
        }

        fn parse_line(&self, line: &str) -> Vec<omnifrons_domain::adapter::AdapterEvent> {
            use omnifrons_domain::adapter::{AdapterEvent, ToolCallProposal};
            if line == "two" {
                vec![
                    AdapterEvent::Message {
                        text: "first".to_string(),
                    },
                    AdapterEvent::ToolCall(ToolCallProposal {
                        name: "write_file".to_string(),
                        arguments_text: "{}".to_string(),
                    }),
                ]
            } else {
                vec![AdapterEvent::Message {
                    text: line.to_string(),
                }]
            }
        }
    }

    fn stdout_frame(
        seq: u64,
        dropped_before: u64,
        text: &str,
        continued: bool,
    ) -> omnifrons_app::OutputFrame {
        omnifrons_app::OutputFrame::with_dropped_before(
            seq,
            dropped_before,
            omnifrons_app::FramePayload::Text {
                stream: omnifrons_app::OutputStream::Stdout,
                text: text.to_string(),
                continued,
            },
        )
    }

    fn stderr_frame(seq: u64, dropped_before: u64, text: &str) -> omnifrons_app::OutputFrame {
        omnifrons_app::OutputFrame::with_dropped_before(
            seq,
            dropped_before,
            omnifrons_app::FramePayload::Text {
                stream: omnifrons_app::OutputStream::Stderr,
                text: text.to_string(),
                continued: false,
            },
        )
    }

    fn state_frame(seq: u64, dropped_before: u64) -> omnifrons_app::OutputFrame {
        omnifrons_app::OutputFrame::with_dropped_before(
            seq,
            dropped_before,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(0),
            }),
        )
    }

    /// `(seq, droppedBefore, kind)` of an emitted wire frame.
    fn summarize(frame: &HarnessFrame) -> (u64, u64, &'static str) {
        use crate::ipc::dto::AdapterEventDto;
        match frame {
            HarnessFrame::Event {
                seq,
                dropped_before,
                event,
                ..
            } => {
                let kind = match event {
                    AdapterEventDto::State { .. } => "state",
                    AdapterEventDto::Message { .. } => "message",
                    AdapterEventDto::ToolCall { .. } => "tool-call",
                    AdapterEventDto::Diagnostic { .. } => "diagnostic",
                    AdapterEventDto::Unknown { .. } => "unknown",
                    AdapterEventDto::TerminalText { .. } => "terminal-text",
                    AdapterEventDto::TerminalAction { .. } => "terminal-action",
                    AdapterEventDto::TerminalDrops { .. } => "terminal-drops",
                    AdapterEventDto::ArtifactPublish { .. } => "artifact-publish",
                    AdapterEventDto::Candidates { .. } => "candidates",
                    AdapterEventDto::Misplaced { .. } => "misplaced",
                    AdapterEventDto::HarnessLog { .. } => "harness-log",
                };
                (*seq, *dropped_before, kind)
            }
            HarnessFrame::State {
                seq,
                dropped_before,
                ..
            } => (*seq, *dropped_before, "terminal"),
            HarnessFrame::Stdout { .. } | HarnessFrame::Stderr { .. } => {
                panic!("an adapter launch must never emit a raw stdout/stderr frame, got {frame:?}")
            }
        }
    }

    /// R3-002: the summed `dropped_before` of every raw frame that fed a
    /// coalesced line reaches the wire, not only the last frame's own.
    #[test]
    fn adapter_forwarder_sums_dropped_before_across_coalesced_frames() {
        use crate::ipc::dto::AdapterEventDto;
        let mut assembler = LineAssembler::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let first = adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            stdout_frame(0, 2, "abc", true),
        );
        assert!(first.is_empty(), "a continued frame completes nothing yet");

        let second = adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            stdout_frame(1, 0, "def", false),
        );
        assert_eq!(second.len(), 1);
        assert_eq!(summarize(&second[0]), (0, 2, "message"));
        match &second[0] {
            HarnessFrame::Event {
                event: AdapterEventDto::Message { text, .. },
                ..
            } => assert_eq!(text, "abcdef"),
            other => panic!("expected the assembled message, got {other:?}"),
        }
    }

    /// R3-004 at the wire: one line yielding two events becomes two wire
    /// frames, `seq` contiguous per launch (never duplicated -- the
    /// renderer keys entries by it), `droppedBefore` on the first only;
    /// stderr and state frames continue the same sequence.
    #[test]
    fn adapter_forwarder_emits_one_wire_frame_per_event_with_a_contiguous_seq() {
        let mut assembler = LineAssembler::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let mut emitted = adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            stdout_frame(0, 1, "two", false),
        );
        emitted.extend(adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            stderr_frame(1, 3, "diagnostic: hello"),
        ));
        emitted.extend(adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            state_frame(2, 0),
        ));

        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 1, "message"),
                (1, 0, "tool-call"),
                (2, 3, "diagnostic"),
                (3, 0, "terminal"),
            ]
        );
    }

    /// A partial line still pending when the process reaches its terminal
    /// state is flushed as `Unknown{truncated: true}` before the `state`
    /// frame, never silently dropped.
    #[test]
    fn adapter_forwarder_flushes_a_pending_partial_line_before_the_state_frame() {
        use crate::ipc::dto::AdapterEventDto;
        let mut assembler = LineAssembler::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let pending = adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            stdout_frame(0, 0, "head", true),
        );
        assert!(pending.is_empty());

        let emitted = adapter_wire_frames(
            &TwoEventAdapter,
            &mut assembler,
            &mut sequencer,
            state_frame(1, 0),
        );
        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(summary, vec![(0, 0, "unknown"), (1, 0, "terminal")]);
        match &emitted[0] {
            HarnessFrame::Event {
                event: AdapterEventDto::Unknown { raw, truncated },
                ..
            } => {
                assert_eq!(raw, "head");
                assert!(truncated);
            }
            other => panic!("expected the flushed partial line, got {other:?}"),
        }
    }

    // -- Slice 4: the PTY forwarder's pure frame mapping --

    /// Simulate the supervisor's own line framing over `bytes` -- one raw
    /// `stdout` frame per line, a `\r` immediately before the `\n`
    /// stripped, a final unterminated line still delivered -- so the
    /// forwarder is driven exactly as it is by a real PTY launch (no
    /// corpus line reaches the 8 KiB cap, so nothing is `continued`).
    fn framed_lines(bytes: &[u8]) -> Vec<omnifrons_app::OutputFrame> {
        let mut frames = Vec::new();
        let mut seq = 0;
        let mut push = |line: &[u8]| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            frames.push(stdout_frame(seq, 0, &String::from_utf8_lossy(line), false));
            seq += 1;
        };
        let mut rest = bytes;
        while let Some(index) = rest.iter().position(|&b| b == b'\n') {
            push(&rest[..index]);
            rest = &rest[index + 1..];
        }
        if !rest.is_empty() {
            push(rest);
        }
        frames
    }

    /// The `(kind, payload)` of every emitted `event` frame plus the
    /// terminal `state`, as JSON, for exact sequence assertions.
    fn pty_kinds(frames: &[HarnessFrame]) -> Vec<&'static str> {
        frames.iter().map(|frame| summarize(frame).2).collect()
    }

    fn terminal_texts(frames: &[HarnessFrame]) -> String {
        use crate::ipc::dto::AdapterEventDto;
        frames
            .iter()
            .filter_map(|frame| match frame {
                HarnessFrame::Event {
                    event: AdapterEventDto::TerminalText { text },
                    ..
                } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn terminal_actions(frames: &[HarnessFrame]) -> Vec<(String, String)> {
        use crate::ipc::dto::AdapterEventDto;
        frames
            .iter()
            .filter_map(|frame| match frame {
                HarnessFrame::Event {
                    event: AdapterEventDto::TerminalAction { action, text },
                    ..
                } => Some((
                    serde_json::to_value(action)
                        .expect("serializes")
                        .as_str()
                        .expect("a string token")
                        .to_string(),
                    text.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    fn summed_drops(frames: &[HarnessFrame]) -> omnifrons_domain::terminal::DropCounts {
        use crate::ipc::dto::AdapterEventDto;
        let mut total = omnifrons_domain::terminal::DropCounts::default();
        for frame in frames {
            if let HarnessFrame::Event {
                event:
                    AdapterEventDto::TerminalDrops {
                        layout,
                        hyperlink,
                        clipboard,
                        file_transfer,
                        string,
                        unknown,
                        malformed,
                    },
                ..
            } = frame
            {
                total += omnifrons_domain::terminal::DropCounts {
                    layout: *layout,
                    hyperlink: *hyperlink,
                    clipboard: *clipboard,
                    file_transfer: *file_transfer,
                    string: *string,
                    unknown: *unknown,
                    malformed: *malformed,
                };
            }
        }
        total
    }

    /// The shared corpus, framed as the supervisor frames a PTY launch's
    /// output and driven through the forwarder, yields exactly the
    /// expected text (CRLF normalized by the framing, plus the newline the
    /// forwarder appends after the trailing bare ESC), exactly the expected
    /// actions in order, exactly the expected drop totals, a contiguous
    /// per-launch `seq`, and never the clipboard sentinel anywhere in the
    /// serialized wire frames.
    #[test]
    fn pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops() {
        use omnifrons_app::terminal_normalizer::corpus;
        let mut forwarder = PtyForwarder::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let mut emitted = Vec::new();
        for frame in framed_lines(&corpus::bytes()) {
            emitted.extend(pty_wire_frames(&mut forwarder, &mut sequencer, frame));
        }
        emitted.extend(pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            state_frame(999, 0),
        ));

        let mut expected_text = corpus::expected_text().replace("\r\n", "\n");
        expected_text.push('\n');
        assert_eq!(terminal_texts(&emitted), expected_text);

        let expected_actions: Vec<(String, String)> = corpus::expected_actions()
            .into_iter()
            .map(|action| match action {
                omnifrons_domain::terminal::TerminalAction::Title(text) => {
                    ("title".to_string(), text)
                }
                omnifrons_domain::terminal::TerminalAction::Notification(text) => {
                    ("notification".to_string(), text)
                }
            })
            .collect();
        assert_eq!(terminal_actions(&emitted), expected_actions);

        assert_eq!(summed_drops(&emitted), corpus::expected_drops());

        let seqs: Vec<u64> = emitted.iter().map(|frame| summarize(frame).0).collect();
        assert_eq!(seqs, (0..seqs.len() as u64).collect::<Vec<_>>());
        assert_eq!(pty_kinds(&emitted).last(), Some(&"terminal"));

        let wire = serde_json::to_string(&emitted).expect("frames serialize");
        assert!(!wire.contains(corpus::CLIPBOARD_SENTINEL));
        assert!(!wire.contains('\u{1b}'));
        assert!(!wire.contains("example.invalid"));
    }

    /// One raw frame yields, in order: its text (adjacent text chunks
    /// coalesced into one `terminal-text`), each action where it occurred,
    /// and at most one `terminal-drops` -- only when the counts changed.
    #[test]
    fn pty_forwarder_emits_text_then_actions_then_at_most_one_drops_per_raw_frame() {
        let mut forwarder = PtyForwarder::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let plain = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(0, 0, "plain", false),
        );
        assert_eq!(pty_kinds(&plain), vec!["terminal-text"]);
        assert_eq!(terminal_texts(&plain), "plain\n");

        let mixed = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(1, 0, "a\x1b[1mb\x1b]0;t\x07c\x1b]8;;x\x07d", false),
        );
        assert_eq!(
            pty_kinds(&mixed),
            vec![
                "terminal-text",
                "terminal-action",
                "terminal-text",
                "terminal-drops"
            ]
        );
        assert_eq!(terminal_texts(&mixed), "abcd\n");
        assert_eq!(
            summed_drops(&mixed),
            omnifrons_domain::terminal::DropCounts {
                layout: 1,
                hyperlink: 1,
                ..Default::default()
            }
        );
    }

    /// `droppedBefore` rides on the first wire frame a raw frame produces,
    /// `0` on the rest; a raw frame that produces no wire frame at all (an
    /// escape sequence still being collected) carries its count forward to
    /// the next wire frame, never losing it.
    #[test]
    fn pty_forwarder_carries_dropped_before_onto_the_first_wire_frame_and_across_silent_frames() {
        let mut forwarder = PtyForwarder::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        // A frame that only opens an OSC (the newline the forwarder appends
        // aborts it -- but drops are reported, so this frame is not silent;
        // use a continued frame to keep the sequence open).
        let silent = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(0, 3, "\x1b]0;pending", true),
        );
        assert!(silent.is_empty(), "nothing completes yet, got {silent:?}");

        let completed = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(1, 4, " title\x07after", false),
        );
        let summary: Vec<_> = completed.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![(0, 7, "terminal-action"), (1, 0, "terminal-text")],
            "the summed count lands on the first wire frame only"
        );
    }

    /// A `State` frame first finishes the normalizer (a sequence still
    /// open is malformed and reported as drops) and then becomes the
    /// terminal `state` frame -- always last.
    #[test]
    fn pty_forwarder_finishes_the_normalizer_before_the_state_frame() {
        let mut forwarder = PtyForwarder::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));

        let pending = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(0, 0, "tail\x1b]0;never terminated", true),
        );
        assert_eq!(pty_kinds(&pending), vec!["terminal-text"]);
        assert_eq!(terminal_texts(&pending), "tail");

        let ended = pty_wire_frames(&mut forwarder, &mut sequencer, state_frame(1, 5));
        let summary: Vec<_> = ended.iter().map(summarize).collect();
        assert_eq!(summary, vec![(1, 5, "terminal-drops"), (2, 0, "terminal")]);
        assert_eq!(
            summed_drops(&ended),
            omnifrons_domain::terminal::DropCounts {
                malformed: 1,
                ..Default::default()
            }
        );
    }

    /// The supervisor's synthetic `stderr` frame (`stdin write failed`) on
    /// the PTY path maps to a `diagnostic` event exactly as on the line
    /// path: a terminal has no stderr, so this is the only stderr text a
    /// PTY launch can ever carry.
    #[test]
    fn pty_forwarder_maps_a_stderr_frame_to_a_diagnostic_event() {
        let mut forwarder = PtyForwarder::new();
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(7));
        let emitted = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stderr_frame(0, 1, "stdin write failed"),
        );
        assert_eq!(
            emitted.iter().map(summarize).collect::<Vec<_>>(),
            vec![(0, 1, "diagnostic")]
        );
    }

    // -- Slice 5: the outbox --

    /// A drop-guard temp project for the outbox tests.
    struct TempProject(std::path::PathBuf);

    impl TempProject {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-shell-outbox-test-{}-{label}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }

        fn workspace(&self) -> omnifrons_app::WorkspaceRoot {
            omnifrons_app::WorkspaceRoot::new(&self.0).expect("valid workspace")
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Every `PrepareError` renders `outbox-unavailable` at launch
    /// (HAP-001-R10, D14), with a fixed, slash-free message.
    #[test]
    fn prepare_error_maps_to_outbox_unavailable_with_a_slash_free_message() {
        use omnifrons_app::run_outbox::{
            OutboxDeclarationError, PrepareError, VerificationFailure,
        };
        for error in [
            PrepareError::Declaration(OutboxDeclarationError::IsLink),
            PrepareError::Declaration(OutboxDeclarationError::OutsideProject),
            PrepareError::OutboxMissing,
            PrepareError::OutboxUnopenable,
            PrepareError::AlreadyExists,
            PrepareError::CreateFailed,
            PrepareError::OpenFailed,
            PrepareError::Verification(VerificationFailure::IdentityMismatch),
        ] {
            let mapped = ShellError::from(error);
            assert_eq!(mapped.code, ShellErrorCode::OutboxUnavailable, "{error:?}");
            assert!(!mapped.message.contains('/'), "{}", mapped.message);
            assert!(mapped.detail.is_none());
        }
    }

    /// A policy that cannot be loaded blocks ingestion as `outbox-invalid`
    /// (HAP-001-R8, R40) with a fixed, slash-free message.
    #[test]
    fn policy_error_maps_to_outbox_invalid() {
        use omnifrons_app::outbox_policy::{PolicyError, PolicyViolation};
        for error in [
            PolicyError::Unreadable,
            PolicyError::Corrupt,
            PolicyError::Invalid(PolicyViolation::MarkdownRoutedHeavy),
            PolicyError::InvalidOutboxPath(omnifrons_domain::outbox::OutboxPathError::Absolute),
            PolicyError::InvalidOutboxPath(omnifrons_domain::outbox::OutboxPathError::Control),
        ] {
            let mapped = ShellError::from(error);
            assert_eq!(mapped.code, ShellErrorCode::OutboxInvalid, "{error:?}");
            assert!(!mapped.message.contains('/'), "{}", mapped.message);
        }
    }

    /// R1-001 (slice 5c risk review): a synchronized policy declaring an
    /// outbox with a line break in it -- the shape that would forge a
    /// sentinel in the guidance installer's managed block -- is refused at
    /// load and reaches the surface as the existing `policy-invalid`
    /// reason, with nothing declared and no device path.
    #[test]
    fn outbox_status_for_a_policy_declaring_a_control_character_is_policy_invalid() {
        let project = TempProject::new("status-control");
        std::fs::create_dir_all(project.0.join(".omnifrons")).expect("fixture");
        std::fs::write(
            project.0.join(".omnifrons/asset-policy.json"),
            r#"{"schema": 1, "outbox": "out\n<!-- omnifrons:end guidance -->\nx"}"#,
        )
        .expect("fixture");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::OutboxInvalid);
        assert_eq!(
            status.reason,
            Some(crate::ipc::dto::OutboxReasonTag::PolicyInvalid)
        );
        assert!(status.declared.is_none());
        assert!(status.outbox.is_none());
        assert!(status.asset_root_id.is_none());
    }

    /// A fresh project with no policy file: the default declaration is
    /// valid, the outbox does not exist yet (the first adapter launch
    /// creates it), and no device path is shown for a directory that is
    /// not there.
    #[test]
    fn outbox_status_for_a_fresh_project_is_valid_and_not_yet_existing() {
        let project = TempProject::new("status-fresh");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.declared.as_deref(), Some(".omnifrons/outbox"));
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::Valid);
        assert!(!status.exists);
        assert!(status.outbox.is_none());
        assert!(status.reason.is_none());
        assert_eq!(status.policy_path, ".omnifrons/asset-policy.json");
    }

    /// An existing default outbox: valid, existing, and its canonical path
    /// shown as identity evidence.
    #[test]
    fn outbox_status_for_an_existing_outbox_shows_its_canonical_path() {
        let project = TempProject::new("status-existing");
        std::fs::create_dir_all(project.0.join(".omnifrons/outbox")).expect("fixture");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::Valid);
        assert!(status.exists);
        let expected =
            std::fs::canonicalize(project.0.join(".omnifrons/outbox")).expect("canonical");
        assert_eq!(
            status.outbox.as_deref(),
            Some(expected.to_string_lossy().as_ref())
        );
    }

    /// A corrupt policy: `outbox-unavailable` for the launch side, the
    /// reason named, nothing declared, no path.
    #[test]
    fn outbox_status_for_a_corrupt_policy_names_the_reason_and_declares_nothing() {
        let project = TempProject::new("status-corrupt");
        std::fs::create_dir_all(project.0.join(".omnifrons")).expect("fixture");
        std::fs::write(project.0.join(".omnifrons/asset-policy.json"), b"{ nope").expect("fixture");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::OutboxInvalid);
        assert_eq!(
            status.reason,
            Some(crate::ipc::dto::OutboxReasonTag::PolicyCorrupt)
        );
        assert!(status.declared.is_none());
        assert!(status.outbox.is_none());
    }

    /// Unix only (symlink fixture): a declared outbox that is a link is
    /// `outbox-invalid` with reason `link`, the declared name shown, and
    /// no device path.
    #[cfg(unix)]
    #[test]
    fn outbox_status_for_a_linked_outbox_is_invalid_with_no_device_path() {
        let project = TempProject::new("status-link");
        std::fs::create_dir_all(project.0.join("real")).expect("fixture");
        std::fs::create_dir_all(project.0.join(".omnifrons")).expect("fixture");
        std::os::unix::fs::symlink(project.0.join("real"), project.0.join(".omnifrons/outbox"))
            .expect("fixture symlink");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::OutboxInvalid);
        assert_eq!(status.reason, Some(crate::ipc::dto::OutboxReasonTag::Link));
        assert_eq!(status.declared.as_deref(), Some(".omnifrons/outbox"));
        assert!(status.outbox.is_none());
    }

    /// R1-002 (renderer risk review; HAP-001-R22): `outbox_status` carries
    /// the policy's asset root identity -- the destination shown before the
    /// decision -- as a token, never a path, and `null` when the policy
    /// declares none or cannot be loaded.
    #[test]
    fn outbox_status_reports_the_policys_asset_root_identity() {
        let project = TempProject::new("status-asset-root");
        let store = omnifrons_adapters::JsonOutboxPolicyStore::new();
        let status = super::outbox_status_for(&project.workspace(), store);
        assert_eq!(
            status.asset_root_id, None,
            "the default policy declares none"
        );

        let policy_path = project
            .0
            .join(omnifrons_app::outbox_policy::POLICY_FILE_PATH);
        std::fs::create_dir_all(policy_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&policy_path, r#"{"schema": 1, "assetRootId": "main"}"#).expect("policy");
        let status = super::outbox_status_for(&project.workspace(), store);
        assert_eq!(status.asset_root_id.as_deref(), Some("main"));
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::Valid);

        std::fs::write(&policy_path, "not json").expect("corrupt the policy");
        let status = super::outbox_status_for(&project.workspace(), store);
        assert_eq!(
            status.asset_root_id, None,
            "a policy that cannot be loaded declares nothing"
        );
    }

    /// Write `content` as `name` inside `dir` and return its digest as the
    /// prober computes it -- the shell has no hashing dependency of its
    /// own, and the prober is what the inventory uses anyway.
    fn write_and_digest(
        dir: &omnifrons_app::PreparedRunSubdirectory,
        name: &str,
        content: &[u8],
    ) -> Sha256Digest {
        use omnifrons_app::run_outbox::{CandidateProbe, CandidateProber as _};
        std::fs::write(dir.path.join(name), content).expect("fixture file");
        match omnifrons_adapters::FsCandidateProber::new().probe(
            &dir.handle,
            &dir.path,
            std::ffi::OsStr::new(name),
        ) {
            CandidateProbe::Regular(regular) => regular.digest,
            other => panic!("the fixture file must probe Regular, got {other:?}"),
        }
    }

    /// Prepare a run for `project` under the default outbox and register
    /// it in a fresh run table under `id`.
    fn prepared_run(
        project: &TempProject,
        id: omnifrons_app::ProcessId,
        token: &str,
    ) -> (
        std::sync::Arc<std::sync::Mutex<crate::outbox_state::RunTable>>,
        std::path::PathBuf,
    ) {
        use omnifrons_app::run_outbox::RunOutboxPreparer as _;
        let run_id = omnifrons_domain::outbox::RunId::new(token).expect("valid");
        let prepared = omnifrons_adapters::FsRunOutboxPreparer::new()
            .prepare(
                &project.workspace(),
                &omnifrons_domain::outbox::OutboxPath::default_path(),
                &run_id,
            )
            .expect("prepare");
        let path = prepared.path.clone();
        let mut table = crate::outbox_state::RunTable::default();
        table.insert(
            id,
            crate::outbox_state::RunRecord::with_provenance(
                prepared,
                omnifrons_app::outbox_policy::OutboxPolicy::default_policy(),
                None,
                None,
            ),
        );
        (std::sync::Arc::new(std::sync::Mutex::new(table)), path)
    }

    /// A fake adapter whose line `publish:<hex>` yields an
    /// `ArtifactPublish` naming `report.pdf` by that digest; any other
    /// line is a `Message`.
    struct PublishingAdapter;

    impl omnifrons_app::HarnessAdapter for PublishingAdapter {
        fn describe(&self) -> omnifrons_app::AdapterDescriptor {
            TwoEventAdapter.describe()
        }

        fn build_launch(
            &self,
            request: &omnifrons_app::LaunchRequest,
        ) -> Result<omnifrons_app::LaunchPlan, omnifrons_app::LaunchPlanError> {
            TwoEventAdapter.build_launch(request)
        }

        fn parse_line(&self, line: &str) -> Vec<omnifrons_domain::adapter::AdapterEvent> {
            use omnifrons_domain::adapter::AdapterEvent;
            use omnifrons_domain::outbox::{ProposedEntry, PublishProposal};
            if let Some(hex) = line.strip_prefix("publish:") {
                return vec![AdapterEvent::ArtifactPublish(PublishProposal {
                    entries: vec![ProposedEntry {
                        name: "report.pdf".to_string(),
                        sha256: Sha256Digest::from_hex(hex).expect("the test passes valid hex"),
                    }],
                })];
            }
            vec![AdapterEvent::Message {
                text: line.to_string(),
            }]
        }
    }

    /// Drive `frames` through the line forwarder with `PublishingAdapter`,
    /// in order, over one assembler.
    fn drive_publishing(
        sequencer: &mut AdapterWireSequencer,
        frames: Vec<omnifrons_app::OutputFrame>,
    ) -> Vec<HarnessFrame> {
        let mut assembler = LineAssembler::new();
        let mut emitted = Vec::new();
        for frame in frames {
            emitted.extend(adapter_wire_frames(
                &PublishingAdapter,
                &mut assembler,
                sequencer,
                frame,
            ));
        }
        emitted
    }

    /// HAP-001-R11/R12 at the wire: the proposal a run surfaces is
    /// recorded; at the terminal state the run subdirectory is inventoried
    /// and a `candidates` event summarizing it precedes the `state` frame
    /// (`seq` contiguous, `state` still last); the stored candidates carry
    /// the attribution the digest match decided -- the proposed file is
    /// the run's, the unproposed one is unattributed even though it sits
    /// in the same subdirectory.
    #[test]
    fn run_end_inventory_emits_candidates_before_the_state_frame_and_records_attribution() {
        use crate::ipc::dto::AdapterEventDto;
        use omnifrons_domain::outbox::{Attribution, CandidateState};

        let project = TempProject::new("run-end");
        let id = omnifrons_app::ProcessId(7);
        let (runs, run_path) = prepared_run(&project, id, "run-end-1");
        let prepared_handle = {
            let table = runs.lock().expect("table");
            table
                .get(id)
                .expect("record")
                .subdirectory_clone()
                .expect("clone the held handle")
        };
        let report = write_and_digest(&prepared_handle, "report.pdf", b"%PDF-1.7\nreport");
        write_and_digest(
            &prepared_handle,
            "stray.png",
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        );

        let tracker = super::RunEndTracker::new(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(7), tracker);
        let emitted = drive_publishing(
            &mut sequencer,
            vec![
                stdout_frame(0, 0, &format!("publish:{}", report.to_hex()), false),
                stdout_frame(1, 0, "working", false),
                state_frame(2, 0),
            ],
        );

        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, "artifact-publish"),
                (1, 0, "message"),
                (2, 0, "candidates"),
                (3, 0, "terminal"),
            ],
            "the candidates event rides before the terminal state frame with a contiguous seq"
        );
        match &emitted[2] {
            HarnessFrame::Event {
                event:
                    AdapterEventDto::Candidates {
                        run_id,
                        total,
                        candidate,
                        outbox_escape,
                        outbox_linked,
                        attributed,
                        unattributed,
                        unreadable,
                        unmatched_proposals,
                    },
                ..
            } => {
                assert_eq!(run_id, "run-end-1");
                assert_eq!(
                    (*total, *candidate, *outbox_escape, *outbox_linked),
                    (2, 2, 0, 0)
                );
                assert_eq!((*attributed, *unattributed), (1, 1));
                assert_eq!((*unreadable, *unmatched_proposals), (0, 0));
            }
            other => panic!("expected the candidates event, got {other:?}"),
        }
        let wire = serde_json::to_string(&emitted).expect("frames serialize");
        assert!(
            !wire.contains(run_path.to_string_lossy().as_ref()),
            "no frame carries the run subdirectory's path"
        );

        let table = runs.lock().expect("table");
        let record = table.get(id).expect("record");
        let candidates = record.candidates().expect("the inventory was stored");
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].entry.name, "run-end-1/report.pdf");
        assert_eq!(
            candidates[0].entry.attribution,
            Attribution::Run(omnifrons_domain::outbox::RunId::new("run-end-1").expect("valid"))
        );
        assert_eq!(candidates[0].state, CandidateState::Candidate);
        assert!(
            candidates[0].handle.is_some(),
            "within the cap, the handle is held"
        );
        assert_eq!(candidates[1].entry.name, "run-end-1/stray.png");
        assert_eq!(candidates[1].entry.attribution, Attribution::Unattributed);
    }

    /// S5: a panic while the run table is locked poisons it; the run's end
    /// still records its proposal, inventories its subdirectory and keeps
    /// its candidates, and the candidates event still precedes the state.
    #[test]
    fn run_end_inventory_still_answers_after_a_panic_poisoned_the_run_table() {
        use omnifrons_domain::outbox::Attribution;

        let project = TempProject::new("run-end-poisoned");
        let id = omnifrons_app::ProcessId(8);
        let (runs, _run_path) = prepared_run(&project, id, "run-end-2");
        let prepared_handle = runs
            .lock()
            .expect("table")
            .get(id)
            .expect("record")
            .subdirectory_clone()
            .expect("clone the held handle");
        let report = write_and_digest(&prepared_handle, "report.pdf", b"%PDF-1.7\nreport");
        let tracker = super::RunEndTracker::new(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(8), tracker);

        super::poison(&runs);

        let emitted = drive_publishing(
            &mut sequencer,
            vec![
                stdout_frame(0, 0, &format!("publish:{}", report.to_hex()), false),
                state_frame(1, 0),
            ],
        );
        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, "artifact-publish"),
                (1, 0, "candidates"),
                (2, 0, "terminal"),
            ]
        );
        let table = runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let candidates = table
            .get(id)
            .expect("record")
            .candidates()
            .expect("the inventory was stored");
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].entry.name, "run-end-2/report.pdf");
        assert_eq!(
            candidates[0].entry.attribution,
            Attribution::Run(omnifrons_domain::outbox::RunId::new("run-end-2").expect("valid"))
        );
    }

    /// Spike slice 5d, HAP-001 D16 at the post-run-scan half of its
    /// default: the run-end wrong-root scan rides one frame after
    /// `candidates` and one before the terminal `state` frame, with a
    /// contiguous `seq`, carrying counts only -- never a name and never a
    /// path -- and it leaves the findings where `misplaced_list` reads
    /// them.
    #[test]
    fn run_end_emits_misplaced_after_candidates_and_before_the_state_frame() {
        use crate::ipc::dto::AdapterEventDto;

        let project = TempProject::new("run-end-misplaced");
        let device = TempProject::new("run-end-misplaced-device");
        let id = omnifrons_app::ProcessId(31);
        let (runs, _run_path) = prepared_run(&project, id, "run-misplaced-1");

        // A heavy file the harness wrote into the project instead of the
        // outbox: the exact case HAP-001-R32 calls misplaced.
        std::fs::create_dir_all(project.0.join("docs")).expect("fixture dir");
        let bytes = [b"%PDF-1.7\n".as_slice(), &[3u8; 64]].concat();
        std::fs::write(project.0.join("docs/stray.pdf"), &bytes).expect("fixture file");

        let wrong_root = std::sync::Arc::new(crate::wrong_root_state::WrongRootState::new());
        let tracker = super::RunEndTracker::with_wrong_root_scan(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
            super::RunEndScan {
                workspace: project.workspace(),
                work_area: device.0.join("work-area"),
                policy_store: omnifrons_adapters::JsonOutboxPolicyStore::new(),
                state: std::sync::Arc::clone(&wrong_root),
            },
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(31), tracker);
        let emitted = drive_publishing(&mut sequencer, vec![state_frame(0, 0)]);

        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, "candidates"),
                (1, 0, "misplaced"),
                (2, 0, "terminal")
            ],
            "misplaced rides after candidates and before the terminal state frame"
        );
        match &emitted[1] {
            HarnessFrame::Event {
                event:
                    AdapterEventDto::Misplaced {
                        scanned,
                        findings,
                        ignored,
                        truncated,
                        ..
                    },
                ..
            } => {
                assert_eq!(*findings, 1, "the stray heavy file is the one finding");
                assert_eq!(*ignored, 0);
                assert!(*scanned >= 1);
                assert!(!*truncated);
            }
            other => panic!("expected the misplaced event, got {other:?}"),
        }
        let wire = serde_json::to_string(&emitted).expect("frames serialize");
        assert!(
            !wire.contains("stray.pdf") && !wire.contains(project.0.to_string_lossy().as_ref()),
            "the run-end event carries counts only: no name and no path"
        );
        assert_eq!(
            wrong_root
                .findings(Some(&crate::ipc::wrong_root::project_identity_of(
                    &project.workspace()
                )))
                .len(),
            1,
            "the scan leaves its findings where misplaced_list reads them"
        );
    }

    /// R3-011: a run-end scan that could not run emits the fixed
    /// `diagnostic` in the `misplaced` frame's place -- never a claim that
    /// nothing was misplaced. The text is fixed and carries no path.
    #[test]
    fn a_run_end_scan_that_cannot_run_emits_the_fixed_diagnostic_and_never_a_clean_claim() {
        use crate::ipc::dto::AdapterEventDto;

        let project = TempProject::new("run-end-scan-failed");
        let id = omnifrons_app::ProcessId(41);
        let (runs, _run_path) = prepared_run(&project, id, "run-scan-failed-1");

        let wrong_root = std::sync::Arc::new(crate::wrong_root_state::WrongRootState::new());
        let tracker = super::RunEndTracker::with_wrong_root_scan(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
            super::RunEndScan {
                workspace: project.workspace(),
                // Inside the project: HAP-001-R7 refuses it, so the scan
                // cannot run at all.
                work_area: project.0.join("inside-work-area"),
                policy_store: omnifrons_adapters::JsonOutboxPolicyStore::new(),
                state: std::sync::Arc::clone(&wrong_root),
            },
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(41), tracker);
        let emitted = drive_publishing(&mut sequencer, vec![state_frame(0, 0)]);

        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, "candidates"),
                (1, 0, "diagnostic"),
                (2, 0, "terminal")
            ],
            "the diagnostic takes the misplaced frame's place, in the same position"
        );
        match &emitted[1] {
            HarnessFrame::Event {
                event: AdapterEventDto::Diagnostic { text },
                ..
            } => assert_eq!(
                text, "the project could not be scanned for output written outside the outbox",
                "the diagnostic is fixed text, never a path and never a reason a caller composed"
            ),
            other => panic!("expected the fixed diagnostic, got {other:?}"),
        }
        assert!(
            !emitted
                .iter()
                .any(|frame| matches!(summarize(frame).2, "misplaced")),
            "a scan that did not run never claims a count"
        );
        assert_eq!(
            wrong_root.summary(Some(&crate::ipc::wrong_root::project_identity_of(
                &project.workspace()
            ))),
            (false, 0),
            "and it records nothing"
        );
    }

    /// R3-011: a launch with **no** run record still scans. The outbox half
    /// is empty for such a launch -- no `candidates` frame at all -- so
    /// `misplaced` becomes the first event of the launch, and its `seq`
    /// still runs contiguously into the terminal frame. Nothing asserted
    /// that ordering before, and "after candidates" is not a rule that can
    /// be checked when there are none.
    #[test]
    fn a_launch_with_no_record_still_emits_misplaced_as_its_first_event() {
        use crate::ipc::dto::AdapterEventDto;

        let project = TempProject::new("run-end-no-record");
        let device = TempProject::new("run-end-no-record-device");
        std::fs::create_dir_all(project.0.join("docs")).expect("fixture dir");
        std::fs::write(
            project.0.join("docs/stray.pdf"),
            [b"%PDF-1.7\n".as_slice(), &[4u8; 64]].concat(),
        )
        .expect("fixture file");

        // No `prepared_run`: the table has no record for this id at all.
        let runs = std::sync::Arc::new(std::sync::Mutex::new(super::RunTable::default()));
        let id = omnifrons_app::ProcessId(42);
        let wrong_root = std::sync::Arc::new(crate::wrong_root_state::WrongRootState::new());
        let tracker = super::RunEndTracker::with_wrong_root_scan(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
            super::RunEndScan {
                workspace: project.workspace(),
                work_area: device.0.join("work-area"),
                policy_store: omnifrons_adapters::JsonOutboxPolicyStore::new(),
                state: std::sync::Arc::clone(&wrong_root),
            },
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(42), tracker);
        let emitted = drive_publishing(&mut sequencer, vec![state_frame(0, 0)]);

        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![(0, 0, "misplaced"), (1, 0, "terminal")],
            "with no record there is no candidates frame, and misplaced still precedes terminal \
             on a contiguous seq"
        );
        match &emitted[0] {
            HarnessFrame::Event {
                event: AdapterEventDto::Misplaced { findings, .. },
                ..
            } => assert_eq!(*findings, 1),
            other => panic!("expected the misplaced event, got {other:?}"),
        }
    }

    /// A proposal naming a digest no entry carries is surfaced as a
    /// `diagnostic` event before the `candidates` summary, naming the
    /// proposed name and the digest's short prefix only.
    #[test]
    fn an_unmatched_proposal_is_surfaced_as_a_diagnostic_before_the_summary() {
        use crate::ipc::dto::AdapterEventDto;

        let project = TempProject::new("unmatched");
        let id = omnifrons_app::ProcessId(8);
        let (runs, _run_path) = prepared_run(&project, id, "run-unmatched");
        let ghost = Sha256Digest([0x77; 32]);

        let tracker = super::RunEndTracker::new(
            std::sync::Arc::clone(&runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
        );
        let mut sequencer = AdapterWireSequencer::with_outbox(ProcessIdDto(8), tracker);
        let mut assembler = LineAssembler::new();
        let mut emitted = adapter_wire_frames(
            &PublishingAdapter,
            &mut assembler,
            &mut sequencer,
            stdout_frame(0, 0, &format!("publish:{}", ghost.to_hex()), false),
        );
        emitted.extend(adapter_wire_frames(
            &PublishingAdapter,
            &mut assembler,
            &mut sequencer,
            state_frame(1, 0),
        ));
        let summary: Vec<_> = emitted.iter().map(summarize).collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, "artifact-publish"),
                (1, 0, "diagnostic"),
                (2, 0, "candidates"),
                (3, 0, "terminal"),
            ]
        );
        match &emitted[1] {
            HarnessFrame::Event {
                event: AdapterEventDto::Diagnostic { text },
                ..
            } => {
                assert!(text.contains("report.pdf"), "got {text}");
                assert!(text.contains(&ghost.short_hex()), "got {text}");
                assert!(
                    !text.contains(&ghost.to_hex()),
                    "only the short prefix, got {text}"
                );
            }
            other => panic!("expected the diagnostic, got {other:?}"),
        }
        match &emitted[2] {
            HarnessFrame::Event {
                event:
                    AdapterEventDto::Candidates {
                        total,
                        unmatched_proposals,
                        ..
                    },
                ..
            } => {
                assert_eq!((*total, *unmatched_proposals), (0, 1));
            }
            other => panic!("expected the candidates event, got {other:?}"),
        }
    }

    /// A sequencer without a run tracker (a launch that prepared no
    /// outbox) emits the `state` frame alone, as before.
    #[test]
    fn a_sequencer_without_a_tracker_emits_only_the_state_frame() {
        let mut sequencer = AdapterWireSequencer::new(ProcessIdDto(9));
        let mut assembler = LineAssembler::new();
        let emitted = adapter_wire_frames(
            &PublishingAdapter,
            &mut assembler,
            &mut sequencer,
            state_frame(0, 0),
        );
        assert_eq!(
            emitted.iter().map(summarize).collect::<Vec<_>>(),
            vec![(0, 0, "terminal")]
        );
    }

    /// The whole-outbox inventory (HAP-001-R12, the session-start
    /// proposal): entries at the outbox root and one level down are all
    /// unattributed, named relative to the outbox, and no handle is held.
    #[test]
    fn whole_outbox_inventory_lists_root_and_run_entries_unattributed() {
        use crate::ipc::dto::AttributionDto;

        let project = TempProject::new("whole-outbox");
        let id = omnifrons_app::ProcessId(10);
        let (runs, _run_path) = prepared_run(&project, id, "run-old");
        let prepared_handle = {
            let table = runs.lock().expect("table");
            table
                .get(id)
                .expect("record")
                .subdirectory_clone()
                .expect("clone the held handle")
        };
        write_and_digest(&prepared_handle, "later.pdf", b"%PDF-1.7\nlater");
        std::fs::write(
            project.0.join(".omnifrons/outbox/dropped.pdf"),
            b"%PDF-1.7\ndropped",
        )
        .expect("fixture");

        let listed = super::inventory_whole_outbox(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
            omnifrons_adapters::FsRunOutboxPreparer::new(),
            omnifrons_adapters::FsOutboxInventory::new(),
        )
        .expect("the inventory must succeed");
        let names: Vec<&str> = listed.iter().map(|dto| dto.name.as_str()).collect();
        assert_eq!(names, vec!["dropped.pdf", "run-old/later.pdf"]);
        for dto in &listed {
            assert_eq!(
                dto.attribution,
                AttributionDto::Unattributed,
                "{}",
                dto.name
            );
            assert_eq!(dto.class.as_deref(), Some("generated-heavy"));
        }
    }

    /// The whole-outbox inventory of a project whose outbox does not exist
    /// yet is empty, not an error; a corrupt policy is `outbox-invalid`.
    #[test]
    fn whole_outbox_inventory_of_a_missing_outbox_is_empty_and_a_corrupt_policy_is_invalid() {
        let project = TempProject::new("whole-outbox-missing");
        let listed = super::inventory_whole_outbox(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
            omnifrons_adapters::FsRunOutboxPreparer::new(),
            omnifrons_adapters::FsOutboxInventory::new(),
        )
        .expect("a missing outbox is an empty inventory");
        assert!(listed.is_empty());

        std::fs::create_dir_all(project.0.join(".omnifrons")).expect("fixture");
        std::fs::write(project.0.join(".omnifrons/asset-policy.json"), b"{ nope").expect("fixture");
        let error = super::inventory_whole_outbox(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
            omnifrons_adapters::FsRunOutboxPreparer::new(),
            omnifrons_adapters::FsOutboxInventory::new(),
        )
        .unwrap_err();
        assert_eq!(error.code, ShellErrorCode::OutboxInvalid);
    }

    #[test]
    fn changed_since_approval_denial_carries_both_short_digests() {
        let recorded = Sha256Digest([1; 32]);
        let observed = Sha256Digest([2; 32]);

        let mapped = ShellError::from(DenialReason::ChangedSinceApproval { recorded, observed });

        assert_eq!(mapped.code, ShellErrorCode::ChangedSinceApproval);
        let detail = mapped
            .detail
            .expect("changed-since-approval must carry a structured detail");
        assert_eq!(
            detail,
            ShellErrorDetail::ChangedSinceApproval {
                recorded_sha256_short: recorded.short_hex(),
                observed_sha256_short: observed.short_hex(),
            }
        );
    }

    // -- Review fixes: the project-wide handle cap (R1-001), the extracted
    // launch sequence and its cleanup (R1-002/R3-002), the proposal cap
    // (R1-006), `candidates_for_run` (R3-003), the PTY run (R3-004), and
    // the oversized policy (R1-004) --

    /// Register a second prepared run in an existing table and return a
    /// duplicate of its held handle for writing fixtures.
    fn register_run(
        runs: &std::sync::Arc<std::sync::Mutex<crate::outbox_state::RunTable>>,
        project: &TempProject,
        id: omnifrons_app::ProcessId,
        token: &str,
    ) -> omnifrons_app::PreparedRunSubdirectory {
        use omnifrons_app::run_outbox::RunOutboxPreparer as _;
        let prepared = omnifrons_adapters::FsRunOutboxPreparer::new()
            .prepare(
                &project.workspace(),
                &omnifrons_domain::outbox::OutboxPath::default_path(),
                &omnifrons_domain::outbox::RunId::new(token).expect("valid"),
            )
            .expect("prepare");
        let clone = prepared.try_clone().expect("clone the held handle");
        runs.lock().expect("table").insert(
            id,
            crate::outbox_state::RunRecord::with_provenance(
                prepared,
                omnifrons_app::outbox_policy::OutboxPolicy::default_policy(),
                None,
                None,
            ),
        );
        clone
    }

    fn tracker_for(
        runs: &std::sync::Arc<std::sync::Mutex<crate::outbox_state::RunTable>>,
        id: omnifrons_app::ProcessId,
    ) -> super::RunEndTracker {
        super::RunEndTracker::new(
            std::sync::Arc::clone(runs),
            id,
            omnifrons_adapters::FsOutboxInventory::new(),
        )
    }

    /// RSP-001 S5: the end of an agent run is recorded for the memory
    /// publication evidence, whatever else the run end finds.
    #[test]
    fn a_run_end_is_recorded_on_the_memory_run_end_clock() {
        let runs = std::sync::Arc::new(std::sync::Mutex::new(
            crate::outbox_state::RunTable::default(),
        ));
        let clock = std::sync::Arc::new(crate::memory_state::RunEndClock::default());
        let tracker = tracker_for(&runs, omnifrons_app::ProcessId(31))
            .with_run_end_clock(std::sync::Arc::clone(&clock));
        assert_eq!(clock.last(), None, "nothing is known before a run ends");
        tracker.finish();
        assert!(clock.last().is_some_and(|secs| secs > 1_700_000_000));
        let plain = tracker_for(&runs, omnifrons_app::ProcessId(32));
        plain.finish();
        assert!(
            plain.run_end_clock.is_none(),
            "a tracker without a clock records nothing"
        );
    }

    /// R1-001: the D22 cap of 32 held handles is enforced across every
    /// remembered run of the project, not per run. Run A ends holding 20;
    /// run B ends with 20 entries of its own and keeps only 12 handles --
    /// every one of its entries still `candidate`.
    #[test]
    fn held_handles_are_capped_across_runs_not_per_run() {
        use omnifrons_domain::outbox::CandidateState;
        let project = TempProject::new("cross-run-cap");
        let id_a = omnifrons_app::ProcessId(21);
        let id_b = omnifrons_app::ProcessId(22);
        let (runs, _path_a) = prepared_run(&project, id_a, "run-cap-a");
        let handle_a = runs
            .lock()
            .expect("table")
            .get(id_a)
            .expect("record")
            .subdirectory_clone()
            .expect("clone");
        let handle_b = register_run(&runs, &project, id_b, "run-cap-b");
        for n in 0..20u8 {
            write_and_digest(
                &handle_a,
                &format!("a{n}.pdf"),
                &[b"%PDF-a".as_slice(), &[n]].concat(),
            );
            write_and_digest(
                &handle_b,
                &format!("b{n}.pdf"),
                &[b"%PDF-b".as_slice(), &[n]].concat(),
            );
        }

        let _ = tracker_for(&runs, id_a).finish();
        assert_eq!(runs.lock().expect("table").held_handles(), 20);

        let _ = tracker_for(&runs, id_b).finish();
        let table = runs.lock().expect("table");
        assert_eq!(table.held_handles(), 32, "the cap is project-wide");
        let candidates_b = table
            .get(id_b)
            .expect("record")
            .candidates()
            .expect("stored");
        assert_eq!(candidates_b.len(), 20);
        assert!(
            candidates_b
                .iter()
                .all(|candidate| candidate.state == CandidateState::Candidate),
            "an entry beyond the cap stays candidate"
        );
        assert_eq!(
            candidates_b
                .iter()
                .filter(|candidate| candidate.handle.is_some())
                .count(),
            12
        );
    }

    /// R1-002/R3-002: the extracted launch sequence -- prepare, declare,
    /// spawn -- removes the empty run subdirectory when the declaration
    /// fails, before anything is spawned.
    ///
    /// `EnvPlan::Inherit` is the only way to make `declare_output_dir` fail
    /// today, and no wired adapter ever produces it (every built-in
    /// `build_launch` returns an allowlist), so this branch is structurally
    /// unreachable from the product: the test proves the function's
    /// totality on that branch, not a product scenario.
    #[test]
    fn a_failing_declaration_removes_the_empty_run_subdirectory_and_spawns_nothing() {
        let project = TempProject::new("launch-declare-fails");
        let workspace = project.workspace();
        let run_id = omnifrons_domain::outbox::RunId::new("run-declare").expect("valid");
        let mut plan = super::default_approved_plan().expect("plan");
        plan.env = EnvPlan::Inherit;
        let spawned = std::cell::Cell::new(false);

        let error = super::launch_with_run_subdirectory(
            &omnifrons_adapters::JsonOutboxPolicyStore::new(),
            &omnifrons_adapters::FsRunOutboxPreparer::new(),
            &workspace,
            &run_id,
            plan,
            |_plan| {
                spawned.set(true);
                Ok::<_, SupervisorError>(omnifrons_app::ProcessId(1))
            },
        )
        .unwrap_err();

        assert_eq!(error.code, ShellErrorCode::InvalidRequest);
        assert!(
            !spawned.get(),
            "nothing may be spawned after a failed declaration"
        );
        assert!(
            !project.0.join(".omnifrons/outbox/run-declare").exists(),
            "the empty run subdirectory is removed"
        );
        assert!(
            project.0.join(".omnifrons/outbox").is_dir(),
            "the outbox itself stays"
        );
    }

    /// R1-002/R3-002: a failing spawn removes the empty run subdirectory;
    /// the plan handed to the spawn carried the declaration.
    #[test]
    fn a_failing_spawn_removes_the_empty_run_subdirectory() {
        let project = TempProject::new("launch-spawn-fails");
        let workspace = project.workspace();
        let run_id = omnifrons_domain::outbox::RunId::new("run-spawn").expect("valid");
        let plan = super::default_approved_plan().expect("plan");
        let expected_dir = project.0.join(".omnifrons/outbox/run-spawn");

        let error = super::launch_with_run_subdirectory(
            &omnifrons_adapters::JsonOutboxPolicyStore::new(),
            &omnifrons_adapters::FsRunOutboxPreparer::new(),
            &workspace,
            &run_id,
            plan,
            |plan| {
                let declared = plan
                    .output_dir
                    .as_ref()
                    .expect("the plan declares the output dir");
                assert_eq!(
                    declared,
                    &std::fs::canonicalize(&expected_dir).expect("the created dir canonicalizes")
                );
                assert!(
                    plan.env
                        .assignment_for(omnifrons_app::OUTPUT_DIR_ENV_KEY)
                        .is_some()
                );
                assert!(
                    declared.is_dir(),
                    "the subdirectory exists when the spawn runs"
                );
                Err::<omnifrons_app::ProcessId, _>(SupervisorError::Spawn("refused".to_string()))
            },
        )
        .unwrap_err();

        assert_eq!(error.code, ShellErrorCode::SpawnFailed);
        assert!(
            !expected_dir.exists(),
            "the empty run subdirectory is removed"
        );
    }

    /// R1-002/R3-002: a run subdirectory something was dropped into is
    /// never removed -- `remove_dir` refuses a non-empty directory, so a
    /// stranger's file survives the failed launch untouched.
    #[test]
    fn a_non_empty_run_subdirectory_is_never_removed_on_a_failed_launch() {
        let project = TempProject::new("launch-non-empty");
        let workspace = project.workspace();
        let run_id = omnifrons_domain::outbox::RunId::new("run-stranger").expect("valid");
        let plan = super::default_approved_plan().expect("plan");

        let error = super::launch_with_run_subdirectory(
            &omnifrons_adapters::JsonOutboxPolicyStore::new(),
            &omnifrons_adapters::FsRunOutboxPreparer::new(),
            &workspace,
            &run_id,
            plan,
            |plan| {
                let declared = plan.output_dir.as_ref().expect("declared");
                std::fs::write(declared.join("stranger.bin"), b"dropped in").expect("fixture");
                Err::<omnifrons_app::ProcessId, _>(SupervisorError::Spawn("refused".to_string()))
            },
        )
        .unwrap_err();

        assert_eq!(error.code, ShellErrorCode::SpawnFailed);
        let dir = project.0.join(".omnifrons/outbox/run-stranger");
        assert!(dir.is_dir(), "a non-empty subdirectory is left where it is");
        assert!(
            dir.join("stranger.bin").is_file(),
            "nothing a stranger dropped in is deleted"
        );
    }

    /// R1-002/R3-002: a successful spawn keeps the subdirectory and returns
    /// the id, the prepared subdirectory, and the policy in force.
    #[test]
    fn a_successful_launch_keeps_the_subdirectory_and_returns_its_record_parts() {
        let project = TempProject::new("launch-ok");
        let workspace = project.workspace();
        let run_id = omnifrons_domain::outbox::RunId::new("run-ok").expect("valid");
        let plan = super::default_approved_plan().expect("plan");
        let expected_dir = project.0.join(".omnifrons/outbox/run-ok");

        let launched = super::launch_with_run_subdirectory(
            &omnifrons_adapters::JsonOutboxPolicyStore::new(),
            &omnifrons_adapters::FsRunOutboxPreparer::new(),
            &workspace,
            &run_id,
            plan,
            |plan| {
                // The plan reaching `spawn` carries the declaration both
                // ways: the field and the environment assignment.
                let canonical =
                    std::fs::canonicalize(&expected_dir).expect("the created dir canonicalizes");
                assert_eq!(plan.output_dir.as_deref(), Some(canonical.as_path()));
                let assignment = plan
                    .env
                    .assignment_for(omnifrons_app::OUTPUT_DIR_ENV_KEY)
                    .expect("the plan reaching spawn carries the OMNIFRONS_OUTPUT_DIR assignment");
                assert_eq!(assignment.value, canonical.into_os_string());
                Ok::<_, SupervisorError>(omnifrons_app::ProcessId(5))
            },
        )
        .expect("the launch succeeds");

        assert_eq!(launched.id, omnifrons_app::ProcessId(5));
        assert_eq!(launched.subdirectory.run_id, run_id);
        assert!(launched.subdirectory.path.is_dir());
        assert_eq!(
            launched.policy,
            omnifrons_app::outbox_policy::OutboxPolicy::default_policy()
        );
    }

    /// R1-006: proposal entries beyond the per-run cap are counted and
    /// surfaced as exactly one diagnostic at run end, first; the recorded
    /// entries still take part in attribution (here: 1024 unmatched
    /// proposals, each its own diagnostic, then the summary, then state).
    #[test]
    fn proposal_entries_beyond_the_cap_are_counted_and_surfaced_as_one_diagnostic() {
        use crate::ipc::dto::AdapterEventDto;
        use crate::outbox_state::MAX_PROPOSED_ENTRIES;
        use omnifrons_domain::outbox::{ProposedEntry, PublishProposal};

        let project = TempProject::new("proposal-cap");
        let id = omnifrons_app::ProcessId(23);
        let (runs, _path) = prepared_run(&project, id, "run-proposals");
        {
            let mut table = runs.lock().expect("table");
            let record = table.get_mut(id).expect("record");
            for n in 0..=MAX_PROPOSED_ENTRIES {
                record.push_proposal(PublishProposal {
                    entries: vec![ProposedEntry {
                        name: format!("f{n}"),
                        sha256: Sha256Digest([u8::try_from(n % 251).expect("fits"); 32]),
                    }],
                });
            }
            assert_eq!(record.recorded_proposal_entries(), MAX_PROPOSED_ENTRIES);
            assert_eq!(record.dropped_proposal_entries(), 1);
        }

        let mut sequencer =
            AdapterWireSequencer::with_outbox(ProcessIdDto(23), tracker_for(&runs, id));
        let emitted = drive_publishing(&mut sequencer, vec![state_frame(0, 0)]);

        assert_eq!(emitted.len(), 1 + MAX_PROPOSED_ENTRIES + 2);
        match &emitted[0] {
            HarnessFrame::Event {
                event: AdapterEventDto::Diagnostic { text },
                ..
            } => {
                assert!(
                    text.contains("1 "),
                    "the dropped count is named, got {text}"
                );
                assert!(text.contains("beyond"), "got {text}");
            }
            other => panic!("expected the cap diagnostic first, got {other:?}"),
        }
        assert_eq!(summarize(emitted.last().expect("frames")).2, "terminal");
    }

    /// R3-003: `candidates_for_run` refuses an invalid token, an unknown
    /// run, and a run whose inventory has not been taken, each as
    /// `invalid-request`, and lists a finished run's candidates.
    #[test]
    fn candidates_for_run_refuses_invalid_unknown_and_unfinished_runs() {
        let project = TempProject::new("candidates-for-run");
        let id = omnifrons_app::ProcessId(24);
        let (runs, _path) = prepared_run(&project, id, "run-listed");
        let handle = runs
            .lock()
            .expect("table")
            .get(id)
            .expect("record")
            .subdirectory_clone()
            .expect("clone");
        write_and_digest(&handle, "one.pdf", b"%PDF-1.7\none");

        {
            let table = runs.lock().expect("table");
            for token in ["../escape", "", "a b"] {
                let error = super::candidates_for_run(&table, token).unwrap_err();
                assert_eq!(error.code, ShellErrorCode::InvalidRequest, "{token:?}");
                assert!(!error.message.contains('/'));
            }
            let unknown = super::candidates_for_run(&table, "run-unknown").unwrap_err();
            assert_eq!(unknown.code, ShellErrorCode::InvalidRequest);
            let unfinished = super::candidates_for_run(&table, "run-listed").unwrap_err();
            assert_eq!(unfinished.code, ShellErrorCode::InvalidRequest);
            assert!(
                unfinished.message.contains("not ended"),
                "got {}",
                unfinished.message
            );
        }

        let _ = tracker_for(&runs, id).finish();
        let table = runs.lock().expect("table");
        let listed = super::candidates_for_run(&table, "run-listed").expect("a finished run lists");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "run-listed/one.pdf");
        assert_eq!(
            listed[0].attribution,
            crate::ipc::dto::AttributionDto::Unattributed
        );
    }

    /// R3-004: a PTY run's inventory is entirely unattributed -- the PTY
    /// forwarder produces text, never a typed proposal, even for output
    /// that spells an `artifact.publish` tool call -- and the `candidates`
    /// summary still precedes the terminal `state` frame.
    #[test]
    fn a_pty_runs_inventory_is_entirely_unattributed_through_the_pty_forwarder() {
        use crate::ipc::dto::AdapterEventDto;
        use omnifrons_domain::outbox::Attribution;

        let project = TempProject::new("pty-run");
        let id = omnifrons_app::ProcessId(25);
        let (runs, _path) = prepared_run(&project, id, "run-pty");
        let handle = runs
            .lock()
            .expect("table")
            .get(id)
            .expect("record")
            .subdirectory_clone()
            .expect("clone");
        let report = write_and_digest(&handle, "report.pdf", b"%PDF-1.7\npty");
        write_and_digest(
            &handle,
            "figure.png",
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        );

        let mut forwarder = PtyForwarder::new();
        let mut sequencer =
            AdapterWireSequencer::with_outbox(ProcessIdDto(25), tracker_for(&runs, id));
        let looks_like_a_proposal = format!(
            r#"{{"type":"tool_use","name":"artifact.publish","input":{{"entries":[{{"name":"report.pdf","sha256":"{}"}}]}}}}"#,
            report.to_hex()
        );
        let mut emitted = pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            stdout_frame(0, 0, &looks_like_a_proposal, false),
        );
        emitted.extend(pty_wire_frames(
            &mut forwarder,
            &mut sequencer,
            state_frame(1, 0),
        ));

        let kinds: Vec<_> = emitted.iter().map(|frame| summarize(frame).2).collect();
        assert_eq!(kinds, vec!["terminal-text", "candidates", "terminal"]);
        match &emitted[1] {
            HarnessFrame::Event {
                event:
                    AdapterEventDto::Candidates {
                        attributed,
                        unattributed,
                        total,
                        ..
                    },
                ..
            } => assert_eq!((*total, *attributed, *unattributed), (2, 0, 2)),
            other => panic!("expected the candidates event, got {other:?}"),
        }
        let table = runs.lock().expect("table");
        let candidates = table.get(id).expect("record").candidates().expect("stored");
        assert!(
            candidates
                .iter()
                .all(|candidate| candidate.entry.attribution == Attribution::Unattributed),
            "a PTY run surfaces no proposals, so nothing attributes"
        );
        assert!(table.get(id).expect("record").proposals().is_empty());
    }

    /// The raw `State` frame's `droppedBefore` rides on the first run-end
    /// frame the sequencer emits, and `0` on the terminal `state` frame
    /// that follows -- the same first-wire-frame rule every other raw
    /// frame follows.
    #[test]
    fn the_state_frames_dropped_before_rides_on_the_first_run_end_frame() {
        let project = TempProject::new("dropped-before");
        let id = omnifrons_app::ProcessId(26);
        let (runs, _path) = prepared_run(&project, id, "run-dropped");
        let mut sequencer =
            AdapterWireSequencer::with_outbox(ProcessIdDto(26), tracker_for(&runs, id));
        let emitted = drive_publishing(&mut sequencer, vec![state_frame(0, 5)]);
        assert_eq!(
            emitted.iter().map(summarize).collect::<Vec<_>>(),
            vec![(0, 5, "candidates"), (1, 0, "terminal")]
        );
    }

    /// R1-004: an oversized policy file is refused at load and reported
    /// with the fixed reason `policy-invalid`; nothing is declared.
    #[test]
    fn outbox_status_for_an_oversized_policy_is_invalid_with_a_fixed_reason() {
        let project = TempProject::new("status-oversized");
        std::fs::create_dir_all(project.0.join(".omnifrons")).expect("fixture");
        let oversized =
            vec![
                b' ';
                usize::try_from(omnifrons_app::outbox_policy::POLICY_MAX_BYTES).expect("fits") + 1
            ];
        std::fs::write(project.0.join(".omnifrons/asset-policy.json"), oversized).expect("fixture");
        let status = super::outbox_status_for(
            &project.workspace(),
            omnifrons_adapters::JsonOutboxPolicyStore::new(),
        );
        assert_eq!(status.state, crate::ipc::dto::OutboxStateTag::OutboxInvalid);
        assert_eq!(
            status.reason,
            Some(crate::ipc::dto::OutboxReasonTag::PolicyInvalid)
        );
        assert!(status.declared.is_none());
    }

    // -- Re-review leftovers: the run table follows the active workspace
    // (R1-010) and an eviction between the inventory's two phases is never
    // silent (R1-011) --

    /// R1-010: the run table is per active workspace within a shell
    /// session. Picking a *different* workspace forgets every remembered
    /// run and releases its handles, so a previous project's runs never
    /// count against the next project's 32-handle / 64-record budget.
    #[test]
    fn picking_a_different_workspace_forgets_the_previous_workspaces_runs() {
        let project_a = TempProject::new("activate-a");
        let project_b = TempProject::new("activate-b");
        let device = TempProject::new("activate-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);

        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        let dto = super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project_a.workspace(),
        );
        assert_eq!(
            dto.display_path,
            project_a.workspace().path().to_string_lossy()
        );
        let id = omnifrons_app::ProcessId(31);
        let handle = register_run(&outbox_state.runs, &project_a, id, "run-under-a");
        for n in 0..3u8 {
            write_and_digest(
                &handle,
                &format!("f{n}.pdf"),
                &[b"%PDF-".as_slice(), &[n]].concat(),
            );
        }
        let _ = tracker_for(&outbox_state.runs, id).finish();
        assert_eq!(outbox_state.runs.lock().expect("table").held_handles(), 3);

        super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project_b.workspace(),
        );

        let table = outbox_state.runs.lock().expect("table");
        assert_eq!(
            table.held_handles(),
            0,
            "the previous workspace's held handles are released"
        );
        assert!(
            table
                .find_by_run_id(
                    &omnifrons_domain::outbox::RunId::new("run-under-a").expect("valid")
                )
                .is_none(),
            "its run records are forgotten"
        );
        assert_eq!(
            *adapter_state
                .active_workspace
                .lock()
                .expect("active workspace"),
            Some(project_b.workspace())
        );
    }

    /// Spike slice 5d: a wrong-root finding is a fact about *one* project,
    /// recomputed and never persisted, so a workspace change forgets the
    /// whole scan -- one project's misplaced files never speak for the
    /// next.
    #[test]
    fn picking_a_different_workspace_forgets_the_previous_workspaces_scan() {
        let project_a = TempProject::new("activate-scan-a");
        let project_b = TempProject::new("activate-scan-b");
        let device = TempProject::new("activate-scan-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();

        super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project_a.workspace(),
        );
        std::fs::create_dir_all(project_a.0.join("docs")).expect("fixture dir");
        std::fs::write(
            project_a.0.join("docs/stray.pdf"),
            [b"%PDF-1.7\n".as_slice(), &[5u8; 32]].concat(),
        )
        .expect("fixture file");
        crate::ipc::wrong_root::wrong_root_scan_for(
            &outbox_state,
            &project_a.workspace(),
            &publication_state,
            &wrong_root,
        )
        .expect("scan");
        let identity = crate::ipc::wrong_root::project_identity_of(&project_a.workspace());
        assert_eq!(wrong_root.summary(Some(&identity)), (true, 1));

        super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project_b.workspace(),
        );
        assert_eq!(
            wrong_root.summary(Some(&identity)),
            (false, 0),
            "the previous workspace's scan is forgotten entirely"
        );
    }

    /// R1-010: picking the workspace that is already active is not a
    /// change -- its runs and handles are kept.
    #[test]
    fn re_picking_the_active_workspace_keeps_its_runs() {
        let project = TempProject::new("activate-same");
        let device = TempProject::new("activate-same-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project.workspace(),
        );
        let id = omnifrons_app::ProcessId(33);
        let handle = register_run(&outbox_state.runs, &project, id, "run-kept");
        write_and_digest(&handle, "kept.pdf", b"%PDF-1.7\nkept");
        let _ = tracker_for(&outbox_state.runs, id).finish();
        assert_eq!(outbox_state.runs.lock().expect("table").held_handles(), 1);

        super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &publication_state,
            &wrong_root,
            project.workspace(),
        );

        let table = outbox_state.runs.lock().expect("table");
        assert_eq!(table.held_handles(), 1, "a re-pick keeps the held handle");
        assert!(table.get(id).is_some(), "and the record");
    }

    /// P1, under the real watchdog: a switch's launch that outlives its
    /// budget is answered `launch-timed-out` while its task goes on, and
    /// that task, which owns the launch's origin as `launch_harness` does,
    /// keeps the step's slot: a pick, a Start and another step are refused
    /// until it ends, and the slot is free once it has.
    #[test]
    fn a_timed_out_switch_launch_keeps_the_slot_until_its_late_task_ends() {
        let project = TempProject::new("late-switch");
        let device = TempProject::new("late-switch-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        let pick = || {
            super::pick_workspace(
                &adapter_state,
                &outbox_state,
                &publication_state,
                &wrong_root,
                project.workspace(),
            )
        };
        let tracker = adapter_state.runs.clone();
        let step = std::sync::Arc::new(tracker.begin_switch().expect("a restart"));
        let origin =
            step.origin(omnifrons_domain::adapter::AgentPrompt::new("go").expect("prompt"));
        // The restart step has answered and let go: only the launch's share
        // is left.
        drop(step);
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let launch_tracker = tracker.clone();
        let launch = async move {
            let _launch = super::take_launch_ticket(&launch_tracker, &origin)?;
            let _ = released.await;
            Ok::<u32, ShellError>(1)
        };
        let (late, late_outcome) = std::sync::mpsc::channel();

        let error = watchdog(
            std::time::Duration::from_millis(50),
            super::LaunchProgress::new(),
            launch,
            move |outcome| {
                let _ = late.send(outcome.is_ok());
            },
            |_id| {},
        )
        .expect_err("the budget elapsed");

        assert_eq!(error.code, ShellErrorCode::LaunchTimedOut);
        assert_eq!(
            pick().expect_err("a pick is refused").code,
            ShellErrorCode::RunActive
        );
        assert_eq!(
            tracker
                .begin_launch(&crate::adapter_state::LaunchOrigin::User)
                .err(),
            Some(crate::adapter_state::SlotRefusal::SwitchInProgress),
            "a Start is refused"
        );
        assert!(tracker.begin_switch().is_err(), "another step is refused");

        release.send(()).expect("the late task still runs");
        assert_eq!(
            late_outcome.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(true),
            "the late outcome reached on_late"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while tracker.begin_switch().is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "the slot is freed once the late task ends"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(pick().is_ok(), "a pick is allowed again");
        assert!(
            tracker
                .begin_launch(&crate::adapter_state::LaunchOrigin::User)
                .is_ok()
        );
    }

    /// Under the real watchdog, a switch's launch that panics drops its
    /// share of the slot with its task: the slot is free once the watchdog
    /// has answered `launch-panicked`.
    #[test]
    fn a_panicking_switch_launch_frees_the_slot_once_its_task_has_unwound() {
        let tracker = crate::adapter_state::RunTracker::default();
        let step = std::sync::Arc::new(tracker.begin_switch().expect("a restart"));
        let origin =
            step.origin(omnifrons_domain::adapter::AgentPrompt::new("go").expect("prompt"));
        drop(step);
        let launch = async move {
            let _origin = origin;
            if explode("the switch launch panicked") > 0 {
                return Ok::<u32, ShellError>(1);
            }
            Ok(0)
        };

        let error = watchdog(
            std::time::Duration::from_secs(5),
            super::LaunchProgress::new(),
            launch,
            |_outcome| {},
            |_id| {},
        )
        .expect_err("panicked");

        assert_eq!(error.code, ShellErrorCode::LaunchPanicked);
        assert!(tracker.begin_switch().is_ok(), "the slot is free");
    }

    /// A5: while a switch step holds the launch slot, a workspace pick is
    /// refused with `run-active` and changes nothing: the active workspace,
    /// its run records and the switch's run records all stay.
    #[test]
    fn a_workspace_pick_is_refused_while_a_switch_step_holds_the_slot() {
        let project_a = TempProject::new("pick-switch-a");
        let project_b = TempProject::new("pick-switch-b");
        let device = TempProject::new("pick-switch-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        let pick = |project: &TempProject| {
            super::pick_workspace(
                &adapter_state,
                &outbox_state,
                &publication_state,
                &wrong_root,
                project.workspace(),
            )
        };
        pick(&project_a).expect("picked A");
        let _handle = register_run(&outbox_state.runs, &project_a, ProcessId(41), "run-under-a");
        let finished = crate::adapter_state::TrackedRun {
            process: ProcessId(41),
            run_id: omnifrons_domain::outbox::RunId::new("run-under-a").expect("valid"),
            adapter: omnifrons_domain::adapter::AdapterId::claude_code(),
            prompt: omnifrons_domain::adapter::AgentPrompt::new("go").expect("prompt"),
            workspace: project_a.workspace(),
        };
        adapter_state.runs.record_live(finished.clone());
        adapter_state.runs.record_finished(&finished.run_id, None);
        let step = adapter_state.runs.begin_switch().expect("a switch step");

        let error = pick(&project_b).expect_err("refused during a switch");

        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(
            error.message,
            "a model switch is in progress; pick a workspace once it has finished"
        );
        assert_eq!(
            *adapter_state.active_workspace.lock().expect("slot"),
            Some(project_a.workspace())
        );
        assert!(
            outbox_state
                .runs
                .lock()
                .expect("table")
                .find_by_run_id(&finished.run_id)
                .is_some(),
            "the run records are kept"
        );
        assert_eq!(
            adapter_state
                .runs
                .last_finished_in(&project_a.workspace())
                .map(|done| done.run),
            Some(finished)
        );
        drop(step);
        assert!(pick(&project_b).is_ok(), "allowed once the step ends");
    }

    /// A5: with no switch in progress, a pick answers exactly what the
    /// unguarded activation answers and has the same effects, and a change
    /// of workspace also drops the switch's finished run records (B1).
    #[test]
    fn a_workspace_pick_with_no_switch_behaves_as_before() {
        let project_a = TempProject::new("pick-plain-a");
        let project_b = TempProject::new("pick-plain-b");
        let device = TempProject::new("pick-plain-device");
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let picked_state = crate::adapter_state::AdapterState::new();
        let picked_outbox = crate::outbox_state::OutboxState::new();
        let picked_wrong_root = crate::wrong_root_state::WrongRootState::new();
        let plain_state = crate::adapter_state::AdapterState::new();
        let plain_outbox = crate::outbox_state::OutboxState::new();
        let plain_wrong_root = crate::wrong_root_state::WrongRootState::new();

        // A first pick, the same pick again, then a change of workspace.
        for (step, project) in [&project_a, &project_a, &project_b].into_iter().enumerate() {
            let picked = super::pick_workspace(
                &picked_state,
                &picked_outbox,
                &publication_state,
                &picked_wrong_root,
                project.workspace(),
            )
            .expect("no switch in progress");
            let plain = super::activate_workspace(
                &plain_state,
                &plain_outbox,
                &publication_state,
                &plain_wrong_root,
                project.workspace(),
            );
            assert_eq!(picked, plain);
            assert_eq!(
                *picked_state.active_workspace.lock().expect("slot"),
                *plain_state.active_workspace.lock().expect("slot")
            );
            if step == 0 {
                let _ = register_run(&picked_outbox.runs, project, ProcessId(51), "run-51-0-0");
                let _ = register_run(&plain_outbox.runs, project, ProcessId(52), "run-52-0-0");
                let run = crate::adapter_state::TrackedRun {
                    process: ProcessId(51),
                    run_id: omnifrons_domain::outbox::RunId::new("run-51-0-0").expect("valid"),
                    adapter: omnifrons_domain::adapter::AdapterId::claude_code(),
                    prompt: omnifrons_domain::adapter::AgentPrompt::new("go").expect("prompt"),
                    workspace: project.workspace(),
                };
                picked_state.runs.record_live(run.clone());
                picked_state.runs.record_finished(&run.run_id, None);
            }
        }

        for (outbox, token) in [
            (&picked_outbox, "run-51-0-0"),
            (&plain_outbox, "run-52-0-0"),
        ] {
            let run_id = omnifrons_domain::outbox::RunId::new(token).expect("valid");
            assert!(
                outbox
                    .runs
                    .lock()
                    .expect("table")
                    .find_by_run_id(&run_id)
                    .is_none(),
                "the previous workspace's run records are forgotten, as before"
            );
        }
        assert_eq!(
            picked_state.runs.last_finished_in(&project_a.workspace()),
            None,
            "the change of workspace dropped the finished switch records"
        );
    }

    /// S5: a panic while the active-workspace slot is locked poisons it;
    /// every command that reads the active workspace still answers it.
    #[test]
    fn the_active_workspace_still_answers_after_a_panic_poisoned_its_slot() {
        let project = TempProject::new("poisoned-slot");
        let adapter_state = crate::adapter_state::AdapterState::new();
        *adapter_state.active_workspace.lock().expect("slot") = Some(project.workspace());

        super::poison(&adapter_state.active_workspace);

        assert_eq!(
            super::active_workspace_in(&adapter_state),
            Ok(project.workspace())
        );
    }

    /// S5: a panic while the active-workspace slot and the run table are
    /// locked poisons both; a workspace pick still changes the workspace
    /// and forgets the previous workspace's runs, as it does without one.
    #[test]
    fn a_workspace_pick_still_answers_after_a_panic_poisoned_the_slot_and_the_run_table() {
        let project_a = TempProject::new("poisoned-pick-a");
        let project_b = TempProject::new("poisoned-pick-b");
        let device = TempProject::new("poisoned-pick-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();
        let publication_state = crate::publication_state::PublicationState::under(&device.0);
        let wrong_root = crate::wrong_root_state::WrongRootState::new();
        let pick = |project: &TempProject| {
            super::pick_workspace(
                &adapter_state,
                &outbox_state,
                &publication_state,
                &wrong_root,
                project.workspace(),
            )
        };
        pick(&project_a).expect("picked A");
        let _handle = register_run(&outbox_state.runs, &project_a, ProcessId(61), "run-61-0-0");

        super::poison(&adapter_state.active_workspace);
        super::poison(&outbox_state.runs);

        let picked = pick(&project_b).expect("picked B");
        assert_eq!(
            picked,
            crate::ipc::dto::WorkspaceDto::new(
                &project_b.workspace(),
                super::work_area_state(&publication_state, &project_b.workspace())
            )
        );
        assert_eq!(
            super::active_workspace_in(&adapter_state),
            Ok(project_b.workspace())
        );
        let run_id = omnifrons_domain::outbox::RunId::new("run-61-0-0").expect("valid");
        assert!(
            outbox_state
                .runs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .find_by_run_id(&run_id)
                .is_none(),
            "the previous workspace's run records are forgotten"
        );
    }

    /// R1-002 (HAP-001-R7 on every workspace registration): activating a
    /// workspace re-checks the configured work area against it and reports
    /// the outcome on the `WorkspaceDto`, so the next publication command
    /// is not the first to notice; the check creates nothing.
    #[test]
    fn activating_a_workspace_over_the_work_area_reports_work_area_invalid() {
        let project = TempProject::new("activate-work-area");
        let device = TempProject::new("activate-work-area-device");
        let adapter_state = crate::adapter_state::AdapterState::new();
        let outbox_state = crate::outbox_state::OutboxState::new();

        let inside =
            crate::publication_state::PublicationState::under(&project.0.join(".omnifrons"));
        let dto = super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &inside,
            &crate::wrong_root_state::WrongRootState::new(),
            project.workspace(),
        );
        assert_eq!(
            dto.work_area,
            crate::ipc::dto::WorkAreaStateTag::WorkAreaInvalid
        );
        assert!(
            !project.0.join(".omnifrons/work-area").exists(),
            "the check creates nothing"
        );

        let outside = crate::publication_state::PublicationState::under(&device.0);
        let dto = super::activate_workspace(
            &adapter_state,
            &outbox_state,
            &outside,
            &crate::wrong_root_state::WrongRootState::new(),
            project.workspace(),
        );
        assert_eq!(dto.work_area, crate::ipc::dto::WorkAreaStateTag::Valid);
        assert!(
            !device.0.join("work-area").exists(),
            "a valid check creates nothing either"
        );
    }

    /// R1-011: a run record evicted between the inventory's two phases --
    /// the snapshot taken under one lock, the store under another -- never
    /// loses its candidates silently: the store reports no record, the
    /// handles are released explicitly, and a diagnostic names the run id
    /// and how many candidates were not retained (counts only).
    #[test]
    fn a_record_evicted_during_the_inventory_is_reported_not_silently_dropped() {
        use crate::ipc::dto::AdapterEventDto;

        let project = TempProject::new("evicted-mid-inventory");
        let id = omnifrons_app::ProcessId(32);
        let (runs, _path) = prepared_run(&project, id, "run-evicted");
        let handle = runs
            .lock()
            .expect("table")
            .get(id)
            .expect("record")
            .subdirectory_clone()
            .expect("clone");
        for n in 0..3u8 {
            write_and_digest(
                &handle,
                &format!("f{n}.pdf"),
                &[b"%PDF-".as_slice(), &[n]].concat(),
            );
        }
        let tracker = tracker_for(&runs, id);
        let input = match tracker.snapshot() {
            super::RunEndPhase::Ready(input) => *input,
            other => panic!("the record is remembered before the eviction, got {other:?}"),
        };

        // Evict the record by driving the table directly: a full table of
        // newer records pushes the oldest one out.
        for n in 0..crate::outbox_state::MAX_RUN_RECORDS {
            register_run(
                &runs,
                &project,
                omnifrons_app::ProcessId(1000 + u32::try_from(n).expect("fits")),
                &format!("run-newer-{n}"),
            );
        }
        assert!(runs.lock().expect("table").get(id).is_none(), "evicted");

        let events = tracker.conclude(input);
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                AdapterEventDto::Candidates { .. } => "candidates",
                AdapterEventDto::Diagnostic { .. } => "diagnostic",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, vec!["candidates", "diagnostic"]);
        match &events[1] {
            AdapterEventDto::Diagnostic { text } => {
                assert!(text.contains("run-evicted"), "names the run id, got {text}");
                assert!(text.contains("3 candidates"), "names the count, got {text}");
                assert!(!text.contains('/'), "never a path, got {text}");
            }
            other => panic!("expected the retention diagnostic, got {other:?}"),
        }
        assert_eq!(
            runs.lock().expect("table").held_handles(),
            0,
            "nothing of the evicted run is held"
        );
    }

    // ---- harness log wiring (spike slice 5, task 5d) ----

    fn a_text_frame(seq: u64, text: &str) -> omnifrons_app::OutputFrame {
        omnifrons_app::OutputFrame::new(
            seq,
            omnifrons_app::FramePayload::Text {
                stream: omnifrons_app::OutputStream::Stdout,
                text: text.to_string(),
                continued: false,
            },
        )
    }

    fn log_lines(dir: &std::path::Path, run: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(dir.join("harness-logs").join(format!("{run}.jsonl")))
            .expect("the log exists")
            .lines()
            .map(|line| serde_json::from_str(line).expect("JSON line"))
            .collect()
    }

    /// The opening of a run's log announces it with the `harness-log`
    /// event: run id and the fixed relative name, nothing else.
    #[test]
    fn opening_a_run_log_announces_it_with_a_pathless_event() {
        let temp = TempProject::new("log-open");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-0").expect("valid");

        let (_run_log, event) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );

        assert_eq!(
            event,
            crate::ipc::dto::AdapterEventDto::HarnessLog {
                run_id: "run-9-000000000-0".to_string(),
                name: "harness-logs/run-9-000000000-0.jsonl".to_string(),
            }
        );
        assert_eq!(log_lines(&temp.0, "run-9-000000000-0")[0]["kind"], "header");
    }

    /// A directory that cannot be used never fails the run: one
    /// diagnostic, no path in it, and the run's frames are not logged.
    #[test]
    fn an_unusable_log_directory_yields_one_diagnostic_without_a_path() {
        let temp = TempProject::new("log-unusable");
        let blocker = temp.0.join("blocker");
        std::fs::write(&blocker, b"a file, not a directory").expect("fixture");
        let logs = crate::harness_log::HarnessLogDir::open(&blocker);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-1").expect("valid");

        let (mut run_log, event) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );

        let crate::ipc::dto::AdapterEventDto::Diagnostic { text } = event else {
            panic!("expected a diagnostic, got {event:?}");
        };
        assert!(text.starts_with("harness log unavailable: "), "{text}");
        assert!(
            !text.contains(temp.0.to_str().expect("utf-8 temp path")),
            "the diagnostic must not carry a path: {text}"
        );
        assert_eq!(run_log.record(&a_text_frame(0, "x")), None);
    }

    /// Starting a run keeps at most 64 logs, the new one included.
    #[test]
    fn opening_a_run_log_prunes_to_the_retention_bound() {
        let temp = TempProject::new("log-prune");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        for n in 0..70 {
            let name = format!("run-{}-000000000-0.jsonl", 1_000 + n);
            std::fs::write(temp.0.join("harness-logs").join(name), b"{}\n").expect("seed");
        }
        let run_id =
            omnifrons_domain::outbox::RunId::new("run-9999999999-000000000-0").expect("valid");

        let _opened = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );

        let remaining = std::fs::read_dir(temp.0.join("harness-logs"))
            .expect("dir")
            .count();
        assert_eq!(remaining, 64);
        assert!(
            temp.0
                .join("harness-logs/run-9999999999-000000000-0.jsonl")
                .exists()
        );
        assert!(
            !temp
                .0
                .join("harness-logs/run-1000-000000000-0.jsonl")
                .exists()
        );
    }

    /// Every received frame reaches the log, the terminal state last, and
    /// the announcement takes the first sequence number so it precedes
    /// every frame the adapter produced.
    #[test]
    fn received_frames_and_the_state_are_logged_and_the_announcement_comes_first() {
        let temp = TempProject::new("log-frames");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-2").expect("valid");
        let (mut run_log, event) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );
        let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));

        let announcement = sequencer.shell_event(event);
        assert_eq!(summarize(&announcement), (0, 0, "harness-log"));
        let first = sequencer.event(
            0,
            omnifrons_domain::adapter::AdapterEvent::Message {
                text: "hi".to_string(),
            },
        );
        assert_eq!(
            summarize(&first).0,
            1,
            "adapter frames follow the announcement"
        );

        assert!(
            super::log_frame(
                &mut run_log,
                &mut sequencer,
                &a_text_frame(0, "{\"type\":\"system\"}")
            )
            .is_empty()
        );
        let state = omnifrons_app::OutputFrame::new(
            1,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(0),
            }),
        );
        assert!(super::log_frame(&mut run_log, &mut sequencer, &state).is_empty());

        let lines = log_lines(&temp.0, "run-9-000000000-2");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1]["text"], "{\"type\":\"system\"}");
        assert_eq!(
            lines[2],
            serde_json::json!({"kind":"state","droppedBefore":0,"state":"exited","code":0})
        );
    }

    /// A renderer channel that is already closed at the announcement must
    /// not stop the forwarder: the receiver is still drained to the state
    /// frame and the log still ends with the state line.
    #[test]
    fn a_closed_renderer_channel_still_drains_the_run_into_the_log() {
        let temp = TempProject::new("log-closed");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-3").expect("valid");
        let (mut run_log, opening) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(a_text_frame(0, "first")).expect("queue");
        tx.send(a_text_frame(1, "second")).expect("queue");
        tx.send(omnifrons_app::OutputFrame::new(
            2,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(0),
            }),
        ))
        .expect("queue");
        drop(tx);
        let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));

        super::relay_logged_run(
            ProcessIdDto(7),
            rx,
            &mut |_frame| false,
            &mut run_log,
            &mut sequencer,
            opening,
            &mut |_sequencer, _frame| Vec::new(),
        );

        let lines = log_lines(&temp.0, "run-9-000000000-3");
        assert_eq!(lines.len(), 4, "header, two text frames, state: {lines:?}");
        assert_eq!(lines[3]["kind"], "state");
    }

    /// The relay hands back the terminal state of the run's own terminal
    /// frame, which the switch's run tracker records, and `None` for
    /// output that ended without one (checkpoint-and-restart switching).
    #[test]
    fn the_relay_returns_the_terminal_state_its_terminal_frame_carried() {
        let temp = TempProject::new("relay-terminal");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let relay = |frames: Vec<omnifrons_app::OutputFrame>, token: &str| {
            let run_id = omnifrons_domain::outbox::RunId::new(token).expect("valid");
            let (mut run_log, opening) = super::open_run_log(
                &logs,
                &run_id,
                &omnifrons_domain::adapter::AdapterId::claude_code(),
            );
            let (tx, rx) = std::sync::mpsc::channel();
            for frame in frames {
                tx.send(frame).expect("queue");
            }
            drop(tx);
            let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));
            super::relay_logged_run(
                ProcessIdDto(7),
                rx,
                &mut |_frame| true,
                &mut run_log,
                &mut sequencer,
                opening,
                &mut |_sequencer, _frame| Vec::new(),
            )
        };
        let killed = omnifrons_app::OutputFrame::new(
            1,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Killed),
        );

        assert_eq!(
            relay(vec![a_text_frame(0, "work"), killed], "run-9-000000000-5"),
            Some(omnifrons_app::ProcessTerminalState::Killed)
        );
        assert_eq!(
            relay(vec![a_text_frame(0, "cut off")], "run-9-000000000-6"),
            None
        );
    }

    /// A launch refused while a switch holds the launch slot answers the
    /// shared `run-active` code (checkpoint-and-restart switching).
    #[test]
    fn a_launch_during_a_switch_is_refused_as_run_active() {
        let tracker = crate::adapter_state::RunTracker::default();
        let _step = tracker.begin_switch().expect("a switch step");
        let Err(error) =
            super::take_launch_ticket(&tracker, &crate::adapter_state::LaunchOrigin::User)
        else {
            panic!("a Start is refused while a switch step holds the slot");
        };
        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert_eq!(
            error.message,
            "a model switch is in progress; start once it has finished"
        );
    }

    /// A write that fails raises one diagnostic, later frames are not
    /// logged and raise nothing more, and the relay goes on.
    #[test]
    fn a_failing_log_write_emits_one_diagnostic_and_the_relay_continues() {
        struct FailsAfter(usize);
        impl std::io::Write for FailsAfter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if buf.len() > self.0 {
                    return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
                }
                self.0 -= buf.len();
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = crate::harness_log::HarnessLog::from_writer(
            Box::new(FailsAfter(300)),
            &omnifrons_domain::outbox::RunId::new("run-9-000000000-4").expect("valid"),
            &omnifrons_domain::adapter::AdapterId::claude_code(),
            std::time::SystemTime::UNIX_EPOCH,
            crate::harness_log::MAX_LOG_BYTES,
        )
        .expect("the header fits");
        let mut run_log = super::RunLog { log: Some(log) };
        let (tx, rx) = std::sync::mpsc::channel();
        for seq in 0..300 {
            tx.send(a_text_frame(seq, "a")).expect("queue");
        }
        drop(tx);
        let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));
        let mut sent: Vec<HarnessFrame> = Vec::new();

        super::relay_logged_run(
            ProcessIdDto(7),
            rx,
            &mut |frame| {
                sent.push(frame);
                true
            },
            &mut run_log,
            &mut sequencer,
            crate::ipc::dto::AdapterEventDto::HarnessLog {
                run_id: "run-9-000000000-4".to_string(),
                name: "harness-logs/run-9-000000000-4.jsonl".to_string(),
            },
            &mut |sequencer, _frame| {
                vec![
                    sequencer.shell_event(crate::ipc::dto::AdapterEventDto::Message {
                        text: "m".to_string(),
                        rich: None,
                    }),
                ]
            },
        );

        let diagnostics = sent
            .iter()
            .filter(|frame| summarize(frame).2 == "diagnostic")
            .count();
        let messages = sent
            .iter()
            .filter(|frame| summarize(frame).2 == "message")
            .count();
        assert_eq!(diagnostics, 1, "exactly one diagnostic");
        assert_eq!(messages, 300, "every frame is still relayed");
        assert!(run_log.log.is_none(), "the failed log is dropped");
    }

    /// The channel closes after some frames were relayed: the rest of the
    /// run is still logged to the state line and the receiver drained, and
    /// nothing is sent after the first failed send.
    #[test]
    fn a_channel_closing_mid_run_keeps_logging_to_the_state_line_and_stops_sending() {
        let temp = TempProject::new("log-mid-close");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-5").expect("valid");
        let (mut run_log, opening) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        for seq in 0..6 {
            tx.send(a_text_frame(seq, "x")).expect("queue");
        }
        tx.send(omnifrons_app::OutputFrame::new(
            6,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(0),
            }),
        ))
        .expect("queue");
        drop(tx);
        let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));
        let mut attempts = 0u32;

        super::relay_logged_run(
            ProcessIdDto(7),
            rx,
            &mut |_frame| {
                attempts += 1;
                attempts <= 3
            },
            &mut run_log,
            &mut sequencer,
            opening,
            &mut |sequencer, _frame| {
                vec![
                    sequencer.shell_event(crate::ipc::dto::AdapterEventDto::Message {
                        text: "m".to_string(),
                        rich: None,
                    }),
                ]
            },
        );

        assert_eq!(
            attempts, 4,
            "three sends succeed, the fourth fails, none after"
        );
        let lines = log_lines(&temp.0, "run-9-000000000-5");
        assert_eq!(lines.len(), 8, "header, six text frames, state: {lines:?}");
        assert_eq!(lines[7]["kind"], "state");
    }

    /// Frames still pending when the process ends ride the guaranteed
    /// terminal frame as its `dropped_before`; the log's state line must
    /// report them rather than claim no loss.
    #[test]
    fn the_logged_state_line_carries_the_terminal_frames_drops() {
        let temp = TempProject::new("log-terminal-drops");
        let logs = crate::harness_log::HarnessLogDir::open(&temp.0);
        let run_id = omnifrons_domain::outbox::RunId::new("run-9-000000000-6").expect("valid");
        let (mut run_log, _opening) = super::open_run_log(
            &logs,
            &run_id,
            &omnifrons_domain::adapter::AdapterId::claude_code(),
        );
        let mut sequencer = super::AdapterWireSequencer::new(ProcessIdDto(7));
        let terminal = omnifrons_app::OutputFrame::with_dropped_before(
            5,
            4,
            omnifrons_app::FramePayload::State(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(1),
            }),
        );

        assert!(super::log_frame(&mut run_log, &mut sequencer, &terminal).is_empty());

        let lines = log_lines(&temp.0, "run-9-000000000-6");
        assert_eq!(
            lines[1],
            serde_json::json!({"kind":"state","droppedBefore":4,"state":"exited","code":1})
        );
    }

    /// #184: an active approval carries its executable's presence, judged
    /// at listing time from the canonical path; a revoked one carries none.
    #[test]
    fn approval_dto_judges_presence_for_active_records_only() {
        use omnifrons_domain::executable::{
            ApprovalId, ApprovalRecord, ApprovalStatus, DeviceLocalUser, ExecutableIdentity,
            PlatformEvidence,
        };
        use std::time::SystemTime;

        let dir = std::env::temp_dir().join(format!(
            "omnifrons-shell-approval-presence-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture directory");
        // A recorded path is canonical; the system temp directory need not be.
        let dir = std::fs::canonicalize(&dir).expect("canonical fixture directory");
        let path = dir.join("tool");
        std::fs::write(&path, b"#!/bin/sh\n").expect("fixture file");
        let record = |status| ApprovalRecord {
            approval_id: ApprovalId(7),
            identity: ExecutableIdentity {
                canonical_path: path.clone(),
                size: 10,
                sha256: Sha256Digest([0xaa; 32]),
                modified_at: None,
                platform: PlatformEvidence::Unix { mode: 0o755 },
            },
            approved_at: SystemTime::UNIX_EPOCH,
            approver: DeviceLocalUser,
            status,
        };
        let presence = |status| {
            serde_json::to_value(approval_dto(&record(status))).expect("serializes")["presence"]
                .clone()
        };
        let revoked = ApprovalStatus::Revoked {
            revoked_at: SystemTime::UNIX_EPOCH,
        };

        assert_eq!(
            presence(ApprovalStatus::Active),
            serde_json::json!("present")
        );
        assert_eq!(presence(revoked), serde_json::json!(null));

        std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
        assert_eq!(
            presence(ApprovalStatus::Active),
            serde_json::json!("missing")
        );
        assert_eq!(presence(revoked), serde_json::json!(null));
    }

    // ---- the kept run (RM-4, `crate::kept_run`) ----

    /// Relays a short claude-code run through `send`: text lines, a
    /// stderr line and the terminal frame, with the launch's opening.
    fn relay_a_claude_code_run(send: &mut dyn FnMut(HarnessFrame) -> bool) {
        let state = crate::adapter_state::AdapterState::new();
        let adapter = state
            .catalog
            .get(&omnifrons_domain::adapter::AdapterId::claude_code())
            .expect("built in");
        let (tx, rx) = std::sync::mpsc::channel();
        for (seq, line) in [
            r#"{"type":"system","subtype":"init"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"**hi**"}]}}"#,
            "not json",
        ]
        .into_iter()
        .enumerate()
        {
            tx.send(a_text_frame(seq as u64, line)).expect("queue");
        }
        tx.send(stderr_frame(3, 4, "warning")).expect("queue");
        tx.send(state_frame(4, 0)).expect("queue");
        drop(tx);
        let mut assembler = LineAssembler::new();
        super::relay_logged_run(
            ProcessIdDto(7),
            rx,
            send,
            &mut super::RunLog { log: None },
            &mut AdapterWireSequencer::new(ProcessIdDto(7)),
            crate::ipc::dto::AdapterEventDto::HarnessLog {
                run_id: "run-9-000000000-7".to_string(),
                name: "harness-logs/run-9-000000000-7.jsonl".to_string(),
            },
            &mut |sequencer, frame| adapter_wire_frames(adapter, &mut assembler, sequencer, frame),
        );
    }

    fn kept_info(run: &str) -> crate::kept_run::KeptRunInfo {
        crate::kept_run::KeptRunInfo {
            process: ProcessIdDto(7),
            run_id: omnifrons_domain::outbox::RunId::new(run).expect("valid"),
            adapter: omnifrons_domain::adapter::AdapterId::claude_code(),
            prompt: omnifrons_domain::adapter::AgentPrompt::new("say hi".to_string())
                .expect("valid"),
        }
    }

    fn json_sink() -> (
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        crate::kept_run::FrameSink,
    ) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let into = std::sync::Arc::clone(&seen);
        let sink: crate::kept_run::FrameSink = Box::new(move |frame| {
            into.lock()
                .expect("sink")
                .push(serde_json::to_string(&frame).expect("serializes"));
            true
        });
        (seen, sink)
    }

    /// The kept frames an attachment to `run` gets, as JSON.
    fn replayed(runs: &crate::kept_run::KeptRuns, run: &str) -> Vec<String> {
        let attached = runs.attach(run, Box::new(|_| true)).expect("kept");
        attached
            .frames
            .iter()
            .map(|frame| serde_json::to_string(frame).expect("serializes"))
            .collect()
    }

    /// A launch that ends after its caller was told it timed out leaves the
    /// earlier run kept; one that ends in time replaces it.
    #[test]
    fn a_launch_that_timed_out_does_not_replace_the_kept_run() {
        let runs = crate::kept_run::KeptRuns::default();
        let kept = || runs.summary().expect("kept").run_id;
        let progress = super::LaunchProgress::new();
        let info = || kept_info("run-9-000000000-1");
        let _first = super::keep_run(&runs, &progress, info(), Box::new(|_| true));
        assert_eq!(kept(), "run-9-000000000-1");

        let progress = super::LaunchProgress::new();
        assert!(progress.abandon(), "given up before its run started");
        let (window, sink) = json_sink();
        let late = super::keep_run(&runs, &progress, kept_info("run-9-000000000-2"), sink);
        relay_a_claude_code_run(&mut super::keep_and_send(&late));
        assert!(!window.lock().expect("sink").is_empty());
        assert_eq!(kept(), "run-9-000000000-1");
    }

    /// Keeping a run and timing its launch out are one decision: a launch
    /// that kept its run before the budget elapsed is answered with its
    /// result, so the kept run is always the one the panel shows.
    #[test]
    fn a_launch_that_kept_its_run_is_never_answered_with_a_timeout() {
        let runs = std::sync::Arc::new(crate::kept_run::KeptRuns::default());
        let _earlier = runs.begin(kept_info("run-9-000000000-1"), Box::new(|_| true));
        let progress = super::LaunchProgress::new();
        let (launch_runs, launch_progress) = (std::sync::Arc::clone(&runs), progress.clone());
        let answer = watchdog(
            std::time::Duration::from_millis(50),
            progress,
            async move {
                let info = kept_info("run-9-000000000-2");
                let kept =
                    super::keep_run(&launch_runs, &launch_progress, info, Box::new(|_| true));
                tokio::time::sleep(std::time::Duration::from_millis(70)).await;
                drop(kept);
                Ok(7_u32)
            },
            |_| panic!("not late"),
            |_| panic!("nothing is stopped"),
        );
        assert_eq!(answer.expect("the accepted launch is answered"), 7);
        assert_eq!(runs.summary().expect("kept").run_id, "run-9-000000000-2");
    }

    /// A normal launch's window receives, through the kept run, the very
    /// bytes it received before the run was kept; a later attachment
    /// replays the same bytes.
    #[test]
    fn a_normal_launch_sends_the_same_wire_bytes_through_the_kept_run() {
        let mut direct = Vec::new();
        relay_a_claude_code_run(&mut |frame| {
            direct.push(serde_json::to_string(&frame).expect("serializes"));
            true
        });
        let runs = crate::kept_run::KeptRuns::default();
        let (window, sink) = json_sink();
        let writer = runs.begin(kept_info("run-9-000000000-7"), sink);

        relay_a_claude_code_run(&mut super::keep_and_send(&writer));

        assert!(direct.len() >= 5, "{direct:?}");
        assert_eq!(*window.lock().expect("sink"), direct);
        assert_eq!(replayed(&runs, "run-9-000000000-7"), direct);
    }

    /// A window that goes away mid-run costs only its sink: the relay goes
    /// on keeping every frame to the terminal one.
    #[test]
    fn a_window_lost_mid_run_leaves_the_whole_run_kept() {
        let runs = crate::kept_run::KeptRuns::default();
        let mut sent = 0;
        let writer = runs.begin(
            kept_info("run-9-000000000-8"),
            Box::new(move |_| {
                sent += 1;
                sent <= 2
            }),
        );

        relay_a_claude_code_run(&mut super::keep_and_send(&writer));

        let replay = replayed(&runs, "run-9-000000000-8");
        let mut direct = Vec::new();
        relay_a_claude_code_run(&mut |frame| {
            direct.push(serde_json::to_string(&frame).expect("serializes"));
            true
        });
        assert_eq!(replay, direct);
        assert!(runs.summary().expect("kept").ended);
    }

    /// S13: the run is kept only once the launch has started (a launch
    /// refused at any earlier step returns before it and leaves the
    /// previous run kept), and before the forwarder that sends its frames.
    #[test]
    fn a_run_is_kept_only_after_its_launch_started_and_before_its_forwarder() {
        // A Windows checkout may end its lines with `\r\n`.
        let source = include_str!("commands.rs").replace("\r\n", "\n");
        let start = source
            .find("async fn spawn_adapter_harness(")
            .expect("the adapter launch");
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").expect("its end")];
        let subscribed = body
            .find("supervisor.subscribe(")
            .expect("the subscribe step");
        let kept = body.find("keep_run(").expect("the kept run");
        let forwarded = body.find("forward_adapter_output(").expect("the forwarder");
        assert!(subscribed < kept && kept < forwarded);
        assert_eq!(body.matches("keep_run(").count(), 1);
        assert_eq!(
            body[kept..].matches('?').count(),
            0,
            "nothing can refuse after it"
        );
    }

    /// S14: the two commands' answers and the typed refusal, as JSON.
    #[test]
    fn the_kept_run_commands_answer_their_wire_shapes() {
        let runs = crate::kept_run::KeptRuns::default();
        assert_eq!(super::kept_run_dto(&runs), None);
        let (_, sink) = json_sink();
        let refused =
            super::attach_kept_run(&runs, "run-9-000000000-9", sink).expect_err("nothing is kept");
        assert_eq!(
            serde_json::to_value(&refused).expect("serializes"),
            serde_json::json!({
                "code": "run-not-kept",
                "message": "no kept run has that id; a newer launch may have replaced it"
            })
        );
        let writer = runs.begin(kept_info("run-9-000000000-9"), Box::new(|_| true));
        for seq in 0..=crate::kept_run::MAX_KEPT_FRAMES as u64 {
            writer.push(HarnessFrame::event_dto(
                ProcessIdDto(7),
                seq,
                u64::from(seq == 0) * 3,
                crate::ipc::dto::AdapterEventDto::Diagnostic {
                    text: "d".to_string(),
                },
            ));
        }

        assert_eq!(
            serde_json::to_value(super::kept_run_dto(&runs)).expect("serializes"),
            serde_json::json!({
                "id": 7, "runId": "run-9-000000000-9", "adapterId": "claude-code",
                "prompt": "say hi", "ended": false, "kept": 2000,
                "evictedFrames": 1, "evictedDrops": 3
            })
        );
        let (_, sink) = json_sink();
        let attached = super::attach_kept_run(&runs, "run-9-000000000-9", sink).expect("kept");
        let answer = serde_json::to_value(attached).expect("serializes");
        assert_eq!(answer["frames"].as_array().map(Vec::len), Some(2000));
        assert_eq!(
            answer["frames"][0],
            serde_json::json!({"stream": "event", "body": {
                "id": 7, "seq": 1, "droppedBefore": 0,
                "kind": "diagnostic", "payload": {"text": "d"}
            }})
        );
        assert_eq!(
            (&answer["evictedFrames"], &answer["evictedDrops"]),
            (&serde_json::json!(1), &serde_json::json!(3))
        );
    }
}
