//! #347: a stop that had to escalate to `SIGKILL` after its deadline reports
//! `Killed` -- as its return value, as the recorded state `observe` shows
//! and as the run's final `State` frame -- whichever of the stop, the
//! self-exit reaper or an `observe` reaps the `SIGKILL`ed child.
//!
//! The ordering that lets another reaper win is forced deterministically by
//! the supervisor's unit tests (`stop_killed_tests`); these run the real
//! PTY and pipe launch paths end to end, with an `observe` caller hammering
//! the entry while the stop escalates, and assert the same three places.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use omnifrons_app::{
    AgentPrompt, EnvPlan, ExecHandle, FramePayload, HarnessKind, HarnessRequest, LaunchPlan,
    OutputFrame, ProcessId, ProcessOutput, ProcessStatus, ProcessSupervisor, ProcessTerminalState,
    StdinPlan, WorkspaceRoot,
};
use omnifrons_domain::adapter::TransportClass;
use omnifrons_domain::scope::ScopeMode;
use omnifrons_supervisor::TokioProcessSupervisor;

const READY_DEADLINE: Duration = Duration::from_secs(20);
/// Short, so the escalation to SIGKILL is quick.
const STOP_DEADLINE: Duration = Duration::from_millis(300);

fn pty_child(supervisor: &mut TokioProcessSupervisor, args: &[&str]) -> (ProcessId, PathBuf) {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "omnifrons-stop-killed-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create the test workspace");
    let workspace = WorkspaceRoot::new(&dir).expect("a valid workspace");
    let canonical = std::fs::canonicalize(env!("CARGO_BIN_EXE_fake-agent"))
        .expect("the fake-agent binary must canonicalize");
    let handle = ExecHandle::File(std::fs::File::open(&canonical).expect("open fake-agent"));
    let plan = LaunchPlan {
        argv: args.iter().map(|arg| (*arg).to_string()).collect(),
        env: EnvPlan::new(&[]).expect("an empty key list is never secret-shaped"),
        cwd: workspace,
        stdin: StdinPlan::Null,
        prompt: None::<AgentPrompt>,
        scope_mode: ScopeMode::Advisory,
        transport: TransportClass::Pty,
        output_dir: None,
    };
    let id = supervisor
        .spawn_approved(handle, canonical, &plan)
        .expect("spawn_approved must succeed on the PTY path");
    (id, dir)
}

fn stdio_child(supervisor: &mut TokioProcessSupervisor) -> ProcessId {
    let request = HarnessRequest::new(HarnessKind::DemoIgnoresSigterm, 20, 10_000)
        .expect("a valid harness request");
    supervisor
        .spawn_harness(&request)
        .expect("spawning the demo harness must succeed")
}

fn wait_for_ready(rx: &std::sync::mpsc::Receiver<OutputFrame>) {
    let deadline = Instant::now() + READY_DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(OutputFrame {
                payload: FramePayload::Text { text, .. },
                ..
            }) if text == "ready" => return,
            Ok(_) => {}
            Err(error) => panic!("no ready frame ({error})"),
        }
    }
}

/// Stop `id` (SIGTERM-ignoring) while another thread calls `observe` in a
/// tight loop, then check the three places the verdict shows up.
fn stop_with_observer(mut supervisor: TokioProcessSupervisor, id: ProcessId) {
    let rx = supervisor.subscribe(id).expect("subscribe");
    wait_for_ready(&rx);

    let done = Arc::new(AtomicBool::new(false));
    let observer = {
        let supervisor = supervisor.clone();
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            while !done.load(Ordering::Relaxed) {
                if let Some(ProcessStatus::Terminal(state)) = supervisor.observe(id) {
                    seen.push(state);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            seen
        })
    };

    let stopped = supervisor.stop(id, STOP_DEADLINE).expect("stop");
    done.store(true, Ordering::Relaxed);
    let seen = observer.join().expect("observer thread");
    assert_eq!(stopped, ProcessTerminalState::Killed, "stop's return value");
    assert!(
        seen.iter().all(|s| *s == ProcessTerminalState::Killed),
        "an observe saw a non-Killed terminal state: {seen:?}"
    );
    assert_eq!(
        supervisor.observe(id),
        Some(ProcessStatus::Terminal(ProcessTerminalState::Killed)),
        "the recorded state"
    );
    let frames: Vec<_> = rx.iter().collect();
    let states: Vec<_> = frames
        .iter()
        .filter_map(|f| match f.payload {
            FramePayload::State(state) => Some(state),
            FramePayload::Text { .. } => None,
        })
        .collect();
    assert_eq!(
        states,
        vec![ProcessTerminalState::Killed],
        "the final State frame"
    );
}

#[test]
fn a_pty_child_that_ignores_sigterm_is_stopped_as_killed_whoever_reaps_it() {
    for _ in 0..5 {
        let mut supervisor = TokioProcessSupervisor::new();
        let (id, _dir) = pty_child(&mut supervisor, &["--pty-ignore-sigterm"]);
        stop_with_observer(supervisor, id);
    }
}

#[test]
fn a_stdio_child_that_ignores_sigterm_is_stopped_as_killed_whoever_reaps_it() {
    for _ in 0..5 {
        let mut supervisor = TokioProcessSupervisor::with_demo_launcher(PathBuf::from(env!(
            "CARGO_BIN_EXE_demo-harness"
        )));
        let id = stdio_child(&mut supervisor);
        stop_with_observer(supervisor, id);
    }
}
