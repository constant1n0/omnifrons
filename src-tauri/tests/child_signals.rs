//! A child the supervisor starts while the shell catches SIGTERM, SIGHUP
//! and SIGINT through tokio (S18) sees those signals at their default:
//! not caught, not ignored, not blocked, on the pipe path and on the
//! pseudo-terminal path. A caught signal is reset by `exec`; this pins that
//! nothing else (an ignore, a blocked mask) leaks through.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::Duration;

use omnifrons_app::harness_adapter::{EnvPlan, LaunchPlan, TransportClass};
use omnifrons_app::{
    ExecHandle, FramePayload, ProcessOutput as _, ProcessSpec, ProcessSupervisor as _, StdinPlan,
    WorkspaceRoot,
};
use omnifrons_domain::scope::ScopeMode;
use omnifrons_supervisor::TokioProcessSupervisor;

/// The signal masks `/proc/<child>/status` reports, from the child's own
/// output.
fn masks(output: &str) -> Vec<(String, u64)> {
    output
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            ["SigBlk", "SigIgn", "SigCgt"]
                .contains(&name)
                .then(|| (name.to_string(), u64::from_str_radix(value.trim(), 16).ok()))
                .and_then(|(name, value)| Some((name, value?)))
        })
        .collect()
}

/// All of the child's output, until its state frame.
fn output_of(supervisor: &mut TokioProcessSupervisor, id: omnifrons_app::ProcessId) -> String {
    let receiver = supervisor.subscribe(id).expect("subscribe");
    let mut text = String::new();
    while let Ok(frame) = receiver.recv_timeout(Duration::from_secs(10)) {
        match frame.payload {
            FramePayload::Text { text: chunk, .. } => {
                text.push_str(&chunk);
                text.push('\n');
            }
            FramePayload::State(_) => break,
        }
    }
    text
}

fn assert_default(output: &str, path: &str) {
    let masks = masks(output);
    assert_eq!(masks.len(), 3, "{path}: the three masks in {output:?}");
    // Bit n-1 is signal n: SIGHUP (1), SIGINT (2), SIGTERM (15).
    let ours: u64 = 0x4003;
    for (name, mask) in masks {
        assert_eq!(
            mask & ours,
            0,
            "{path}: {name} {mask:#x} holds SIGHUP, SIGINT or SIGTERM"
        );
    }
}

#[test]
fn a_child_sees_the_signals_the_shell_catches_at_their_default() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let _caught = runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        [
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::interrupt(),
        ]
        .map(|kind| signal(kind).expect("catch the signal"))
    });

    let mut supervisor = TokioProcessSupervisor::new();
    let pipe = supervisor
        .spawn(ProcessSpec::new("/bin/cat").with_args(["/proc/self/status"]))
        .expect("spawn on pipes");
    assert_default(&output_of(&mut supervisor, pipe), "pipe");

    let plan = LaunchPlan {
        argv: vec!["/proc/self/status".to_string()],
        env: EnvPlan::new(&[]).expect("base environment"),
        cwd: WorkspaceRoot::new(std::env::temp_dir()).expect("a workspace"),
        stdin: StdinPlan::Null,
        prompt: None,
        scope_mode: ScopeMode::Advisory,
        transport: TransportClass::Pty,
        output_dir: None,
    };
    let cat = std::fs::File::open("/bin/cat").expect("open cat");
    let pty = supervisor
        .spawn_approved(ExecHandle::File(cat), PathBuf::from("/bin/cat"), &plan)
        .expect("spawn on a pseudo-terminal");
    assert_default(&output_of(&mut supervisor, pty), "pty");
}
