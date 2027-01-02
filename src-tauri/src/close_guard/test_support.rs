//! What the close path's tests share: a scripted set of runs, and the log
//! lines of a piece of work.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use omnifrons_app::{ProcessId, ProcessTerminalState, SupervisorError};

use super::{Live, SupervisedRuns};

pub(crate) const fn running(n: usize) -> Live {
    Live {
        running: n,
        starting: 0,
    }
}

/// A scripted set of runs: what each stop answers (`None`: the stop
/// fails and the child keeps running), launches that land while
/// stopping, a child that appears while the logs drain, whether the
/// logs end, and what was called, in order.
#[derive(Clone, Default)]
pub(crate) struct Fake(Arc<Mutex<FakeState>>);

#[derive(Default)]
pub(crate) struct FakeState {
    pub(crate) running: Vec<(u32, Option<ProcessTerminalState>)>,
    /// Children a launch in flight starts after this many polls.
    pub(crate) landing: Vec<(usize, u32, Option<ProcessTerminalState>)>,
    pub(crate) on_logs: Option<(u32, Option<ProcessTerminalState>)>,
    pub(crate) polls: usize,
    pub(crate) stop_hangs: bool,
    pub(crate) logs_end: bool,
    pub(crate) calls: Vec<String>,
}

impl Fake {
    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().expect("fake")
    }
    pub(crate) fn with_runs(runs: &[(u32, Option<ProcessTerminalState>)]) -> Self {
        let fake = Self::default();
        fake.state().running = runs.to_vec();
        fake.state().logs_end = true;
        fake
    }
    /// Whether the last gate call shut it. Only the runtime tests read it,
    /// and they do not run on Windows (`close_guard::tests::runtime`).
    #[cfg(not(windows))]
    pub(crate) fn gate_shut(&self) -> bool {
        self.state()
            .calls
            .iter()
            .rev()
            .find(|call| call.starts_with("gate "))
            .is_some_and(|call| call == "gate shut")
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }
}

impl SupervisedRuns for Fake {
    fn close_gate(&self) -> Live {
        let mut state = self.state();
        state.calls.push("gate shut".into());
        Live {
            running: state.running.len(),
            starting: state.landing.len(),
        }
    }
    fn open_gate(&self) {
        let mut state = self.state();
        state.calls.push("gate open".into());
    }
    fn running(&self) -> Vec<ProcessId> {
        self.state()
            .running
            .iter()
            .map(|(pid, _)| ProcessId(*pid))
            .collect()
    }
    fn stop(
        &self,
        id: ProcessId,
        _deadline: Duration,
    ) -> Result<ProcessTerminalState, SupervisorError> {
        if self.state().stop_hangs {
            std::thread::sleep(Duration::from_secs(5));
        }
        let mut state = self.state();
        state.calls.push(format!("stop {}", id.0));
        let at = state
            .running
            .iter()
            .position(|(pid, _)| *pid == id.0)
            .ok_or(SupervisorError::UnknownProcess)?;
        match state.running[at].1 {
            Some(end) => {
                state.running.remove(at);
                Ok(end)
            }
            None => Err(SupervisorError::UnknownProcess),
        }
    }
    fn launching(&self) -> usize {
        let mut state = self.state();
        state.polls += 1;
        let polls = state.polls;
        let (landed, waiting): (Vec<_>, Vec<_>) = state
            .landing
            .drain(..)
            .partition(|(after, ..)| *after < polls);
        state.landing = waiting;
        for (_, pid, end) in landed {
            state.running.push((pid, end));
        }
        state.landing.len()
    }
    fn wait_logged(&self, _timeout: Duration) -> bool {
        let mut state = self.state();
        state.calls.push("logs".into());
        if let Some(child) = state.on_logs.take() {
            state.running.push(child);
        }
        state.logs_end
    }
    fn shut_down(&self) {
        self.state().calls.push("shutdown".into());
    }
}

pub(crate) const BUDGET: Duration = Duration::from_secs(2);
pub(crate) const KILLED: Option<ProcessTerminalState> = Some(ProcessTerminalState::Killed);

/// The log lines of `attempt`, run on this thread. As in
/// `lock_recovery`'s tests, a thread-scoped subscriber can miss events
/// while another test rebuilds the call sites' interest, so an attempt
/// that captured nothing runs again, up to three attempts.
pub(crate) fn logged(attempt: impl Fn()) -> String {
    logged_where(attempt, |lines| !lines.is_empty())
}

/// [`logged`], running again, up to three attempts in all, while `done`
/// does not hold of what was captured: the same race can drop some events
/// of an attempt, not only all of them.
pub(crate) fn logged_where(attempt: impl Fn(), done: impl Fn(&str) -> bool) -> String {
    let mut lines = String::new();
    for _ in 0..3 {
        lines = logged_once(&attempt);
        if done(&lines) {
            break;
        }
    }
    lines
}

fn logged_once(work: &impl Fn()) -> String {
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lines").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        // Another test's thread may have cached these call sites as
        // disabled before this subscriber existed.
        tracing::callsite::rebuild_interest_cache();
        work();
    });
    String::from_utf8(lines.0.lock().expect("lines").clone()).expect("utf-8")
}

/// The launch gate of a real run tracker, with one run always live: what
/// the gate tests read under the decision lock.
#[derive(Clone, Default)]
pub(crate) struct TrackerGate(pub(crate) crate::adapter_state::RunTracker);

impl SupervisedRuns for TrackerGate {
    fn close_gate(&self) -> Live {
        let (starting, _) = self.0.shut_gate(|| 0);
        Live {
            running: 1,
            starting,
        }
    }
    #[cfg(unix)]
    fn shut_gate(&self) {
        self.0.shut_gate(|| 0);
    }
    fn open_gate(&self) {
        self.0.open_gate();
    }
    fn running(&self) -> Vec<ProcessId> {
        Vec::new()
    }
    fn stop(&self, _: ProcessId, _: Duration) -> Result<ProcessTerminalState, SupervisorError> {
        Err(SupervisorError::UnknownProcess)
    }
    fn launching(&self) -> usize {
        0
    }
    fn wait_logged(&self, _: Duration) -> bool {
        true
    }
    fn shut_down(&self) {}
}

/// No screen: nothing is shown.
pub(crate) struct NoScreen;

impl super::Presenter<tauri::Wry> for NoScreen {
    fn show(
        &self,
        _: &tauri::AppHandle<tauri::Wry>,
        _: &super::DialogText,
        _: Box<dyn FnOnce(bool) + Send>,
    ) {
    }
    fn present(&self, _: &tauri::AppHandle<tauri::Wry>, _: &super::DialogText) -> bool {
        true
    }
}
