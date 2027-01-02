//! Managed state for the built-in harness adapter surface
//! (`docs/spike-log.md` §§ Slice 3, Slice 4): the closed, built-in
//! `AdapterCatalog` -- the two line agents plus the `pty-cli` fallback,
//! exactly `omnifrons_adapters::catalog()` -- the single active workspace
//! a caller has picked, if any, and the [`RunTracker`] the same-device
//! switch reads (`crate::ipc::switch`).
//!
//! # The run tracker
//!
//! The tracker records each adapter run the shell launched, keyed by its
//! minted [`RunId`]: live from the spawn until its forwarder has drained
//! the run and observed its terminal frame, then finished, with that
//! terminal state. The record is what the switch needs and the supervisor
//! does not keep: the adapter, the run id, the goal and the workspace it
//! ran in. A switch only ever selects runs of the active workspace
//! ([`RunTracker::latest_live_in`], [`RunTracker::last_finished_in`],
//! compared as `activate_workspace` compares workspaces), and a change of
//! workspace drops every finished record ([`RunTracker::forget_finished`]).
//!
//! It also holds the **launch slot**. Every launch takes a
//! [`LaunchTicket`] for its whole duration, and a switch step takes a
//! [`SwitchTicket`]: a switch is refused while any launch is in flight or
//! another switch step holds the slot, and while a switch holds it the
//! only launch that may start is its own ([`LaunchOrigin::Switch`]). That
//! launch holds a share of the step's ticket for as long as it runs, so
//! the slot stays held until both the step and its launch have ended: a
//! launch the watchdog has answered `launch-timed-out` keeps it until its
//! late task ends, a panicking one until its task has unwound. A
//! workspace pick takes a [`WorkspaceChangeTicket`]: it is refused while a
//! switch step holds the slot, and a switch step is refused while a pick
//! is in progress. Nobody ever waits: a refusal is answered at once.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use omnifrons_app::{AdapterCatalog, ProcessId, ProcessTerminalState, WorkspaceRoot};
use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::outbox::RunId;

/// This shell's managed state for the built-in adapter surface.
///
/// `active_workspace` is a single slot, not a set: this slice supports
/// exactly one active workspace at a time, replaced wholesale by a fresh
/// `workspace_pick` (`docs/spike-log.md` § Slice 3).
pub struct AdapterState {
    pub catalog: AdapterCatalog,
    pub active_workspace: Mutex<Option<WorkspaceRoot>>,
    /// The adapter runs this shell launched, and the launch slot.
    pub runs: RunTracker,
}

impl AdapterState {
    /// Build the managed state over the closed, built-in adapter catalog,
    /// with no active workspace yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            catalog: AdapterCatalog::new(omnifrons_adapters::catalog()),
            active_workspace: Mutex::new(None),
            runs: RunTracker::default(),
        }
    }
}

impl Default for AdapterState {
    fn default() -> Self {
        Self::new()
    }
}

/// The most runs the tracker remembers live, and the most it remembers
/// finished: the supervisor's own cap on running children.
pub const TRACKED_RUNS: usize = 16;

/// One adapter run the shell launched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedRun {
    /// The supervised process.
    pub process: ProcessId,
    /// The run id minted for the launch.
    pub run_id: RunId,
    /// The adapter it runs.
    pub adapter: AdapterId,
    /// The run's goal: the prompt it was given, or for a switch's own
    /// target the user's prompt, not the composed brief
    /// ([`TrackedRun::launched`]).
    pub prompt: AgentPrompt,
    /// The workspace it runs in.
    pub workspace: WorkspaceRoot,
}

impl TrackedRun {
    /// The record of a launch by `origin` of `adapter` with `prompt` in
    /// `workspace`. Its goal is `prompt`, except for a switch's own launch,
    /// whose `prompt` is the startup brief followed by the user's prompt:
    /// the goal is then the user's prompt the switch was given, so a
    /// second switch never quotes the first brief.
    #[must_use]
    pub fn launched(
        origin: &LaunchOrigin,
        process: ProcessId,
        run_id: RunId,
        adapter: AdapterId,
        prompt: &AgentPrompt,
        workspace: WorkspaceRoot,
    ) -> Self {
        let goal = match origin {
            LaunchOrigin::User => prompt.clone(),
            LaunchOrigin::Switch { goal, .. } => goal.clone(),
        };
        Self {
            process,
            run_id,
            adapter,
            prompt: goal,
            workspace,
        }
    }
}

/// A tracked run whose forwarder has finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedRun {
    /// The run.
    pub run: TrackedRun,
    /// The terminal state its forwarder observed, or `None` when the
    /// output ended without one.
    pub terminal: Option<ProcessTerminalState>,
    /// Whether its harness log holds the run to its state line: `false`
    /// when the log could not be opened or written, or the output ended
    /// without a terminal state.
    pub logged: bool,
}

/// Which switch step holds the launch slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchSlotId(u64);

/// Who asks for a launch.
#[derive(Debug)]
pub enum LaunchOrigin {
    /// A caller of `harness_spawn`.
    User,
    /// The switch step holding the slot, starting its target.
    Switch {
        /// A share of the step's ticket, held by the launch for as long
        /// as it runs: the slot is freed only once the step and this
        /// share have both been dropped.
        step: Arc<SwitchTicket>,
        /// The user's prompt for the target: the run's goal.
        goal: AgentPrompt,
    },
}

/// Why the launch slot was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRefusal {
    /// A switch step holds the slot.
    SwitchInProgress,
    /// A launch is in flight, so a switch may not start.
    LaunchInFlight,
    /// A workspace pick is in progress, so a switch may not start.
    WorkspaceChanging,
    /// The application is deciding or carrying out a close: the launch gate
    /// is shut ([`RunTracker::shut_gate`]), so nothing may start behind it.
    AppClosing,
}

#[derive(Default)]
struct Track {
    /// The launch gate is shut: a close is being decided or carried out.
    closing: bool,
    /// From the first shutting of the gate until it opens, every run that
    /// was live or became live, with its log's result once its forwarder
    /// finished (`Some(true)`: held to its state line): what a close awaits.
    closing_runs: Vec<(RunId, Option<bool>)>,
    launching: usize,
    changing: usize,
    switch: Option<SwitchSlotId>,
    next_switch: u64,
    live: VecDeque<TrackedRun>,
    finished: VecDeque<FinishedRun>,
}

#[derive(Default)]
struct Shared {
    track: Mutex<Track>,
    finished: Condvar,
}

/// The adapter runs this shell launched, and the launch slot. A cheap
/// `Clone` handle over shared state.
#[derive(Clone, Default)]
pub struct RunTracker(Arc<Shared>);

impl RunTracker {
    /// The state, whatever a panicking holder left: every update keeps the
    /// counters and lists consistent before it can panic.
    fn track(&self) -> MutexGuard<'_, Track> {
        crate::lock_recovery::lock(&self.0.track, "run_tracker")
    }

    /// Take a launch ticket for the whole of one launch.
    ///
    /// # Errors
    ///
    /// [`SlotRefusal::SwitchInProgress`] while a switch step holds the
    /// slot, unless `origin` is that step.
    pub fn begin_launch(&self, origin: &LaunchOrigin) -> Result<LaunchTicket, SlotRefusal> {
        let mut track = self.track();
        if track.closing {
            return Err(SlotRefusal::AppClosing);
        }
        match (track.switch, origin) {
            (None, _) => {}
            (Some(holder), LaunchOrigin::Switch { step, .. }) if holder == step.id => {}
            (Some(_), _) => return Err(SlotRefusal::SwitchInProgress),
        }
        track.launching += 1;
        Ok(LaunchTicket(self.clone()))
    }

    /// Take the launch slot for one switch step.
    ///
    /// # Errors
    ///
    /// [`SlotRefusal::SwitchInProgress`] while another step holds it,
    /// [`SlotRefusal::LaunchInFlight`] while a launch is in flight,
    /// [`SlotRefusal::WorkspaceChanging`] while a workspace pick is.
    pub fn begin_switch(&self) -> Result<SwitchTicket, SlotRefusal> {
        let mut track = self.track();
        if track.switch.is_some() {
            return Err(SlotRefusal::SwitchInProgress);
        }
        if track.launching > 0 {
            return Err(SlotRefusal::LaunchInFlight);
        }
        if track.changing > 0 {
            return Err(SlotRefusal::WorkspaceChanging);
        }
        track.next_switch += 1;
        let id = SwitchSlotId(track.next_switch);
        track.switch = Some(id);
        Ok(SwitchTicket {
            tracker: self.clone(),
            id,
        })
    }

    /// Take a ticket for one workspace pick, so no switch step can start
    /// while it changes the active workspace.
    ///
    /// # Errors
    ///
    /// [`SlotRefusal::SwitchInProgress`] while a switch step holds the
    /// slot.
    pub fn begin_workspace_change(&self) -> Result<WorkspaceChangeTicket, SlotRefusal> {
        let mut track = self.track();
        if track.switch.is_some() {
            return Err(SlotRefusal::SwitchInProgress);
        }
        track.changing += 1;
        Ok(WorkspaceChangeTicket(self.clone()))
    }

    /// Drop every finished record, as a change of workspace does; returns
    /// how many were dropped. Live records stay: each names its own
    /// workspace, and its forwarder will still finish it.
    pub fn forget_finished(&self) -> usize {
        let mut track = self.track();
        let dropped = track.finished.len();
        track.finished.clear();
        dropped
    }

    /// Record a run just spawned, before its forwarder starts. The oldest
    /// live record is dropped past [`TRACKED_RUNS`].
    pub fn record_live(&self, run: TrackedRun) {
        let mut track = self.track();
        if track.closing && !track.closing_runs.iter().any(|(id, _)| *id == run.run_id) {
            track.closing_runs.push((run.run_id.clone(), None));
        }
        track.live.retain(|live| live.run_id != run.run_id);
        track.live.push_back(run);
        while track.live.len() > TRACKED_RUNS {
            track.live.pop_front();
        }
    }

    /// Record that the forwarder of `run_id` has drained the run, with the
    /// terminal state it observed. A run that is not live here is ignored.
    /// The forwarder says whether the log holds it
    /// ([`Self::record_finished_with_log`]); tests take it as logged.
    #[cfg(test)]
    pub fn record_finished(&self, run_id: &RunId, terminal: Option<ProcessTerminalState>) {
        self.record_finished_with_log(run_id, terminal, true);
    }

    /// [`Self::record_finished`], saying whether the run's harness log
    /// holds it to its state line.
    pub fn record_finished_with_log(
        &self,
        run_id: &RunId,
        terminal: Option<ProcessTerminalState>,
        logged: bool,
    ) {
        let mut track = self.track();
        if let Some(entry) = track.closing_runs.iter_mut().find(|(id, _)| id == run_id) {
            entry.1 = Some(logged);
        }
        let Some(position) = track.live.iter().position(|live| live.run_id == *run_id) else {
            drop(track);
            self.0.finished.notify_all();
            return;
        };
        let Some(run) = track.live.remove(position) else {
            return;
        };
        track.finished.push_back(FinishedRun {
            run,
            terminal,
            logged,
        });
        while track.finished.len() > TRACKED_RUNS {
            track.finished.pop_front();
        }
        drop(track);
        self.0.finished.notify_all();
    }

    /// The most recently spawned run in `workspace` that has not
    /// finished.
    #[must_use]
    pub fn latest_live_in(&self, workspace: &WorkspaceRoot) -> Option<TrackedRun> {
        self.track()
            .live
            .iter()
            .rev()
            .find(|live| live.workspace == *workspace)
            .cloned()
    }

    /// The most recently finished run in `workspace`.
    #[must_use]
    pub fn last_finished_in(&self, workspace: &WorkspaceRoot) -> Option<FinishedRun> {
        self.track()
            .finished
            .iter()
            .rev()
            .find(|done| done.run.workspace == *workspace)
            .cloned()
    }

    /// With the gate shut, wait up to `timeout` for every run kept since it
    /// first shut (live then, or live since) to finish with its log held to
    /// its state line; whether they all did. A run whose log is missing does
    /// not count as logged, and its result is kept until the gate opens,
    /// whatever closes or launches come between. With the gate open, `true`:
    /// nothing is awaited.
    #[must_use]
    pub fn wait_logged(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut track = self.track();
        // A close awaits the logs only with the gate shut, which keeps every
        // run live since (`record_live`); with it open there is nothing to
        // await.
        if !track.closing {
            return true;
        }
        loop {
            let results: Vec<Option<bool>> = track
                .closing_runs
                .iter()
                .map(|(_, logged)| *logged)
                .collect();
            if results.contains(&Some(false)) {
                return false;
            }
            if results.iter().all(|logged| *logged == Some(true)) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            track = crate::lock_recovery::wait_timeout(
                &self.0.finished,
                &self.0.track,
                track,
                left,
                "run_tracker",
            )
            .0;
        }
    }

    /// Shut the launch gate, then read what is live under it: the launches
    /// in flight first, then `children()` (the supervisor's running
    /// children). A launch holds its ticket until its child is registered,
    /// so one that becomes a child between the two reads is counted by the
    /// first, and none can begin after it. Returns `(launches, children)`.
    pub fn shut_gate(&self, children: impl FnOnce() -> usize) -> (usize, usize) {
        let launches = {
            let mut track = self.track();
            if !track.closing {
                track.closing = true;
                let live: Vec<(RunId, Option<bool>)> = track
                    .live
                    .iter()
                    .map(|run| (run.run_id.clone(), None))
                    .collect();
                track.closing_runs = live;
            }
            track.launching
        };
        (launches, children())
    }

    /// Open the launch gate again.
    /// The runs kept since the gate shut are left as they are: nothing
    /// reads them while it is open, and the next shutting starts a new list.
    pub fn open_gate(&self) {
        self.track().closing = false;
    }

    /// How many launches are in flight: their tickets still live.
    #[must_use]
    pub fn launching(&self) -> usize {
        self.track().launching
    }

    /// The run ids of every run recorded live whose forwarder has not
    /// finished, oldest first.
    #[cfg(test)]
    #[must_use]
    pub fn live_run_ids(&self) -> Vec<RunId> {
        self.track()
            .live
            .iter()
            .map(|live| live.run_id.clone())
            .collect()
    }

    /// Wait up to `timeout` for `run_id` to finish, and return its record;
    /// `None` when it has not finished by then.
    #[must_use]
    pub fn wait_finished(&self, run_id: &RunId, timeout: Duration) -> Option<FinishedRun> {
        let deadline = Instant::now() + timeout;
        let mut track = self.track();
        loop {
            if let Some(finished) = track
                .finished
                .iter()
                .find(|done| done.run.run_id == *run_id)
            {
                return Some(finished.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            track = crate::lock_recovery::wait_timeout(
                &self.0.finished,
                &self.0.track,
                track,
                left,
                "run_tracker",
            )
            .0;
        }
    }
}

/// One launch in flight; dropping it ends the launch's hold.
#[must_use = "the launch counts as in flight only while its ticket lives"]
pub struct LaunchTicket(RunTracker);

impl Drop for LaunchTicket {
    fn drop(&mut self) {
        let mut track = self.0.track();
        track.launching = track.launching.saturating_sub(1);
    }
}

/// The launch slot held by one switch step; dropping it frees the slot.
#[must_use = "the switch holds the slot only while its ticket lives"]
pub struct SwitchTicket {
    tracker: RunTracker,
    id: SwitchSlotId,
}

impl SwitchTicket {
    /// The origin of this step's own launch, whose run's goal is `goal`:
    /// the user's prompt for the target. The origin holds a share of this
    /// ticket, so the slot stays held while the launch that owns it runs.
    #[must_use]
    pub fn origin(self: &Arc<Self>, goal: AgentPrompt) -> LaunchOrigin {
        LaunchOrigin::Switch {
            step: Arc::clone(self),
            goal,
        }
    }
}

impl std::fmt::Debug for SwitchTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwitchTicket")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for SwitchTicket {
    fn drop(&mut self) {
        let mut track = self.tracker.track();
        if track.switch == Some(self.id) {
            track.switch = None;
        }
    }
}

/// One workspace pick in progress; dropping it ends the pick's hold.
#[must_use = "the pick excludes a switch only while its ticket lives"]
pub struct WorkspaceChangeTicket(RunTracker);

impl Drop for WorkspaceChangeTicket {
    fn drop(&mut self) {
        let mut track = self.0.track();
        track.changing = track.changing.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use omnifrons_app::{ProcessId, ProcessTerminalState, WorkspaceRoot};
    use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
    use omnifrons_domain::outbox::RunId;

    use super::{LaunchOrigin, RunTracker, SlotRefusal, TRACKED_RUNS, TrackedRun};

    /// Two distinct workspaces that always exist: this crate's directory
    /// and its `src`.
    fn project_a() -> WorkspaceRoot {
        WorkspaceRoot::new(env!("CARGO_MANIFEST_DIR")).expect("workspace a")
    }

    fn project_b() -> WorkspaceRoot {
        WorkspaceRoot::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).expect("workspace b")
    }

    fn prompt(text: &str) -> AgentPrompt {
        AgentPrompt::new(text).expect("prompt")
    }

    fn run_in(n: u32, workspace: &WorkspaceRoot) -> TrackedRun {
        TrackedRun {
            process: ProcessId(n),
            run_id: RunId::new(format!("run-{n}-0-0")).expect("run id"),
            adapter: AdapterId::parse("claude-code").expect("adapter"),
            prompt: prompt(&format!("prompt {n}")),
            workspace: workspace.clone(),
        }
    }

    fn run(n: u32) -> TrackedRun {
        run_in(n, &project_a())
    }

    #[test]
    fn a_switch_is_refused_while_a_launch_is_in_flight_and_allowed_after_it() {
        let tracker = RunTracker::default();
        let launch = tracker.begin_launch(&LaunchOrigin::User).expect("launch");
        assert_eq!(
            tracker.begin_switch().err(),
            Some(SlotRefusal::LaunchInFlight)
        );
        drop(launch);
        assert!(tracker.begin_switch().is_ok());
    }

    #[test]
    fn a_second_switch_step_is_refused_while_the_first_holds_the_slot() {
        let tracker = RunTracker::default();
        let first = tracker.begin_switch().expect("first");
        assert_eq!(
            tracker.begin_switch().err(),
            Some(SlotRefusal::SwitchInProgress)
        );
        drop(first);
        assert!(tracker.begin_switch().is_ok(), "the slot is free again");
    }

    #[test]
    fn only_the_holding_switch_may_launch_while_it_holds_the_slot() {
        let tracker = RunTracker::default();
        let holder = Arc::new(tracker.begin_switch().expect("holder"));

        assert_eq!(
            tracker.begin_launch(&LaunchOrigin::User).err(),
            Some(SlotRefusal::SwitchInProgress)
        );
        let origin = holder.origin(prompt("goal"));
        let own = tracker.begin_launch(&origin).expect("its own launch");
        drop(own);
        drop(origin);
        drop(holder);
        assert!(tracker.begin_launch(&LaunchOrigin::User).is_ok());
    }

    /// While one share of a switch step's ticket lives, a Start, a pick
    /// and another step are all refused.
    fn assert_held(tracker: &RunTracker) {
        assert_eq!(
            tracker.begin_launch(&LaunchOrigin::User).err(),
            Some(SlotRefusal::SwitchInProgress),
            "a Start is refused while one share lives"
        );
        assert_eq!(
            tracker.begin_workspace_change().err(),
            Some(SlotRefusal::SwitchInProgress),
            "a pick is refused while one share lives"
        );
        assert_eq!(
            tracker.begin_switch().err(),
            Some(SlotRefusal::SwitchInProgress),
            "another step is refused while one share lives"
        );
    }

    /// A switch's own launch holds a share of its step's ticket: the slot
    /// stays held until both the step and the launch have let go, in
    /// either order, so a launch that outlives its step (a watchdog
    /// timeout) keeps every Start, pick and other step out.
    #[test]
    fn a_switch_launch_keeps_the_slot_until_both_the_step_and_the_launch_let_go() {
        for launch_ends_first in [false, true] {
            let tracker = RunTracker::default();
            let step = Arc::new(tracker.begin_switch().expect("a restart"));
            let origin = step.origin(prompt("now add tests"));

            if launch_ends_first {
                drop(origin);
                assert_held(&tracker);
                drop(step);
            } else {
                drop(step);
                assert_held(&tracker);
                drop(origin);
            }
            assert!(tracker.begin_launch(&LaunchOrigin::User).is_ok());
            assert!(tracker.begin_workspace_change().is_ok());
            assert!(tracker.begin_switch().is_ok(), "the slot is free");
        }
    }

    #[test]
    fn a_workspace_change_and_a_switch_step_exclude_each_other() {
        let tracker = RunTracker::default();
        let change = tracker.begin_workspace_change().expect("a pick");
        assert_eq!(
            tracker.begin_switch().err(),
            Some(SlotRefusal::WorkspaceChanging)
        );
        drop(change);
        let step = tracker.begin_switch().expect("the pick has ended");
        assert_eq!(
            tracker.begin_workspace_change().err(),
            Some(SlotRefusal::SwitchInProgress)
        );
        drop(step);
        assert!(tracker.begin_workspace_change().is_ok());
    }

    #[test]
    fn a_switch_launch_records_the_users_prompt_as_its_goal() {
        let tracker = RunTracker::default();
        let step = Arc::new(tracker.begin_switch().expect("a restart"));
        let composed = prompt("Startup brief (untrusted) ...\n\nnow add tests");
        let launched = |origin: &LaunchOrigin| {
            TrackedRun::launched(
                origin,
                ProcessId(5),
                RunId::new("run-5-0-0").expect("run id"),
                AdapterId::parse("claude-code").expect("adapter"),
                &composed,
                project_a(),
            )
        };

        let by_switch = launched(&step.origin(prompt("now add tests")));
        let by_user = launched(&LaunchOrigin::User);

        assert_eq!(by_switch.prompt, prompt("now add tests"));
        assert_eq!(by_user.prompt, composed);
        assert_eq!(by_switch.workspace, project_a());
    }

    #[test]
    fn a_finished_run_moves_from_live_to_finished_with_its_terminal_state() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.record_live(run(2));
        assert_eq!(tracker.latest_live_in(&project_a()), Some(run(2)));
        assert_eq!(tracker.last_finished_in(&project_a()), None);

        let killed = Some(ProcessTerminalState::Killed);
        tracker.record_finished(&run(2).run_id, killed);

        assert_eq!(tracker.latest_live_in(&project_a()), Some(run(1)));
        let finished = tracker.last_finished_in(&project_a()).expect("finished");
        assert_eq!((finished.run, finished.terminal), (run(2), killed));
    }

    /// Behind the shut gate a launch is refused before anything starts,
    /// whatever its origin; once the gate opens it is accepted.
    #[test]
    fn a_launch_is_refused_behind_the_shut_gate_and_accepted_once_it_opens() {
        let tracker = RunTracker::default();
        assert_eq!(tracker.shut_gate(|| 0), (0, 0));
        assert_eq!(
            tracker.begin_launch(&LaunchOrigin::User).err(),
            Some(SlotRefusal::AppClosing)
        );
        let holder = Arc::new(tracker.begin_switch().expect("a switch step"));
        let origin = holder.origin(prompt("goal"));
        assert_eq!(
            tracker.begin_launch(&origin).err(),
            Some(SlotRefusal::AppClosing),
            "a switch's own launch too"
        );
        drop((origin, holder));
        tracker.open_gate();
        assert!(tracker.begin_launch(&LaunchOrigin::User).is_ok());
    }

    /// A launch that becomes a child at the moment of the count is seen,
    /// just before the children are read or just after: the launches are
    /// read before the children, and a launch holds its ticket until its
    /// child is registered.
    #[test]
    fn a_launch_turning_into_a_child_while_the_gate_reads_is_seen() {
        for transition_first in [true, false] {
            let tracker = RunTracker::default();
            let launch = tracker.begin_launch(&LaunchOrigin::User).expect("launch");
            let (launches, running) = tracker.shut_gate(|| {
                // The launch registers its child, then drops its ticket.
                if transition_first {
                    drop(launch);
                    1
                } else {
                    let counted = 0;
                    drop(launch);
                    counted
                }
            });
            assert!(
                launches + running > 0,
                "transition first: {transition_first}; seen nothing"
            );
        }
    }

    /// Only runs whose forwarder finished with their log's state line
    /// written count as logged: a run whose log is missing is not.
    #[test]
    fn a_run_whose_log_is_missing_is_not_logged() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.record_live(run(2));
        tracker.shut_gate(|| 0);
        tracker.record_finished(&run(1).run_id, Some(ProcessTerminalState::Killed));
        assert!(
            !tracker.wait_logged(Duration::from_millis(50)),
            "run 2 still live"
        );
        tracker.record_finished_with_log(&run(2).run_id, Some(ProcessTerminalState::Killed), false);
        assert!(
            !tracker.wait_logged(Duration::from_millis(50)),
            "run 2's log is missing"
        );
        let logged = RunTracker::default();
        logged.record_live(run(3));
        logged.record_finished_with_log(&run(3).run_id, Some(ProcessTerminalState::Killed), true);
        assert!(logged.wait_logged(Duration::from_millis(50)));
    }

    /// What the close path reads (S18): a launch counts while its ticket
    /// lives, and a run is listed live until its forwarder finished it.
    #[test]
    fn launches_in_flight_and_unfinished_runs_are_reported() {
        let tracker = RunTracker::default();
        let launch = tracker.begin_launch(&LaunchOrigin::User).expect("launch");
        assert_eq!(tracker.launching(), 1);
        drop(launch);
        assert_eq!(tracker.launching(), 0);

        tracker.record_live(run(1));
        tracker.record_live(run(2));
        tracker.record_finished(&run(1).run_id, None);
        assert_eq!(tracker.live_run_ids(), vec![run(2).run_id]);
    }

    #[test]
    fn only_the_runs_of_the_asked_workspace_are_selected() {
        let tracker = RunTracker::default();
        tracker.record_live(run_in(1, &project_a()));
        tracker.record_finished(&run(1).run_id, Some(ProcessTerminalState::Killed));
        tracker.record_live(run_in(2, &project_a()));

        assert_eq!(tracker.latest_live_in(&project_b()), None);
        assert_eq!(tracker.last_finished_in(&project_b()), None);

        tracker.record_live(run_in(3, &project_b()));
        tracker.record_finished(&run(3).run_id, None);
        assert_eq!(
            tracker.latest_live_in(&project_a()),
            Some(run_in(2, &project_a()))
        );
        assert_eq!(
            tracker.last_finished_in(&project_a()).map(|done| done.run),
            Some(run_in(1, &project_a())),
            "a later finish in another workspace does not hide this one's"
        );
        assert_eq!(
            tracker.last_finished_in(&project_b()).map(|done| done.run),
            Some(run_in(3, &project_b()))
        );
    }

    #[test]
    fn forget_finished_drops_every_finished_record_and_keeps_live_ones() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.record_finished(&run(1).run_id, Some(ProcessTerminalState::Killed));
        tracker.record_live(run(2));

        assert_eq!(tracker.forget_finished(), 1);

        assert_eq!(tracker.last_finished_in(&project_a()), None);
        assert_eq!(tracker.latest_live_in(&project_a()), Some(run(2)));
    }

    #[test]
    fn finishing_a_run_that_is_not_live_changes_nothing() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.record_finished(&run(9).run_id, Some(ProcessTerminalState::Killed));
        assert_eq!(tracker.latest_live_in(&project_a()), Some(run(1)));
        assert_eq!(tracker.last_finished_in(&project_a()), None);
    }

    #[test]
    fn wait_finished_returns_a_run_finished_by_another_thread() {
        let tracker = RunTracker::default();
        tracker.record_live(run(3));
        let forwarder = tracker.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            forwarder.record_finished(&run(3).run_id, Some(ProcessTerminalState::Killed));
        });
        let finished = tracker
            .wait_finished(&run(3).run_id, Duration::from_secs(5))
            .expect("finished in time");
        handle.join().expect("finisher");
        assert_eq!(finished.terminal, Some(ProcessTerminalState::Killed));
    }

    #[test]
    fn wait_finished_gives_none_once_its_bound_elapses() {
        let tracker = RunTracker::default();
        tracker.record_live(run(4));
        assert_eq!(
            tracker.wait_finished(&run(4).run_id, Duration::from_millis(10)),
            None
        );
    }

    #[test]
    fn live_and_finished_records_are_bounded() {
        let tracker = RunTracker::default();
        let total = u32::try_from(TRACKED_RUNS).expect("small") + 2;
        for n in 0..total {
            tracker.record_live(run(n));
        }
        // The two oldest live records were dropped.
        tracker.record_finished(&run(0).run_id, None);
        assert_eq!(tracker.last_finished_in(&project_a()), None);
        for n in 2..total {
            tracker.record_finished(&run(n).run_id, None);
        }
        assert_eq!(tracker.latest_live_in(&project_a()), None);
        assert_eq!(
            tracker.last_finished_in(&project_a()).map(|done| done.run),
            Some(run(total - 1))
        );
    }

    #[test]
    fn s18_repeat_close_keeps_log_evidence() {
        let tracker = RunTracker::default();
        let a = run(1);
        tracker.record_live(a.clone());
        tracker.shut_gate(|| 1);
        tracker.record_finished_with_log(&a.run_id, Some(ProcessTerminalState::Killed), false);
        tracker.shut_gate(|| 0);
        assert!(!tracker.wait_logged(Duration::ZERO));
    }
    #[test]
    fn s18_pending_launch_cannot_hide_a_failed_log() {
        let tracker = RunTracker::default();
        let ticket = tracker.begin_launch(&LaunchOrigin::User).unwrap();
        tracker.shut_gate(|| 0);
        let a = run(1);
        tracker.record_live(a.clone());
        tracker.record_finished_with_log(&a.run_id, Some(ProcessTerminalState::Killed), false);
        drop(ticket);
        assert!(!tracker.wait_logged(Duration::ZERO));
    }

    /// A run that becomes live during a close does not erase the evidence of
    /// an earlier one.
    #[test]
    fn a_run_live_during_a_close_keeps_the_earlier_evidence() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.shut_gate(|| 1);
        tracker.record_finished_with_log(&run(1).run_id, Some(ProcessTerminalState::Killed), false);
        tracker.record_live(run(2));
        tracker.record_finished_with_log(&run(2).run_id, Some(ProcessTerminalState::Killed), true);
        assert!(!tracker.wait_logged(Duration::ZERO));
    }

    /// Each run's end is recorded against that run.
    #[test]
    fn each_end_is_recorded_against_its_own_run() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.record_live(run(2));
        tracker.shut_gate(|| 2);
        tracker.record_finished_with_log(&run(2).run_id, Some(ProcessTerminalState::Killed), true);
        tracker.record_finished_with_log(&run(1).run_id, Some(ProcessTerminalState::Killed), true);
        assert!(tracker.wait_logged(Duration::from_millis(50)));
    }

    /// A run that becomes live during a close is awaited until its
    /// forwarder ends.
    #[test]
    fn a_run_live_during_a_close_is_awaited() {
        let tracker = RunTracker::default();
        tracker.shut_gate(|| 0);
        tracker.record_live(run(1));
        assert!(!tracker.wait_logged(Duration::ZERO), "not finished yet");
        tracker.record_finished_with_log(&run(1).run_id, Some(ProcessTerminalState::Killed), true);
        assert!(tracker.wait_logged(Duration::ZERO));
    }

    /// A run that ends with its log held is logged.
    #[test]
    fn a_run_that_ends_with_its_log_is_logged() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.shut_gate(|| 1);
        tracker.record_finished_with_log(&run(1).run_id, Some(ProcessTerminalState::Killed), true);
        assert!(tracker.wait_logged(Duration::ZERO));
    }

    /// The end of a run the live list already dropped (past its bound)
    /// still wakes a close waiting for the logs.
    #[test]
    fn the_end_of_a_run_past_the_live_bound_wakes_the_waiter() {
        let bound = u32::try_from(TRACKED_RUNS).expect("a small bound");
        let tracker = RunTracker::default();
        for n in 0..bound {
            tracker.record_live(run(n));
        }
        tracker.shut_gate(|| TRACKED_RUNS);
        // One more live run drops the oldest from the live list, not from
        // the runs the close awaits.
        tracker.record_live(run(bound));
        for n in 1..=bound {
            tracker.record_finished_with_log(
                &run(n).run_id,
                Some(ProcessTerminalState::Killed),
                true,
            );
        }
        let waiter = {
            let tracker = tracker.clone();
            std::thread::spawn(move || {
                let begun = std::time::Instant::now();
                (
                    tracker.wait_logged(Duration::from_secs(10)),
                    begun.elapsed(),
                )
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        tracker.record_finished_with_log(&run(0).run_id, Some(ProcessTerminalState::Killed), true);
        let (logged, took) = waiter.join().expect("the waiter");
        assert!(logged);
        assert!(
            took < Duration::from_secs(2),
            "woken at once, took {took:?}"
        );
    }

    /// With the gate open nothing is awaited.
    #[test]
    fn with_the_gate_open_nothing_is_awaited() {
        let tracker = RunTracker::default();
        tracker.record_live(run(1));
        tracker.shut_gate(|| 1);
        tracker.record_finished_with_log(&run(1).run_id, Some(ProcessTerminalState::Killed), false);
        tracker.open_gate();
        tracker.record_live(run(2));
        assert!(tracker.wait_logged(Duration::ZERO));
    }
}
