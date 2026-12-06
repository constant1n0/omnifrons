//! NOT FOR MERGING. The volume arm of the revoke-race hunt
//! (`hunt/pty-spawn-revoke-race`, `.github/workflows/pty-revoke-race-hunt.yml`).
//!
//! The launch loop of `pty_fast_exit_keeps_output.rs`, except that a spawn
//! error is classified and counted instead of panicking. `pre_exec` in
//! `src/pty.rs` carries hunt-only marker errnos that say where a spawn died:
//!
//! | errno | counter | meaning |
//! |---|---|---|
//! | `ENOTRECOVERABLE` | `setsid` | `setsid` failed |
//! | `EOWNERDEAD` | `fd0_invalid` | fd 0 was not a valid descriptor |
//! | `ENOTSUP` | `revoked` | fd 0 valid, `TIOCSCTTY` failed with `EBADF` |
//! | `EBADF` | `ebadf_plain` | std's own `dup2` failed |
//! | anything else | `other` | including a launch that never reached a terminal state |
//!
//! `HUNT_THREADS` (default 8) and `HUNT_LAUNCHES` (per thread, default 400)
//! size the run; `OMNIFRONS_HUNT_HOLD_MASTER=1` makes the supervisor keep
//! the master open until the child is reaped. One line, raw on fd 2:
//! `pty-revoke-volume os=<os> hold_master=<0|1> launches=<n> spawn_errors=<n>
//! revoked=<n> fd0_invalid=<n> setsid=<n> ebadf_plain=<n> other=<n> lost=<n>
//! slowest_spawn_ms=<n>`. Only "every launch reported" is asserted.

#![cfg(unix)]

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nix::libc;
use omnifrons_app::{
    EnvPlan, ExecHandle, FramePayload, LaunchPlan, OutputStream, ProcessOutput, ProcessStatus,
    ProcessSupervisor, ProcessTerminalState, StdinPlan, WorkspaceRoot,
};
use omnifrons_domain::adapter::TransportClass;
use omnifrons_domain::scope::ScopeMode;
use omnifrons_supervisor::TokioProcessSupervisor;

/// The last line `fake-agent --pty-report` prints begins with this.
const LAST_LINE: &str = "env-keys";
const PER_CHILD_DEADLINE: Duration = Duration::from_secs(30);

fn env_count(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[derive(Clone, Copy)]
enum Verdict {
    Delivered,
    Lost,
    Revoked,
    Fd0Invalid,
    Setsid,
    EbadfPlain,
    /// A spawn error with no marker.
    Other,
    /// The spawn worked but the child never reported a clean exit.
    Unsettled,
}

struct Launched {
    verdict: Verdict,
    spawn: Duration,
}

/// Which marker an error message carries (`... (os error <n>)`).
fn classify(message: &str) -> Verdict {
    let code = message
        .rsplit("os error ")
        .next()
        .and_then(|tail| tail.trim_end_matches(')').parse::<i32>().ok());
    match code {
        Some(libc::ENOTRECOVERABLE) => Verdict::Setsid,
        Some(libc::EOWNERDEAD) => Verdict::Fd0Invalid,
        Some(libc::ENOTSUP) => Verdict::Revoked,
        Some(libc::EBADF) => Verdict::EbadfPlain,
        _ => Verdict::Other,
    }
}

fn launch(supervisor: &mut TokioProcessSupervisor, label: &str) -> Launched {
    let dir = std::env::temp_dir().join(format!(
        "omnifrons-revoke-volume-{}-{label}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("failed to create the test workspace directory");
    let program = std::fs::canonicalize(env!("CARGO_BIN_EXE_fake-agent"))
        .expect("the fixture must canonicalize");
    let file = std::fs::File::open(&program).expect("opening the fixture must succeed");
    let plan = LaunchPlan {
        argv: vec!["--pty-report".to_string()],
        env: EnvPlan::new(&[]).expect("an empty declared-key list can never be secret-shaped"),
        cwd: WorkspaceRoot::new(&dir).expect("the created dir must be a valid workspace"),
        stdin: StdinPlan::Null,
        prompt: None,
        scope_mode: ScopeMode::Advisory,
        transport: TransportClass::Pty,
        output_dir: None,
    };

    let began = Instant::now();
    let spawned = supervisor.spawn_approved(ExecHandle::File(file), PathBuf::from(&program), &plan);
    let spawn = began.elapsed();
    let verdict = match spawned {
        Err(error) => {
            let message = error.to_string();
            let verdict = classify(&message);
            let _ = nix::unistd::write(
                io::stderr(),
                format!("\npty-revoke-volume-error label={label} message={message:?}\n").as_bytes(),
            );
            verdict
        }
        Ok(id) => settle(supervisor, id),
    };
    let _ = std::fs::remove_dir_all(&dir);
    Launched { verdict, spawn }
}

/// Waits the child out and reports whether its last line arrived.
fn settle(supervisor: &mut TokioProcessSupervisor, id: omnifrons_app::ProcessId) -> Verdict {
    let Ok(frames) = supervisor.subscribe(id) else {
        return Verdict::Unsettled;
    };
    let deadline = Instant::now() + PER_CHILD_DEADLINE;
    let state = loop {
        match supervisor.observe(id) {
            Some(ProcessStatus::Terminal(state)) => break state,
            _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => return Verdict::Unsettled,
        }
    };
    if state != (ProcessTerminalState::Exited { code: Some(0) }) {
        return Verdict::Unsettled;
    }
    let mut has_last_line = false;
    for frame in &frames {
        if let FramePayload::Text {
            stream: OutputStream::Stdout,
            text,
            ..
        } = frame.payload
        {
            has_last_line |= text.starts_with(LAST_LINE);
        }
    }
    if has_last_line {
        Verdict::Delivered
    } else {
        Verdict::Lost
    }
}

#[test]
#[ignore = "hunt only: run by .github/workflows/pty-revoke-race-hunt.yml"]
fn revoke_race_volume() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .try_init();
    let threads = env_count("HUNT_THREADS", 8);
    let per_thread = env_count("HUNT_LAUNCHES", 400);
    let hold = std::env::var("OMNIFRONS_HUNT_HOLD_MASTER").is_ok_and(|value| value == "1");
    let supervisor = TokioProcessSupervisor::new();
    let workers: Vec<std::thread::JoinHandle<Vec<Launched>>> = (0..threads)
        .map(|thread| {
            let mut handle = supervisor.clone();
            std::thread::spawn(move || {
                (0..per_thread)
                    .map(|n| launch(&mut handle, &format!("t{thread}-{n}")))
                    .collect()
            })
        })
        .collect();

    let mut counts = [0_usize; 8];
    let mut launches = 0;
    let mut slowest = Duration::ZERO;
    for worker in workers {
        for launched in worker.join().expect("a launching thread must not panic") {
            launches += 1;
            counts[launched.verdict as usize] += 1;
            slowest = slowest.max(launched.spawn);
        }
    }
    let [
        _delivered,
        lost,
        revoked,
        fd0_invalid,
        setsid,
        ebadf_plain,
        other_error,
        unsettled,
    ] = counts;
    let spawn_errors = revoked + fd0_invalid + setsid + ebadf_plain + other_error;
    let other = other_error + unsettled;
    let line = format!(
        "\npty-revoke-volume os={} hold_master={} launches={launches} spawn_errors={spawn_errors} \
         revoked={revoked} fd0_invalid={fd0_invalid} setsid={setsid} ebadf_plain={ebadf_plain} \
         other={other} lost={lost} slowest_spawn_ms={}\n",
        std::env::consts::OS,
        u8::from(hold),
        slowest.as_millis()
    );
    let _ = nix::unistd::write(io::stderr(), line.as_bytes());
    assert_eq!(launches, threads * per_thread, "every launch must report");
}
