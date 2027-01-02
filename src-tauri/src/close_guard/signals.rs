//! SIGTERM, SIGHUP and SIGINT on Unix (S18): each ends the application in
//! order, without asking.

use std::sync::Arc;

use tauri::Runtime;
use tokio::signal::unix::SignalKind;

use super::stop::{EXIT_STOP_BUDGET, end_runs};
use super::{CloseGuard, Step, SupervisedRuns};

/// The signals that end the app in order, with their numbers.
fn handled_signals() -> [(SignalKind, i32); 3] {
    [
        (SignalKind::terminate(), 15),
        (SignalKind::hangup(), 1),
        (SignalKind::interrupt(), 2),
    ]
}

/// The mask of signals a process ignores, from the `SigIgn:` line of its
/// `/proc/<pid>/status` (bit n-1 is signal n); 0 when there is none.
fn ignored_mask(status: &str) -> u64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .unwrap_or(0)
}

/// The handled signals not in `ignored`: a signal ignored when the
/// application started (nohup, a background job) is left ignored.
fn signals_to_watch(ignored: u64) -> Vec<(SignalKind, i32)> {
    handled_signals()
        .into_iter()
        .filter(|(_, number)| ignored & (1 << (number - 1)) == 0)
        .collect()
}

/// The signals this process ignored when it started: read on Linux, where
/// the handlers are not yet registered; elsewhere none is taken as ignored.
fn ignored_at_start() -> u64 {
    if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/self/status").map_or(0, |status| ignored_mask(&status))
    } else {
        0
    }
}

impl<R: Runtime> CloseGuard<R> {
    /// Catch SIGTERM, SIGHUP and SIGINT on the app's async runtime, except
    /// one ignored when the application started (Linux). The first ends
    /// the app in order, without asking and over any open dialog: on its
    /// own thread the live runs are stopped as a user's Stop does, for at
    /// most [`EXIT_STOP_BUDGET`], then the supervisor shuts down, then
    /// `std::process::exit` with [`signal_exit_status`]. While that runs a
    /// second SIGINT cuts the stop short, shuts the supervisor down at once
    /// and exits: each child's process group is killed, and every
    /// descendant a census walk proved, detached or reparented ones
    /// included, is killed by its identity; one no walk ever sighted is
    /// not reached. Any other signal is ignored.
    /// Registered synchronously, so a signal after this returns is handled;
    /// one before it still ends the app at once, as it always did. A child
    /// does not inherit the catching: `exec` resets a caught signal to its
    /// default (`tests/child_signals.rs`).
    pub(crate) fn watch_signals<S: SupervisedRuns>(
        &self,
        runs: impl Fn() -> Option<S> + Send + Sync + 'static,
    ) {
        let runs = Arc::new(runs);
        let runtime = tauri::async_runtime::handle();
        let _context = runtime.inner().enter();
        for (kind, number) in signals_to_watch(ignored_at_start()) {
            let mut stream = match tokio::signal::unix::signal(kind) {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::error!(
                        %error,
                        signal = number,
                        "could not handle a signal; it ends the app without stopping its children"
                    );
                    continue;
                }
            };
            let (guard, runs) = (self.clone(), Arc::clone(&runs));
            runtime.spawn(async move {
                while stream.recv().await.is_some() {
                    guard.on_signal(number, &*runs);
                }
            });
        }
    }

    /// The decision for signal `number`, and for the first, the launch gate
    /// shut, in one step under the decision lock, as a close shuts it
    /// ([`CloseGuard::request`]). The gate is shut without reading what is
    /// live ([`SupervisedRuns::shut_gate`]), so no signal waits on a
    /// supervisor table here.
    fn signal_step<S: SupervisedRuns>(&self, number: i32, runs: Option<&S>) -> Step {
        let mut decision = self
            .decision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let step = decision.signalled(number == 2);
        if step == Step::ShutDown
            && let Some(runs) = runs
        {
            runs.shut_gate();
        }
        step
    }

    /// One signal, as [`super::Decision::signalled`] decides. The stop and the
    /// shutdown start before anything is logged.
    fn on_signal<S: SupervisedRuns>(&self, number: i32, runs: &impl Fn() -> Option<S>) {
        let status = signal_exit_status(number);
        let runs = runs();
        let cut_short = match self.signal_step(number, runs.as_ref()) {
            Step::ShutDown => false,
            Step::ShutDownNow => true,
            _ => return,
        };
        let end_and_exit = move || {
            match runs {
                // The supervisor's shutdown refuses new forks by itself and
                // is bounded; one already under way is waited for.
                Some(runs) if cut_short => runs.shut_down(),
                Some(runs) => end_runs(&runs, EXIT_STOP_BUDGET),
                None => {}
            }
            std::process::exit(status);
        };
        if let Err(error) = std::thread::Builder::new()
            .name("omnifrons-signal-exit".to_string())
            .spawn(end_and_exit)
        {
            tracing::error!(%error, "could not start the shutdown on its own thread; exiting");
            std::process::exit(status);
        }
        tracing::warn!(
            signal = number,
            cut_short,
            "signal; stopping the runs and shutting the supervisor down, then exiting"
        );
    }
}

/// The exit status after the shutdown a signal started: the shells'
/// convention, 128 plus the signal number (143 for SIGTERM).
pub(crate) const fn signal_exit_status(signal: i32) -> i32 {
    128 + signal
}

#[cfg(test)]
mod tests {
    /// The launch gate is shut under the decision lock, without reading the
    /// supervisor's tables, and only a second SIGINT cuts the shutdown
    /// short.
    #[test]
    fn a_signal_shuts_the_gate_under_the_decision_lock_without_reading_the_tables() {
        use crate::close_guard::test_support::NoScreen;
        use crate::close_guard::{CloseGuard, Live, Step, SupervisedRuns};
        use omnifrons_app::{ProcessId, ProcessTerminalState, SupervisorError};
        use std::time::Duration;

        /// Fails the test if it reads the tables, or shuts the gate with
        /// the decision lock free.
        #[derive(Clone)]
        struct Probe(CloseGuard<tauri::Wry>);
        impl SupervisedRuns for Probe {
            fn close_gate(&self) -> Live {
                panic!("a signal read the supervisor's tables");
            }
            fn shut_gate(&self) {
                assert!(
                    self.0.decision.try_lock().is_err(),
                    "the decision lock is free"
                );
            }
            fn open_gate(&self) {}
            fn running(&self) -> Vec<ProcessId> {
                Vec::new()
            }
            fn stop(
                &self,
                _: ProcessId,
                _: Duration,
            ) -> Result<ProcessTerminalState, SupervisorError> {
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
        let guard = CloseGuard::<tauri::Wry>::with_presenter(std::sync::Arc::new(NoScreen));
        let probe = Probe(guard.clone());
        assert_eq!(guard.signal_step(1, Some(&probe)), Step::ShutDown);
        assert_eq!(guard.signal_step(2, Some(&probe)), Step::ShutDownNow);
    }

    /// S18: a signal shuts the launch gate in the same decision step that
    /// publishes it, as a close does: no launch is admitted once the
    /// decision says the app is ending, and the step reads no supervisor
    /// table.
    #[test]
    fn a_signal_shuts_the_gate_in_the_step_that_decides_it() {
        use crate::adapter_state::LaunchOrigin;
        use crate::close_guard::test_support::{NoScreen, TrackerGate};
        use crate::close_guard::{CloseGuard, Step};
        let guard = CloseGuard::<tauri::Wry>::with_presenter(std::sync::Arc::new(NoScreen));
        let gate = TrackerGate::default();
        assert_eq!(guard.signal_step(15, Some(&gate)), Step::ShutDown);
        let _decided = guard.decision.lock().expect("decision");
        assert!(
            gate.0.begin_launch(&LaunchOrigin::User).is_err(),
            "admitted a launch after the signal was decided"
        );
    }

    /// SIGTERM, SIGHUP and SIGINT are the signals handled, each with its
    /// own number.
    #[test]
    fn sigterm_sighup_and_sigint_are_handled() {
        let handled = super::handled_signals();
        assert_eq!(handled.map(|(_, number)| number), [15, 1, 2]);
        assert!(
            handled
                .iter()
                .all(|(kind, number)| kind.as_raw_value() == *number),
            "each kind is its number"
        );
    }

    /// The exit status is the shells' convention for the signal.
    #[test]
    fn the_exit_status_is_128_plus_the_signal() {
        assert_eq!([1, 2, 15].map(super::signal_exit_status), [129, 130, 143]);
    }

    /// On Linux a signal ignored when the application started (nohup, a
    /// background job) is left ignored: read from `SigIgn`.
    #[test]
    fn a_signal_ignored_at_start_is_left_ignored() {
        let status = "Name:\tomnifrons\nSigBlk:\t0000000000000000\nSigIgn:\t0000000000001001\n";
        let ignored = super::ignored_mask(status);
        let watched: Vec<i32> = super::signals_to_watch(ignored)
            .iter()
            .map(|(_, number)| *number)
            .collect();
        assert_eq!(watched, [15, 2], "SIGHUP was ignored at start");
        assert_eq!(
            super::signals_to_watch(0)
                .iter()
                .map(|(_, number)| *number)
                .collect::<Vec<_>>(),
            [15, 1, 2]
        );
        assert_eq!(super::ignored_mask("no such line"), 0);
    }
}

/// The real signal watcher in a process of its own: the test binary run
/// again for one ignored test, with a supervised child that leaves a
/// detached descendant, then signalled by the parent test. The parent tells
/// the child its scratch directory through a file named by its own pid.
#[cfg(all(test, target_os = "linux"))]
mod signal_process_tests {
    use crate::close_guard::{CloseGuard, DialogText, Live, Presenter, SupervisedRuns};
    use omnifrons_app::{
        ProcessId, ProcessSpec, ProcessSupervisor as _, ProcessTerminalState, SupervisorError,
    };
    use omnifrons_supervisor::TokioProcessSupervisor;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};
    use tauri::test::MockRuntime;

    const ME: &str = "close_guard::signals::signal_process_tests::signal_watcher_process";

    /// Where a parent with pid `parent` names the child's directory.
    fn pointer(parent: u32) -> PathBuf {
        std::env::temp_dir().join(format!("omnifrons-signal-watcher-{parent}"))
    }

    /// The real supervisor as the close path sees it.
    #[derive(Clone)]
    struct Real(TokioProcessSupervisor);

    impl SupervisedRuns for Real {
        fn close_gate(&self) -> Live {
            Live {
                running: self.0.live_count(),
                starting: 0,
            }
        }
        fn open_gate(&self) {}
        fn running(&self) -> Vec<ProcessId> {
            self.0.running_ids()
        }
        fn stop(
            &self,
            id: ProcessId,
            deadline: Duration,
        ) -> Result<ProcessTerminalState, SupervisorError> {
            self.0.clone().stop(id, deadline)
        }
        fn launching(&self) -> usize {
            0
        }
        fn wait_logged(&self, _timeout: Duration) -> bool {
            true
        }
        fn shut_down(&self) {
            self.0.shutdown();
        }
    }

    /// No dialog is ever shown on a signal.
    struct NoScreen;

    impl Presenter<MockRuntime> for NoScreen {
        fn show(
            &self,
            _app: &tauri::AppHandle<MockRuntime>,
            _text: &DialogText,
            _answer: Box<dyn FnOnce(bool) + Send>,
        ) {
            panic!("no dialog on a signal");
        }
        fn present(&self, _app: &tauri::AppHandle<MockRuntime>, _text: &DialogText) -> bool {
            true
        }
    }

    /// The parent's pid, from `/proc/self/stat`.
    fn parent_pid() -> u32 {
        std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')?
                    .1
                    .split_whitespace()
                    .nth(1)?
                    .parse()
                    .ok()
            })
            .unwrap_or(0)
    }

    /// The process the parent signals: a supervised run that ended by
    /// itself, with its verdict, leaving a detached `sleep 120` its census
    /// sighted, then a supervised `sh` whose `setsid` descendant leaves its
    /// process group, then the watcher, then waits. Does nothing when no
    /// parent named a directory for it.
    #[test]
    #[ignore = "run in its own process by the_signal_watcher_ends_the_app_in_order"]
    fn signal_watcher_process() {
        let Ok(dir) = std::fs::read_to_string(pointer(parent_pid())) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let mut supervisor = TokioProcessSupervisor::new();
        let finished = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args([
                "-c",
                r#"setsid sleep 120 >/dev/null 2>&1 & echo $! > "$1/finished"; sleep 0.7"#,
                "sh",
                dir.to_str().expect("utf-8"),
            ]))
            .expect("spawn");
        let begun = Instant::now();
        while !matches!(
            supervisor.observe(finished),
            Some(omnifrons_app::ProcessStatus::Terminal(_))
        ) {
            assert!(begun.elapsed() < Duration::from_secs(15), "no verdict");
            std::thread::sleep(Duration::from_millis(20));
        }
        // With a `stubborn` file the child ignores SIGTERM, as does the
        // `sleep` it becomes, so a polite stop takes its whole deadline.
        let script = r#"setsid sleep 120 & echo $! > "$1/descendant"
            [ -e "$1/stubborn" ] && trap '' TERM
            exec sleep 120"#;
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args([
                "-c",
                script,
                "sh",
                dir.to_str().expect("utf-8"),
            ]))
            .expect("spawn");
        std::fs::write(dir.join("child"), id.0.to_string()).expect("child");
        while !dir.join("descendant").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Long enough for the census to sight the descendant.
        std::thread::sleep(Duration::from_millis(600));
        let guard = CloseGuard::<MockRuntime>::with_presenter(std::sync::Arc::new(NoScreen));
        let runs = Real(supervisor);
        guard.watch_signals(move || Some(runs.clone()));
        std::fs::write(dir.join("ready"), "").expect("ready");
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Whether `pid` runs (a zombie does not).
    fn runs(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .map(|(_, rest)| rest.trim_start().to_string())
            })
            .and_then(|rest| rest.chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X')
    }

    fn pid_in(dir: &Path, name: &str) -> u32 {
        std::fs::read_to_string(dir.join(name))
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid")
    }

    /// Starts the watcher process in `dir`, SIGHUP ignored at its start
    /// when asked (as `nohup` does).
    fn start(dir: &Path, ignore_hup: bool) -> Child {
        std::fs::write(pointer(std::process::id()), dir.to_str().expect("utf-8")).expect("pointer");
        let exe = std::env::current_exe().expect("the test binary");
        let args = [ME, "--exact", "--ignored", "--nocapture"];
        let mut command = if ignore_hup {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", r#"trap '' HUP; exec "$0" "$@""#])
                .arg(&exe)
                .args(args);
            command
        } else {
            let mut command = Command::new(&exe);
            command.args(args);
            command
        };
        let child = command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the watcher process");
        let begun = Instant::now();
        while !dir.join("ready").exists() {
            assert!(begun.elapsed() < Duration::from_secs(30), "never ready");
            std::thread::sleep(Duration::from_millis(20));
        }
        child
    }

    /// `kill -<name>` to the watcher process this test started, by its pid.
    fn signal(child: &Child, name: &str) {
        let sent = Command::new("kill")
            .args([format!("-{name}"), child.id().to_string()])
            .status()
            .expect("kill");
        assert!(sent.success());
    }

    /// Waits for `child` within `bound`; its exit code.
    fn exit_within(child: &mut Child, bound: Duration) -> Option<i32> {
        let begun = Instant::now();
        while begun.elapsed() < bound {
            if let Some(status) = child.try_wait().expect("wait") {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// Ends what a failed run left: only pids this test recorded, each
    /// still a `sleep 120` (checked by its command line).
    fn clean(dir: &Path, mut child: Child) {
        let _ = child.kill();
        let _ = child.wait();
        for name in ["child", "descendant", "finished"] {
            if let Ok(pid) = std::fs::read_to_string(dir.join(name))
                && let Ok(pid) = pid.trim().parse::<u32>()
                && runs(pid)
                && std::fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|line| line.starts_with(b"sleep\x00120"))
            {
                let _ = Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-signal-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    /// SIGTERM, SIGHUP and SIGINT each end the process in order: the
    /// child and its detached descendant are gone, within the bound (5 s of
    /// stop, then the shutdown), with the signal's conventional status,
    /// and what a run that ended by itself left open stays open (L121),
    /// after one SIGINT as after two. A
    /// SIGHUP ignored when the process started stays ignored, and SIGTERM
    /// still ends it. One test, so the watcher processes start one at a
    /// time.
    #[test]
    fn the_signal_watcher_ends_the_app_in_order() {
        for (name, number) in [("TERM", 15), ("HUP", 1), ("INT", 2)] {
            let dir = scratch(name);
            let mut child = start(&dir, false);
            let (pid, descendant) = (pid_in(&dir, "child"), pid_in(&dir, "descendant"));
            let finished = pid_in(&dir, "finished");
            assert!(runs(pid) && runs(descendant), "{name}: both run");
            let begun = Instant::now();
            signal(&child, name);
            let code = exit_within(&mut child, Duration::from_secs(10));
            let took = begun.elapsed();
            let left = (runs(pid), runs(descendant));
            let finished_left = runs(finished);
            clean(&dir, child);
            assert!(finished_left, "{name}: a finished run's worker was ended");
            assert_eq!(code, Some(128 + number), "{name}: status");
            assert!(took < Duration::from_secs(8), "{name}: took {took:?}");
            assert_eq!(left, (false, false), "{name}: child, descendant left");
        }

        // A second SIGINT during a stop the child resists: the stop is cut
        // short, but the child is killed before the process exits, and its
        // detached descendant, which the census sighted, by its identity.
        let dir = scratch("second-int");
        std::fs::write(dir.join("stubborn"), "").expect("stubborn");
        let mut child = start(&dir, false);
        let pid = pid_in(&dir, "child");
        let descendant = pid_in(&dir, "descendant");
        let finished = pid_in(&dir, "finished");
        signal(&child, "INT");
        std::thread::sleep(Duration::from_millis(300));
        let resisted = runs(pid);
        let begun = Instant::now();
        signal(&child, "INT");
        let code = exit_within(&mut child, Duration::from_secs(10));
        let took = begun.elapsed();
        let left = runs(pid);
        let descendant_left = runs(descendant);
        let finished_left = runs(finished);
        clean(&dir, child);
        assert!(
            finished_left,
            "second SIGINT: a finished run's worker was ended"
        );
        assert!(resisted, "the child resists the first stop");
        assert!(
            !descendant_left,
            "second SIGINT: the detached descendant is left running"
        );
        assert_eq!(code, Some(130), "second SIGINT: status");
        assert!(
            took < Duration::from_millis(1500),
            "second SIGINT: {took:?}"
        );
        assert!(!left, "second SIGINT: the child is left running");

        let dir = scratch("nohup");
        let mut child = start(&dir, true);
        signal(&child, "HUP");
        let after_hup = exit_within(&mut child, Duration::from_millis(1500));
        signal(&child, "TERM");
        let code = exit_within(&mut child, Duration::from_secs(10));
        clean(&dir, child);
        let _ = std::fs::remove_file(pointer(std::process::id()));
        assert_eq!(after_hup, None, "SIGHUP ignored at start ended the process");
        assert_eq!(code, Some(143));
    }
}
