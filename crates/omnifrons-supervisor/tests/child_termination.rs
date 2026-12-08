//! Integration tests against a real OS child process.
//!
//! `spawned_child_terminates_and_reports_exited` is the load-bearing test:
//! it spawns a genuinely long-lived process, observes it running, stops it
//! within a bounded deadline, and asserts both a definite terminal state
//! and that the PID is actually gone (unix: `kill(pid, 0)` fails with
//! `ESRCH`) -- not just that our own bookkeeping says so.

// Everything below (imports included) is `#[cfg(unix)]`-only: the Windows
// tests live in `windows_containment` further down, which imports what it
// needs itself, and an unconditional import/const here would otherwise be
// an unused-item warning on that platform -- denied as an error by
// `-D warnings`.

#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use omnifrons_app::{ProcessSpec, ProcessStatus, ProcessSupervisor, ProcessTerminalState};
#[cfg(unix)]
use omnifrons_supervisor::TokioProcessSupervisor;

// 10s, not a shorter bound: this test spawns and reaps a real OS process,
// and a loaded CI runner needs generous scheduling margin over a
// developer's own machine to avoid a flaky failure that has nothing to do
// with the behaviour under test. `KILL_GRACE` inside the supervisor is
// unaffected -- it bounds only the SIGKILL escalation step, not this
// test's overall deadline.
#[cfg(unix)]
const STOP_DEADLINE: Duration = Duration::from_secs(10);

#[cfg(unix)]
#[test]
fn spawned_child_terminates_and_reports_exited() {
    let mut supervisor = TokioProcessSupervisor::new();
    let spec = ProcessSpec::new("sleep").with_args(["30"]);
    let id = supervisor.spawn(spec).expect("spawn must succeed");

    let status = supervisor
        .observe(id)
        .expect("a freshly spawned process must be observable");
    assert_eq!(
        status,
        ProcessStatus::Running,
        "the child must observe as running before stop"
    );

    let terminal = supervisor
        .stop(id, STOP_DEADLINE)
        .expect("stop must succeed within the deadline");
    assert!(
        matches!(
            terminal,
            ProcessTerminalState::Exited { .. } | ProcessTerminalState::Killed
        ),
        "expected a definite terminal state, got {terminal:?}"
    );

    // The PID must actually be gone, not merely marked stopped in our own
    // bookkeeping: kill(pid, 0) sends no signal but still fails with ESRCH
    // once the process has been reaped.
    let pid = nix::unistd::Pid::from_raw(i32::try_from(id.0).expect("pid fits in i32"));
    let err = nix::sys::signal::kill(pid, None).expect_err("pid must no longer exist after stop");
    assert_eq!(err, nix::errno::Errno::ESRCH);
}

/// A supervisor dropped without an explicit `stop` for every child it
/// spawned (e.g. a panicking test, or an early return) must not orphan a
/// still-running child: `Drop` sends SIGKILL to the process group of every
/// entry still `Running`, best effort.
///
/// Both this test's own drop-triggered signal and Tokio's `kill_on_drop`
/// cleanup race to reap the child once dropped, so this polls for the pid
/// to be gone (`ESRCH`, as in `spawned_child_terminates_and_reports_exited`)
/// rather than asserting on who specifically reaped it -- a single
/// `waitpid` here can otherwise lose that race and observe `ECHILD`.
#[cfg(unix)]
#[test]
fn dropping_the_supervisor_kills_running_children() {
    let mut supervisor = TokioProcessSupervisor::new();
    let spec = ProcessSpec::new("sleep").with_args(["30"]);
    let id = supervisor.spawn(spec).expect("spawn must succeed");

    let status = supervisor
        .observe(id)
        .expect("a freshly spawned process must be observable");
    assert_eq!(
        status,
        ProcessStatus::Running,
        "the child must observe as running before the supervisor is dropped"
    );

    let pid = nix::unistd::Pid::from_raw(i32::try_from(id.0).expect("pid fits in i32"));

    // Dropped without an explicit `stop`.
    drop(supervisor);

    let deadline = std::time::Instant::now() + STOP_DEADLINE;
    loop {
        match nix::sys::signal::kill(pid, None) {
            Err(nix::errno::Errno::ESRCH) => break,
            _ if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!(
                "expected the pid to be gone shortly after dropping the supervisor \
                 (not left running for its full lifetime), last check: {other:?}"
            ),
        }
    }
}

/// Windows Job Object containment (`docs/spike-log.md` § Windows Job
/// Objects, VP-001 VP-S5), against a real grandchild: the `fake-agent`
/// fixture spawns a bounded-lifetime copy of itself and records its pid
/// (`--spawn-grandchild`), and each test holds a handle to that grandchild
/// opened while it is alive, so "gone" is read from that very process and
/// never from a pid the OS may have reused.
///
/// The one `unsafe` in this file is the handful of Win32 calls of the
/// [`Process`] helper below, each with its `SAFETY` note, as
/// `pty_exit_drain_probe.rs` does for its own.
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_containment {
    use std::io;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use omnifrons_app::{
        ProcessId, ProcessSpec, ProcessStatus, ProcessSupervisor as _, ProcessTerminalState,
    };
    use omnifrons_supervisor::TokioProcessSupervisor;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    /// Generous: these tests spawn and reap real processes on a loaded CI
    /// runner, and nothing here waits this long unless it is about to fail.
    const BOUND: Duration = Duration::from_secs(30);

    /// A handle to one process, opened while it was alive.
    struct Process(HANDLE);

    impl Process {
        fn open(pid: u32) -> Self {
            // SAFETY: plain call; the result is checked before use.
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(
                !handle.is_null(),
                "opening process {pid} failed: {}",
                io::Error::last_os_error()
            );
            Self(handle)
        }

        /// Whether the process ends within `bound`.
        fn exits_within(&self, bound: Duration) -> bool {
            let millis = u32::try_from(bound.as_millis()).expect("the bound fits in u32");
            // SAFETY: `self.0` is a live handle with SYNCHRONIZE access.
            unsafe { WaitForSingleObject(self.0, millis) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// A scratch directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("omnifrons-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
            Self(dir)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A run of the fixture with a live grandchild, both held by handle.
    struct Run {
        id: ProcessId,
        child: Process,
        grandchild: Process,
    }

    /// Spawn the fixture with `--spawn-grandchild`, wait for the grandchild's
    /// pid file, and open both processes.
    fn spawn_with_grandchild(
        supervisor: &mut TokioProcessSupervisor,
        scratch: &Scratch,
        extra: &[String],
    ) -> Run {
        let pidfile = scratch.file("grandchild.pid");
        let mut args = vec![
            "--spawn-grandchild".to_string(),
            pidfile.display().to_string(),
        ];
        args.extend(extra.iter().cloned());
        let id = supervisor
            .spawn(ProcessSpec::new(env!("CARGO_BIN_EXE_fake-agent")).with_args(args))
            .expect("spawn must succeed");

        let began = Instant::now();
        let pid = loop {
            // Renamed into place by the fixture, so never a partial pid.
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                began.elapsed() < BOUND,
                "the fixture never reported its grandchild's pid"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let run = Run {
            id,
            child: Process::open(id.0),
            grandchild: Process::open(pid),
        };
        assert!(
            !run.grandchild.exits_within(Duration::ZERO),
            "the grandchild must be alive before anything is stopped"
        );
        run
    }

    /// `stop` terminates the whole job: the grandchild dies with the child,
    /// the stop is confirmed `Killed`, and the entry leaves `running_ids`.
    #[test]
    fn windows_job_object_containment_terminates_descendants() {
        let scratch = Scratch::new("job-stop");
        let mut supervisor = TokioProcessSupervisor::new();
        let run = spawn_with_grandchild(&mut supervisor, &scratch, &[]);
        assert_eq!(supervisor.running_ids(), vec![run.id]);

        let state = supervisor
            .stop(run.id, Duration::from_secs(10))
            .expect("stop must succeed");

        assert_eq!(state, ProcessTerminalState::Killed);
        assert!(
            run.grandchild.exits_within(Duration::from_secs(10)),
            "the grandchild must be gone once stop reports Killed"
        );
        assert!(run.child.exits_within(Duration::ZERO), "so must the child");
        assert!(supervisor.running_ids().is_empty());
        assert_eq!(
            supervisor.observe(run.id),
            Some(ProcessStatus::Terminal(ProcessTerminalState::Killed))
        );
        assert_eq!(
            supervisor
                .stop(run.id, Duration::from_secs(10))
                .expect("a repeat stop succeeds"),
            ProcessTerminalState::Killed,
            "a repeat stop reports the recorded state"
        );
    }

    /// Dropping the supervisor without a `stop` kills the tree too: the job
    /// handle closes with the entry (`KILL_ON_JOB_CLOSE`).
    #[test]
    fn windows_dropping_the_supervisor_kills_the_job() {
        let scratch = Scratch::new("job-drop");
        let mut supervisor = TokioProcessSupervisor::new();
        let run = spawn_with_grandchild(&mut supervisor, &scratch, &[]);

        drop(supervisor);

        assert!(
            run.grandchild.exits_within(Duration::from_secs(10)),
            "the grandchild must not outlive the supervisor"
        );
        assert!(
            run.child.exits_within(Duration::from_secs(10)),
            "nor the child"
        );
    }

    /// A child that exits by itself while its grandchild still runs ends
    /// `OrphanRiskUncertain`, and the grandchild is terminated.
    #[test]
    fn windows_a_self_exit_with_a_live_descendant_is_uncertain_and_kills_it() {
        let scratch = Scratch::new("job-self-exit");
        let go = scratch.file("exit-now");
        let mut supervisor = TokioProcessSupervisor::new();
        let run = spawn_with_grandchild(
            &mut supervisor,
            &scratch,
            &["--exit-when".to_string(), go.display().to_string()],
        );

        // Only now, with the grandchild held by handle, may the child exit.
        std::fs::write(&go, "go").expect("the go file must be writable");

        let began = Instant::now();
        let state = loop {
            if let Some(ProcessStatus::Terminal(state)) = supervisor.observe(run.id) {
                break state;
            }
            assert!(
                began.elapsed() < BOUND,
                "the self-exited run never reached a terminal state"
            );
            std::thread::sleep(Duration::from_millis(50));
        };

        assert_eq!(state, ProcessTerminalState::OrphanRiskUncertain);
        assert!(
            run.grandchild.exits_within(Duration::from_secs(10)),
            "the descendant left behind must be terminated"
        );
    }

    /// A child that exited by itself, with no descendant, and is then
    /// stopped: the stop reports its exit, with its code, not `Killed`.
    #[test]
    fn windows_a_stop_after_a_self_exit_reports_the_exit_code() {
        let scratch = Scratch::new("job-stop-after-exit");
        let go = scratch.file("exit-now");
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(
                ProcessSpec::new(env!("CARGO_BIN_EXE_fake-agent")).with_args([
                    "--exit-when".to_string(),
                    go.display().to_string(),
                    "--exit-code".to_string(),
                    "7".to_string(),
                ]),
            )
            .expect("spawn must succeed");
        // Held by handle while the child is alive, so its exit is read from
        // that very process.
        let child = Process::open(id.0);
        std::fs::write(&go, "go").expect("the go file must be writable");
        assert!(
            child.exits_within(BOUND),
            "the fixture must exit once told to"
        );

        let state = supervisor
            .stop(id, Duration::from_secs(10))
            .expect("stop must succeed");

        assert_eq!(state, ProcessTerminalState::Exited { code: Some(7) });
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(state)),
            "the entry holds the same recorded state"
        );
        assert!(supervisor.running_ids().is_empty());
    }

    /// A stop whose deadline is already over cannot wait for the job to
    /// empty. Whether the OS has finished the termination by the first
    /// check is not controllable (no descendant can outlive
    /// `TerminateJobObject`), so this pins what must hold either way: the
    /// answer is `Killed` or `OrphanRiskUncertain`, never a panic or an
    /// error, and a later stop with room settles the entry.
    #[test]
    fn windows_a_stop_with_no_time_left_never_fails_and_can_be_repeated() {
        let scratch = Scratch::new("job-stop-zero");
        let mut supervisor = TokioProcessSupervisor::new();
        let run = spawn_with_grandchild(&mut supervisor, &scratch, &[]);

        let first = supervisor
            .stop(run.id, Duration::ZERO)
            .expect("a stop past its deadline still answers");
        assert!(
            matches!(
                first,
                ProcessTerminalState::Killed | ProcessTerminalState::OrphanRiskUncertain
            ),
            "unexpected state {first:?}"
        );

        supervisor
            .stop(run.id, Duration::from_secs(10))
            .expect("a repeated stop with room must succeed");
        assert!(
            run.grandchild.exits_within(Duration::from_secs(10)),
            "the grandchild must be gone"
        );
        let began = Instant::now();
        while !matches!(supervisor.observe(run.id), Some(ProcessStatus::Terminal(_))) {
            assert!(
                began.elapsed() < BOUND,
                "the entry never reached a terminal state"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
