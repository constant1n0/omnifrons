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
