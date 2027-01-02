//! `TokioProcessSupervisor::live_count` and `TokioProcessSupervisor::shutdown`
//! (RM-4, S18): the count the shell asks before closing, and the explicit
//! shutdown every way out of the app ends with, because Tauri exits the
//! process without dropping managed state.

use std::path::PathBuf;
use std::time::Duration;

use omnifrons_app::{HarnessKind, HarnessRequest, ProcessSupervisor as _, SupervisorError};
use omnifrons_supervisor::TokioProcessSupervisor;

fn demo_harness_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_demo-harness"))
}

/// One line per second for ten minutes: live until something stops it.
fn long_request() -> HarnessRequest {
    HarnessRequest::new(HarnessKind::DemoLines, 1, 600).expect("a valid request")
}

/// Whether `pid` still names a process (a zombie counts as gone: it runs
/// nothing). Reads `/proc`, so Linux only.
#[cfg(target_os = "linux")]
fn runs(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            let after_name = stat.rsplit_once(')')?.1.trim_start().to_string();
            after_name.chars().next()
        })
        .is_some_and(|state| state != 'Z' && state != 'X')
}

/// Every child still `Running` is counted, and a stopped one no longer is.
#[test]
fn live_count_counts_running_children_only() {
    let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    assert_eq!(supervisor.live_count(), 0, "nothing spawned yet");
    let first = supervisor.spawn_harness(&long_request()).expect("spawn");
    let second = supervisor.spawn_harness(&long_request()).expect("spawn");
    assert_eq!(supervisor.live_count(), 2);
    supervisor
        .stop(first, Duration::from_secs(10))
        .expect("stopped");
    assert_eq!(supervisor.live_count(), 1, "a stopped child is not live");
    supervisor
        .stop(second, Duration::from_secs(10))
        .expect("stopped");
    assert_eq!(supervisor.live_count(), 0);
}

/// `shutdown` ends every running child while other handles still live, as
/// `Drop` does for the last one, within a bound, and only once: a second
/// call returns at once.
#[cfg(target_os = "linux")]
#[test]
fn shutdown_ends_every_running_child_once_and_in_bounded_time() {
    let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    let kept = supervisor.clone();
    let ids = [
        supervisor.spawn_harness(&long_request()).expect("spawn"),
        supervisor.spawn_harness(&long_request()).expect("spawn"),
    ];
    assert!(ids.iter().all(|id| runs(id.0)), "both children run");

    let started = std::time::Instant::now();
    kept.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "bounded: {:?}",
        started.elapsed()
    );
    for id in ids {
        assert!(!runs(id.0), "child {} still runs after shutdown", id.0);
    }

    let again = std::time::Instant::now();
    kept.shutdown();
    assert!(
        again.elapsed() < Duration::from_millis(100),
        "a second shutdown does nothing: {:?}",
        again.elapsed()
    );
    assert!(
        supervisor.observe(ids[0]).is_some(),
        "the handle still answers"
    );
}

/// After `shutdown` no spawn starts a process, so a launch in flight when
/// the app exits cannot leave a child behind once the process is gone.
#[test]
fn shutdown_refuses_every_later_spawn() {
    let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    supervisor.shutdown();
    let refused = supervisor.spawn_harness(&long_request());
    assert!(
        matches!(refused, Err(SupervisorError::Spawn(_))),
        "refused: {refused:?}"
    );
    assert_eq!(supervisor.live_count(), 0, "nothing was started");
}

/// A spawn racing `shutdown` either is refused or ends with it: every child
/// a spawn reported started is gone once `shutdown` returns.
#[cfg(target_os = "linux")]
#[test]
fn a_spawn_racing_shutdown_leaves_no_child() {
    let supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    let mut spawner = supervisor.clone();
    let racing = std::thread::spawn(move || {
        let mut started = Vec::new();
        for _ in 0..200 {
            match spawner.spawn_harness(&long_request()) {
                Ok(id) => started.push(id),
                Err(SupervisorError::TooManyProcesses) => {
                    let id = started.remove(0);
                    spawner.stop(id, Duration::from_secs(5)).expect("stopped");
                }
                Err(_) => break,
            }
        }
        started
    });
    std::thread::sleep(Duration::from_millis(300));
    supervisor.shutdown();
    let started = racing.join().expect("the spawner ends");
    assert!(!started.is_empty(), "some spawns ran before the shutdown");
    for id in started {
        assert!(!runs(id.0), "child {} outlived the shutdown", id.0);
    }
}

/// A `shutdown` called while another one runs returns only once that one
/// ended every child: the signal path exits right after its call.
#[cfg(target_os = "linux")]
#[test]
fn a_concurrent_shutdown_returns_only_once_every_child_is_gone() {
    for _ in 0..5 {
        let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
        let ids: Vec<_> = (0..12)
            .map(|_| supervisor.spawn_harness(&long_request()).expect("spawn"))
            .collect();
        let first = supervisor.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let first_barrier = std::sync::Arc::clone(&barrier);
        let running = std::thread::spawn(move || {
            first_barrier.wait();
            first.shutdown();
        });
        barrier.wait();
        std::thread::sleep(Duration::from_micros(200));
        supervisor.shutdown();
        let left: Vec<u32> = ids.iter().map(|id| id.0).filter(|pid| runs(*pid)).collect();
        running.join().expect("the first shutdown ends");
        assert!(
            left.is_empty(),
            "children still running after the second call: {left:?}"
        );
    }
}

/// Once `shutdown` has ended the children, none is counted live.
#[cfg(target_os = "linux")]
#[test]
fn no_child_is_counted_live_once_shutdown_ended_them() {
    let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    supervisor.spawn_harness(&long_request()).expect("spawn");
    supervisor.spawn_harness(&long_request()).expect("spawn");
    assert_eq!(supervisor.live_count(), 2);
    supervisor.shutdown();
    assert_eq!(supervisor.live_count(), 0);
}

/// `shutdown` keeps its bound when the runtime's driver thread never
/// returns: a task that blocks the thread stalls it.
#[test]
fn shutdown_keeps_its_bound_with_a_driver_that_never_returns() {
    let supervisor = TokioProcessSupervisor::new();
    let (started, blocked) = std::sync::mpsc::channel();
    let _stall = supervisor.spawn_on_runtime(async move {
        started.send(()).expect("the test waits");
        std::thread::sleep(Duration::from_secs(10));
    });
    blocked
        .recv_timeout(Duration::from_secs(5))
        .expect("the driver runs the stalling task");
    let begun = std::time::Instant::now();
    supervisor.shutdown();
    assert!(
        begun.elapsed() < Duration::from_millis(2500),
        "shutdown took {:?}",
        begun.elapsed()
    );
}

/// Dropping the last handle ends the children it still runs, as
/// `shutdown` does.
#[cfg(target_os = "linux")]
#[test]
fn dropping_the_last_handle_ends_its_children() {
    let mut supervisor = TokioProcessSupervisor::with_demo_launcher(demo_harness_path());
    let id = supervisor.spawn_harness(&long_request()).expect("spawn");
    assert!(runs(id.0));
    drop(supervisor);
    assert!(!runs(id.0), "child {} outlived the last handle", id.0);
}

/// Reads the pids `script` wrote, one per named file in `dir`, within 10 s.
#[cfg(target_os = "linux")]
fn pids_in(dir: &std::path::Path, names: &[&str]) -> Vec<u32> {
    let begun = std::time::Instant::now();
    names
        .iter()
        .map(|name| {
            loop {
                if let Ok(text) = std::fs::read_to_string(dir.join(name))
                    && let Ok(pid) = text.trim().parse()
                {
                    break pid;
                }
                assert!(begun.elapsed() < Duration::from_secs(10), "no {name}");
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .collect()
}

/// A fresh scratch directory for one test, removed by [`Scratch`]'s drop.
#[cfg(target_os = "linux")]
struct Scratch(PathBuf);

#[cfg(target_os = "linux")]
impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("omnifrons-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
    fn arg(&self) -> String {
        self.0.to_str().expect("utf-8").to_string()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Ends a process this test started (checked: still running, its command
/// line a `sleep 60`), should the test fail with it alive.
#[cfg(target_os = "linux")]
fn end_if_left(pid: u32) {
    if runs(pid)
        && std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|line| line.starts_with(b"sleep\x0060"))
    {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
}

/// Whether `pid` is still running after at most `bound`.
#[cfg(target_os = "linux")]
fn still_runs_after(pid: u32, bound: Duration) -> bool {
    let begun = std::time::Instant::now();
    while begun.elapsed() < bound {
        if !runs(pid) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    runs(pid)
}

/// S18, a second SIGINT: a shutdown that lands while a stop sweeps a group
/// whose leader it already reaped ends the member that ignores SIGTERM,
/// known by its recorded identity, at once.
#[cfg(target_os = "linux")]
#[test]
fn a_shutdown_during_a_stops_sweep_ends_the_member_that_ignores_sigterm() {
    use omnifrons_app::ProcessSpec;
    let scratch = Scratch::new("sweep-shutdown");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"(trap "" TERM; exec sleep 60) & echo $! > "$1/worker"; exec sleep 60"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let worker = pids_in(&scratch.0, &["worker"])[0];
    // Long enough for the census to sight the worker.
    std::thread::sleep(Duration::from_millis(700));
    let mut stopper = supervisor.clone();
    let stop = std::thread::spawn(move || stopper.stop(id, Duration::from_secs(2)));
    // The leader takes SIGTERM and the stop reaps it (its `/proc` entry is
    // gone, not a zombie); the worker ignores SIGTERM and waits for the
    // sweep's SIGKILL, 300 ms later.
    let begun = std::time::Instant::now();
    while std::path::Path::new(&format!("/proc/{}", id.0)).exists() {
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "the leader never ended"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    supervisor.shutdown();
    let left = still_runs_after(worker, Duration::from_millis(100));
    let _ = stop.join();
    end_if_left(worker);
    assert!(!left, "the worker {worker} outlived the shutdown");
}

/// S18: a run whose leader ended while its workers hold the output is live
/// for as long as `observe` calls it running, and the shutdown ends its
/// workers, the one in its group and the one that left it, by identity.
#[cfg(target_os = "linux")]
#[test]
fn a_run_whose_leader_ended_is_live_and_the_shutdown_ends_its_workers() {
    use omnifrons_app::{ProcessSpec, ProcessStatus};
    let scratch = Scratch::new("leader-ended");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"sleep 60 & echo $! > "$1/worker"; setsid sleep 60 & echo $! > "$1/detached"; sleep 0.7; exit 0"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let workers = pids_in(&scratch.0, &["worker", "detached"]);
    let begun = std::time::Instant::now();
    while runs(id.0) {
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "the leader never ended"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(300));
    let observed = supervisor.observe(id);
    let live = supervisor.live_count();
    supervisor.shutdown();
    let left: Vec<u32> = workers
        .iter()
        .copied()
        .filter(|pid| still_runs_after(*pid, Duration::from_millis(100)))
        .collect();
    workers.iter().copied().for_each(end_if_left);
    assert_eq!(
        observed,
        Some(ProcessStatus::Running),
        "observe calls it running"
    );
    assert_eq!(live, 1, "live as observe says");
    assert!(left.is_empty(), "workers outlived the shutdown: {left:?}");
}

/// Waits, at most 15 s, until `observe` gives the run's verdict.
#[cfg(target_os = "linux")]
fn verdict_of(
    supervisor: &TokioProcessSupervisor,
    id: omnifrons_app::ProcessId,
) -> omnifrons_app::ProcessTerminalState {
    use omnifrons_app::ProcessStatus;
    let begun = std::time::Instant::now();
    loop {
        match supervisor.observe(id) {
            Some(ProcessStatus::Terminal(state)) => break state,
            _ if begun.elapsed() > Duration::from_secs(15) => panic!("no verdict"),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Waits, at most 5 s, until the run's leader is gone.
#[cfg(target_os = "linux")]
fn leader_gone(id: omnifrons_app::ProcessId) {
    let begun = std::time::Instant::now();
    while runs(id.0) {
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "the leader never ended"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Which of `pids` still run 100 ms after the shutdown returned.
#[cfg(target_os = "linux")]
fn running_after_the_shutdown(pids: &[u32]) -> Vec<u32> {
    std::thread::sleep(Duration::from_millis(100));
    pids.iter().copied().filter(|pid| runs(*pid)).collect()
}

/// S18 (L121): a run whose leader still runs is running, asked to stop or
/// not: the shutdown ends its group and the detached worker its census
/// sighted, by identity.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_the_detached_worker_of_a_run_still_running() {
    use omnifrons_app::ProcessSpec;
    let scratch = Scratch::new("still-running");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"setsid sleep 60 & echo $! > "$1/detached"; exec sleep 60"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let detached = pids_in(&scratch.0, &["detached"])[0];
    std::thread::sleep(Duration::from_millis(700));
    supervisor.shutdown();
    let left = running_after_the_shutdown(&[detached, id.0]);
    end_if_left(detached);
    assert!(left.is_empty(), "outlived the shutdown: {left:?}");
}

/// S18 (L121): closing leaves open what a finished agent left open. A run
/// that ended by itself and has its verdict keeps its workers after the
/// shutdown, the one in its group and the detached one, both sighted by its
/// census, whatever its verdict: with the output held (the verdict records
/// the group as lingering) and with it closed.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_leaves_what_a_run_that_ended_by_itself_left_running() {
    use omnifrons_app::ProcessSpec;
    let mut ended = Vec::new();
    for output in ["", " >/dev/null 2>&1"] {
        let scratch = Scratch::new(&format!("self-ended-{}", output.len()));
        let mut supervisor = TokioProcessSupervisor::new();
        let script = format!(
            r#"sleep 60{output} & echo $! > "$1/worker"; setsid sleep 60{output} & echo $! > "$1/detached"; sleep 0.7; exit 0"#
        );
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", &script, "sh", &scratch.arg()]))
            .expect("spawn");
        let workers = pids_in(&scratch.0, &["worker", "detached"]);
        let verdict = verdict_of(&supervisor, id);
        supervisor.shutdown();
        let left = running_after_the_shutdown(&workers);
        workers.iter().copied().for_each(end_if_left);
        if left != workers {
            ended.push((output, verdict, left));
        }
    }
    assert!(
        ended.is_empty(),
        "(output, verdict, workers left) where the shutdown ended a worker: {ended:?}"
    );
}

/// S18 (L121), the gap of L121: a worker started in the group just before
/// its leader exits, which no census walk sighted and only the read at the
/// exit found, is ended by a shutdown that comes while `observe` still
/// calls the run running (the worker holds the output).
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_a_worker_only_the_exit_read_found_while_observe_says_running() {
    use omnifrons_app::{ProcessSpec, ProcessStatus};
    let mut escaped = Vec::new();
    for round in 0..2 {
        let scratch = Scratch::new(&format!("exit-only-running-{round}"));
        let mut supervisor = TokioProcessSupervisor::new();
        let script = r#"sleep 0.12; sleep 60 & echo $! > "$1/worker"; exit 0"#;
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
            .expect("spawn");
        let worker = pids_in(&scratch.0, &["worker"])[0];
        leader_gone(id);
        std::thread::sleep(Duration::from_millis(300));
        let observed = supervisor.observe(id);
        supervisor.shutdown();
        let left = running_after_the_shutdown(&[worker]);
        end_if_left(worker);
        assert_eq!(observed, Some(ProcessStatus::Running), "round {round}");
        if !left.is_empty() {
            escaped.push(round);
        }
    }
    assert!(
        escaped.is_empty(),
        "rounds whose worker escaped: {escaped:?}"
    );
}

/// S18 (L121): once the run has its verdict, the worker only the exit read
/// found is left, with the output held (kept as the lingering group's
/// member for a later Stop) and with it closed.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_leaves_a_group_member_only_the_exit_read_found_once_the_run_has_its_verdict() {
    use omnifrons_app::ProcessSpec;
    let mut ended = Vec::new();
    for output in ["", " >/dev/null 2>&1"] {
        let scratch = Scratch::new(&format!("exit-only-ended-{}", output.len()));
        let mut supervisor = TokioProcessSupervisor::new();
        let script = format!(r#"sleep 0.12; sleep 60{output} & echo $! > "$1/worker"; exit 0"#);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", &script, "sh", &scratch.arg()]))
            .expect("spawn");
        let worker = pids_in(&scratch.0, &["worker"])[0];
        let verdict = verdict_of(&supervisor, id);
        supervisor.shutdown();
        let left = running_after_the_shutdown(&[worker]);
        end_if_left(worker);
        if left.is_empty() {
            ended.push((output, verdict));
        }
    }
    assert!(
        ended.is_empty(),
        "(output, verdict) whose worker the shutdown ended: {ended:?}"
    );
}

/// S18 (L121): a Stop asked while the run's verdict was still owed (its
/// leader ended, a detached worker holds the output) makes it a run asked
/// to stop. The Stop waits for the verdict and signals only the lingering
/// group, as it always did, so the detached worker outlives it; the
/// shutdown then ends it by the identity its census proved.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_what_a_stop_asked_while_the_verdict_was_owed_left_running() {
    use omnifrons_app::{ProcessSpec, ProcessStatus};
    let scratch = Scratch::new("stop-owed");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"setsid sleep 60 & echo $! > "$1/detached"; sleep 0.7; exit 0"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let detached = pids_in(&scratch.0, &["detached"])[0];
    leader_gone(id);
    std::thread::sleep(Duration::from_millis(200));
    let observed = supervisor.observe(id);
    let stopped = supervisor.stop(id, Duration::from_secs(2));
    let after_stop = runs(detached);
    supervisor.shutdown();
    let left = running_after_the_shutdown(&[detached]);
    end_if_left(detached);
    assert_eq!(
        observed,
        Some(ProcessStatus::Running),
        "the verdict is owed"
    );
    assert!(stopped.is_ok(), "{stopped:?}");
    assert!(after_stop, "the Stop leaves the detached worker, as before");
    assert!(left.is_empty(), "the detached worker outlived the shutdown");
}

/// S18 (L121): a Stop of a run that had already ended by itself and has its
/// verdict does what it always did (it answers that verdict, and touches
/// only a lingering group still provably the run's) and does not make the
/// run one asked to stop: the shutdown still leaves its detached worker.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_of_a_run_that_had_ended_by_itself_does_not_make_the_shutdown_end_it() {
    use omnifrons_app::ProcessSpec;
    let scratch = Scratch::new("stop-after-verdict");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"setsid sleep 60 >/dev/null 2>&1 & echo $! > "$1/detached"; sleep 0.7; exit 0"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let detached = pids_in(&scratch.0, &["detached"])[0];
    let verdict = verdict_of(&supervisor, id);
    let stopped = supervisor.stop(id, Duration::from_secs(2));
    supervisor.shutdown();
    let left = running_after_the_shutdown(&[detached]);
    end_if_left(detached);
    assert_eq!(
        stopped,
        Ok(verdict),
        "the Stop answers the recorded verdict"
    );
    assert_eq!(left, [detached], "the shutdown ended the detached worker");
}

/// S18 (L121): a Stop cut short by the shutdown (a second SIGINT) while
/// the run's verdict is owed, its worker found only by the read at the
/// exit: the shutdown ends the worker.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_what_a_stop_cut_short_had_proved_only_at_the_exit() {
    use omnifrons_app::ProcessSpec;
    let scratch = Scratch::new("stop-cut-exit-only");
    let mut supervisor = TokioProcessSupervisor::new();
    let script = r#"sleep 0.12; sleep 60 & echo $! > "$1/worker"; exit 0"#;
    let id = supervisor
        .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", &scratch.arg()]))
        .expect("spawn");
    let worker = pids_in(&scratch.0, &["worker"])[0];
    leader_gone(id);
    std::thread::sleep(Duration::from_millis(200));
    let mut stopper = supervisor.clone();
    let stop = std::thread::spawn(move || stopper.stop(id, Duration::from_secs(2)));
    std::thread::sleep(Duration::from_millis(100));
    supervisor.shutdown();
    let left = running_after_the_shutdown(&[worker]);
    let _ = stop.join();
    end_if_left(worker);
    assert!(left.is_empty(), "the worker outlived the shutdown");
}

/// S18: a worker the census sighted while its parent lived, reparented when
/// that parent ended before the stop, is ended by a shutdown that lands
/// while or after the stop runs (a second SIGINT), by the identity the
/// census recorded for the child, in its group or detached from it.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_a_sighted_worker_reparented_before_the_stop() {
    use omnifrons_app::ProcessSpec;
    let mut outlived = Vec::new();
    for detached in [false, true] {
        for offset in [80, 350, 1_050] {
            let scratch = Scratch::new(&format!("reparented-{detached}-{offset}"));
            let mut supervisor = TokioProcessSupervisor::new();
            let start = if detached { "setsid " } else { "" };
            let intermediate = format!(
                r#"{start}sh -c 'trap "" TERM; exec sleep 60' & echo $! > "$1/worker"; sleep 0.9"#
            );
            let script = format!(
                r#"sh -c '{}' sh "$1" & exec sleep 60"#,
                intermediate.replace('\'', r"'\''")
            );
            let id = supervisor
                .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", &script, "sh", &scratch.arg()]))
                .expect("spawn");
            let worker = pids_in(&scratch.0, &["worker"])[0];
            // The census sights the worker while its parent lives; then the
            // parent ends and the worker is reparented.
            std::thread::sleep(Duration::from_millis(1_500));
            let mut stopper = supervisor.clone();
            let stop = std::thread::spawn(move || stopper.stop(id, Duration::from_secs(2)));
            std::thread::sleep(Duration::from_millis(offset));
            supervisor.shutdown();
            let left = still_runs_after(worker, Duration::from_millis(100));
            let _ = stop.join();
            end_if_left(worker);
            if left {
                outlived.push((detached, offset));
            }
        }
    }
    assert!(
        outlived.is_empty(),
        "(detached, ms) whose worker outlived the shutdown: {outlived:?}"
    );
}

/// A process whose command name is not UTF-8, which makes every `/proc`
/// walk that reads it fail, for as long as it lives. Ended on drop
/// (our own child, by its pid).
#[cfg(target_os = "linux")]
struct UnreadableName(std::process::Child);

#[cfg(target_os = "linux")]
impl UnreadableName {
    fn start(scratch: &Scratch) -> Self {
        use std::os::unix::ffi::OsStrExt as _;
        let name = scratch.0.join(std::ffi::OsStr::from_bytes(b"\xffsleep"));
        std::fs::copy("/bin/sleep", &name).expect("a copy of sleep");
        let child = std::process::Command::new(&name)
            .arg("30")
            .spawn()
            .expect("the unreadable name");
        Self(child)
    }
}

#[cfg(target_os = "linux")]
impl Drop for UnreadableName {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// S18 (L117): what a walk once proved stays known. A worker the census
/// sighted while its parent lived, reparented when that parent ended, is
/// still ended by a shutdown after a walk failed in between (an unrelated
/// process with a non-UTF-8 name) and good walks followed, in the child's
/// group and detached.
#[cfg(target_os = "linux")]
#[test]
fn the_shutdown_ends_a_sighted_worker_after_a_failed_walk() {
    use omnifrons_app::ProcessSpec;
    let mut outlived = Vec::new();
    for detached in [false, true] {
        let scratch = Scratch::new(&format!("failed-walk-{detached}"));
        let mut supervisor = TokioProcessSupervisor::new();
        let start = if detached { "setsid " } else { "" };
        let intermediate = format!(
            r#"{start}sh -c 'trap "" TERM; exec sleep 60' & echo $! > "$1/worker"; sleep 0.9"#
        );
        let script = format!(
            r#"sh -c '{}' sh "$1" & exec sleep 60"#,
            intermediate.replace('\'', r"'\''")
        );
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", &script, "sh", &scratch.arg()]))
            .expect("spawn");
        let worker = pids_in(&scratch.0, &["worker"])[0];
        // Sighted while its parent lives; the parent ends at 0.9 s.
        std::thread::sleep(Duration::from_millis(1_100));
        // At least one census walk (every 250 ms) fails, then good ones.
        let unreadable = UnreadableName::start(&scratch);
        std::thread::sleep(Duration::from_millis(700));
        drop(unreadable);
        std::thread::sleep(Duration::from_millis(700));
        let mut stopper = supervisor.clone();
        let stop = std::thread::spawn(move || stopper.stop(id, Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(80));
        supervisor.shutdown();
        let left = still_runs_after(worker, Duration::from_millis(100));
        let _ = stop.join();
        end_if_left(worker);
        if left {
            outlived.push(detached);
        }
    }
    assert!(
        outlived.is_empty(),
        "detached variants whose worker outlived the shutdown: {outlived:?}"
    );
}
