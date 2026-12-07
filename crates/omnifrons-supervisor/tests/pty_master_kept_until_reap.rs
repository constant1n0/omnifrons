//! A PTY run keeps its pseudo-terminal pair until its child is reaped.
//!
//! On macOS a session leader's exit closes its descriptors, waits for its
//! terminal's output to drain, and only then revokes that terminal. The
//! master reaches end of input inside that revoke, so the supervisor used
//! to close it while the child was still exiting. Another `openpty` could
//! then be handed the same pair, and the end of the revoke left the new
//! slave dead: the next child's `TIOCSCTTY` failed with `EBADF` on a valid
//! descriptor, and its spawn with `Bad file descriptor`. A measurement on
//! macOS CI (PR #250) saw it once in 320 000 launches with the master
//! closed at end of input, and never in 320 000 with it kept until reap.
//!
//! That race sits inside the kernel's exit and cannot be triggered on
//! demand, so this file pins the invariant that closes it instead: while
//! the child is not reaped, no other `openpty` gets its pair, and once it
//! is reaped no master descriptor of it is left open (checked on Linux,
//! which lists descriptors under `/proc`). The child prints its terminal's name,
//! closes every descriptor on it, and keeps running. On Linux the master
//! reaches end of input at that close, long before the reap, so this is
//! where the unfixed supervisor fails the first assertion. On macOS the
//! child's session keeps the terminal open while the child lives, so there
//! the test passes with or without the fix.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use omnifrons_app::{
    EnvPlan, ExecHandle, FramePayload, LaunchPlan, OutputFrame, OutputStream, ProcessId,
    ProcessOutput, ProcessStatus, ProcessSupervisor, StdinPlan, WorkspaceRoot,
};
use omnifrons_domain::adapter::TransportClass;
use omnifrons_domain::scope::ScopeMode;
use omnifrons_supervisor::TokioProcessSupervisor;

/// Prints the terminal's name, closes every descriptor on it, and keeps
/// running without it. Absolute paths: the launch's environment is empty.
const SCRIPT: &str = "/usr/bin/tty; exec </dev/null >/dev/null 2>&1; exec /bin/sleep 30";
/// How long new pseudo-terminals are opened while the child runs without
/// its terminal. The unfixed supervisor releases the pair within
/// milliseconds of the close.
const WATCH: Duration = Duration::from_millis(1500);
/// Generous headroom for the name to arrive, for the pair to be free again
/// after the reap, and for the terminal entry to lapse; a passing run
/// never approaches it.
const DEADLINE: Duration = Duration::from_secs(10);
/// Pairs held open at once while looking for one name.
const MAX_PAIRS: usize = 256;

/// Serializes this file's tests: one's spawn could otherwise take the pair
/// the other is waiting to see free again.
fn exclusive_ptys() -> MutexGuard<'static, ()> {
    static PTYS: Mutex<()> = Mutex::new(());
    PTYS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running [`SCRIPT`] child, its frames, its workspace, and the name of
/// the terminal it has closed.
struct Detached {
    id: ProcessId,
    frames: Receiver<OutputFrame>,
    dir: PathBuf,
    name: String,
}

fn detached_child(supervisor: &mut TokioProcessSupervisor, label: &str) -> Detached {
    let dir = std::env::temp_dir().join(format!(
        "omnifrons-master-kept-{}-{label}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("failed to create the test workspace directory");
    let sh = std::fs::canonicalize("/bin/sh").expect("/bin/sh must canonicalize");
    let file = std::fs::File::open(&sh).expect("opening /bin/sh must succeed");
    let plan = LaunchPlan {
        argv: vec!["-c".to_string(), SCRIPT.to_string()],
        env: EnvPlan::new(&[]).expect("an empty declared-key list can never be secret-shaped"),
        cwd: WorkspaceRoot::new(&dir).expect("the created dir must be a valid workspace"),
        stdin: StdinPlan::Null,
        prompt: None,
        scope_mode: ScopeMode::Advisory,
        transport: TransportClass::Pty,
        output_dir: None,
    };
    let id = supervisor
        .spawn_approved(ExecHandle::File(file), PathBuf::from(&sh), &plan)
        .expect("spawning sh on a pty must succeed");
    let frames = supervisor.subscribe(id).expect("subscribe must succeed");
    let name = terminal_name(&frames);
    Detached {
        id,
        frames,
        dir,
        name,
    }
}

/// The number at the end of a terminal name (`/dev/pts/3`, `/dev/ttys003`).
fn number(name: &str) -> u32 {
    let start = name
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |index| index + 1);
    name[start..]
        .parse()
        .unwrap_or_else(|_| panic!("`{name}` must end with a number"))
}

/// Whether `openpty` hands out `child`'s pair now. Pairs are opened and
/// kept open until one is `child`'s or numbered past it, so each `openpty`
/// gets the next free number and a lower free one cannot hide `child`'s.
/// Every pair is closed again before this returns.
fn handed_out(child: &str) -> bool {
    let target = number(child);
    let mut held = Vec::new();
    for _ in 0..MAX_PAIRS {
        let pair = nix::pty::openpty(None, None).expect("openpty must succeed");
        let name = nix::unistd::ttyname(&pair.slave).expect("a new slave must have a name");
        let name = name.to_string_lossy().into_owned();
        if name == child {
            return true;
        }
        let past = number(&name) > target;
        held.push(pair);
        if past {
            return false;
        }
    }
    false
}

/// How many pty master descriptors this process holds, the supervisor's
/// included (Linux: listed under `/proc`; macOS has no `/proc`).
#[cfg(target_os = "linux")]
fn open_pty_masters() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("/proc/self/fd must be readable")
        .filter_map(Result::ok)
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter(|target| target.to_string_lossy().contains("ptmx"))
        .count()
}

/// The first stdout line that names a terminal.
fn terminal_name(frames: &Receiver<OutputFrame>) -> String {
    let end = Instant::now() + DEADLINE;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let frame = frames
            .recv_timeout(left)
            .expect("the child must print its terminal's name in time");
        if let FramePayload::Text {
            stream: OutputStream::Stdout,
            text,
            ..
        } = frame.payload
            && text.starts_with("/dev/")
        {
            return text;
        }
    }
}

/// Waits for the run's `State` frame: by then its readers have ended and
/// its child is reaped.
fn wait_for_state(frames: &Receiver<OutputFrame>) {
    let end = Instant::now() + DEADLINE;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let frame = frames
            .recv_timeout(left)
            .expect("the run must deliver its state frame in time");
        if matches!(frame.payload, FramePayload::State(_)) {
            return;
        }
    }
}

#[test]
fn a_pty_pair_is_not_handed_out_again_before_its_child_is_reaped() {
    let _ptys = exclusive_ptys();
    #[cfg(target_os = "linux")]
    let baseline = open_pty_masters();
    let mut supervisor = TokioProcessSupervisor::new();
    let child = detached_child(&mut supervisor, "pair");

    let end = Instant::now() + WATCH;
    let mut rounds = 0_u32;
    while Instant::now() < end {
        assert!(
            !handed_out(&child.name),
            "{} was handed to a new pseudo-terminal while its child was still running \
             (round {rounds})",
            child.name
        );
        rounds += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        supervisor.observe(child.id),
        Some(ProcessStatus::Running),
        "the child must outlive the watch"
    );
    #[cfg(target_os = "linux")]
    assert!(
        open_pty_masters() > baseline,
        "the running child's pair must still be held by this process"
    );

    supervisor
        .stop(child.id, Duration::from_millis(500))
        .expect("stopping the child must succeed");
    wait_for_state(&child.frames);
    // Counted in this process rather than by asking `openpty` for the pair
    // again: another process on the host may take a freed number first.
    #[cfg(target_os = "linux")]
    {
        let end = Instant::now() + DEADLINE;
        while open_pty_masters() != baseline {
            assert!(
                Instant::now() < end,
                "{} must be released once its child is reaped",
                child.name
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = std::fs::remove_dir_all(&child.dir);
}

/// Keeping the pair changes nothing for input: a terminal its running
/// child has closed takes no input, as before. Linux only: there the
/// master reaches end of input at that close; on macOS the child's session
/// keeps the terminal open while the child lives.
#[cfg(target_os = "linux")]
#[test]
fn a_terminal_its_running_child_has_closed_takes_no_input() {
    use omnifrons_domain::terminal_input::{TerminalInput, TypedLine};
    use omnifrons_supervisor::SendInputError;

    let _ptys = exclusive_ptys();
    let mut supervisor = TokioProcessSupervisor::new();
    let child = detached_child(&mut supervisor, "input");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a current-thread runtime must build");
    let input = TerminalInput::Line(TypedLine::new("late").expect("a typeable line"));

    let end = Instant::now() + DEADLINE;
    loop {
        match runtime.block_on(supervisor.send_input(child.id, &input)) {
            Err(SendInputError::Unavailable) => break,
            other => assert!(
                Instant::now() < end,
                "{} took input long after its child closed it: {other:?}",
                child.name
            ),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        supervisor.observe(child.id),
        Some(ProcessStatus::Running),
        "the child must still be running"
    );

    supervisor
        .stop(child.id, Duration::from_millis(500))
        .expect("stopping the child must succeed");
    let _ = std::fs::remove_dir_all(&child.dir);
}
