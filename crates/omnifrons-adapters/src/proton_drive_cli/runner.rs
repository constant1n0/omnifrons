//! Running the approved `proton-drive` binary: its absolute path as given
//! (never looked up in `PATH`), always with arguments (the binary with none
//! starts a REPL), a scrubbed environment, no stdin, capped stdout and
//! stderr, a deadline that kills the call, and one call at a time per
//! process.
//!
//! One call at a time because nothing locks the CLI's session: a token
//! refresh writes the secret store, and a refresh that fails with a 4xx
//! signs the user out, so two concurrent calls can race into a sign-out
//! (L3, odd/tasks/proton-drive-provider.md). The lock covers only this
//! process; another process using the same session is outside this
//! adapter's reach.
//!
//! The deadline of a call starts when the call holds that lock, never
//! before: time spent queued behind another call (an upload can hold the
//! lock for hours) is not the call's own time, and a quick call must not be
//! killed the moment it finally starts.
//!
//! Signals to the call's process group, and the pid-reuse rule. The exit of
//! the child is detected with `waitid(P_PID, WEXITED | WNOHANG | WNOWAIT)`,
//! which reports the exit without reaping: the child stays a zombie, so its
//! pid, and therefore the process-group id equal to it, cannot be reused by
//! an unrelated process. While it is unreaped the whole group gets SIGKILL
//! (the deadline, an over-cap output, a wait error, and a clean exit alike),
//! which ends any descendant still holding the pipes or the session; only
//! then is the child reaped with `try_wait`. A group is never signalled after
//! the reap. Where `nix` has no `waitid` (macOS) the exit is seen with
//! `try_wait` alone, which reaps, so a descendant that outlives the child is
//! not killed there: the call waits [`PIPE_GRACE`] for the pipes, returns what
//! it read, and leaves that process alone. Windows has no process group here
//! and keeps that path.
//!
//! The wait for the child does not spin: it blocks on the stdout channel for
//! a step that starts at [`MIN_POLL`] (2 ms), doubles while the call is
//! silent up to [`MAX_POLL`] (50 ms) and returns to the minimum on any
//! output. The exit of the child is therefore seen within 50 ms, and the
//! step is clamped to the time left, so the deadline is exact to the
//! scheduler. Output arriving on stdout wakes the wait at once; the output
//! caps are checked as each chunk is taken.
//!
//! A call may also carry a [`Watch`]: a directory whose total file size the
//! call polls while the CLI runs (at most every [`WATCH_EVERY`], and once more
//! after the exit). A size past the watch's bound kills the group exactly as
//! the deadline does, and the call returns `Output { exceeded: true, .. }`;
//! what the CLI wrote is the caller's to remove.
//!
//! The environment is cleared, then only these reach the CLI. `HOME` (and on
//! Windows `USERPROFILE`, `HOMEDRIVE`/`HOMEPATH`, `SYSTEMROOT`),
//! `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` are what the keychain
//! store needs to reach the platform secret service. `PATH` is deliberately
//! not forwarded: with `PROTON_DRIVE_CREDENTIALS_STORE=keychain` the CLI
//! talks to the secret service in process (`Bun.secrets`), and `PATH` only
//! serves the `pass` store and `xdg-open` for `auth login`, neither of which
//! this adapter uses. Pinned on every call: `PROTON_DRIVE_CREDENTIALS_STORE=
//! keychain`, `PROTON_DRIVE_LOG_LEVEL=ERROR` (the default is DEBUG, and the
//! log can hold paths), `PROTON_DRIVE_CACHE_DIR=<the cache directory>`, and
//! `LC_ALL=C`. `PROTON_DRIVE_BASE_URL`, `PROTON_DRIVE_UNSAFE_CACHE` and every
//! other `PROTON_DRIVE_*` variable are never forwarded.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use omnifrons_app::blob_store::BlobStoreError;

/// The variables forwarded when the process has them.
const INHERITED: [&str; 7] = [
    "HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "SYSTEMROOT",
];

/// The most stderr a call may write; stderr is only classified, never kept.
const STDERR_LIMIT: usize = 1024 * 1024;
const CHANNEL_CHUNKS: usize = 16;
const CHUNK_BYTES: usize = 64 * 1024;
/// How long an exited call waits for its pipes to reach end-of-file.
const PIPE_GRACE: Duration = Duration::from_secs(2);
/// The first wait step of a call, and the step after any output.
const MIN_POLL: Duration = Duration::from_millis(2);
/// The longest wait step of a silent call.
const MAX_POLL: Duration = Duration::from_millis(50);
/// How often a call's [`Watch`] is measured.
const WATCH_EVERY: Duration = Duration::from_millis(10);

/// The process-wide lock behind "one CLI call at a time".
static CLI_LOCK: Mutex<()> = Mutex::new(());

/// The bounds on a CLI call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliLimits {
    /// The deadline of a call that answers quickly (`list`, `create-folder`,
    /// `trash`).
    pub deadline: Duration,
    /// The deadline of an `upload` or `download`, which move the bytes.
    pub transfer_deadline: Duration,
    /// The most stdout a call may write: a folder listing is the largest.
    pub stdout_limit: usize,
}

impl Default for CliLimits {
    fn default() -> Self {
        Self {
            deadline: Duration::from_secs(120),
            transfer_deadline: Duration::from_hours(6),
            stdout_limit: 16 * 1024 * 1024,
        }
    }
}

/// Which deadline a call gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Quick,
    Transfer,
}

/// A call that ran to completion, successfully or not. Not `Debug`: its
/// stderr is never to be printed.
pub(crate) struct Output {
    /// The exit code; `None` when a signal ended the call, or when the
    /// call was killed for exceeding its [`Watch`].
    pub code: Option<i32>,
    /// The call was killed because the watched directory grew past its
    /// bound; its other fields are then partial.
    pub exceeded: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub(crate) fn success(&self) -> bool {
        !self.exceeded && self.code == Some(0)
    }
}

/// A bound on what a call writes: the call is killed once the files under
/// `dir` total more than `max_bytes`.
#[derive(Debug)]
struct Watch {
    dir: PathBuf,
    max_bytes: u64,
}

impl Watch {
    /// Whether the files under the directory (two levels at most) total more
    /// than the bound. A directory that cannot be read counts as within it.
    fn exceeded(&self) -> bool {
        let mut total = 0_u64;
        let mut pending = vec![(self.dir.clone(), 0_u8)];
        while let Some((dir, depth)) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.is_file() {
                    // The size through an open handle: Windows keeps a stale
                    // directory-entry size for a file another process is
                    // still writing, so the listing alone would miss growth.
                    let current = std::fs::File::open(entry.path())
                        .and_then(|file| file.metadata())
                        .map_or(0, |live| live.len());
                    total = total.saturating_add(current.max(metadata.len()));
                    if total > self.max_bytes {
                        return true;
                    }
                } else if metadata.is_dir() && depth < 2 {
                    pending.push((entry.path(), depth + 1));
                }
            }
        }
        false
    }
}

pub(crate) struct Runner {
    binary: PathBuf,
    cache_dir: PathBuf,
    limits: CliLimits,
    environment: Vec<(OsString, OsString)>,
}

/// The environment of a call: the allowlisted entries of `source`, then the
/// pinned ones.
pub(crate) fn build_environment(
    source: impl IntoIterator<Item = (OsString, OsString)>,
    cache_dir: &Path,
) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = source
        .into_iter()
        .filter(|(key, _)| INHERITED.iter().any(|known| OsStr::new(known) == key))
        .collect();
    environment.extend([
        ("PROTON_DRIVE_CREDENTIALS_STORE".into(), "keychain".into()),
        ("PROTON_DRIVE_LOG_LEVEL".into(), "ERROR".into()),
        (
            "PROTON_DRIVE_CACHE_DIR".into(),
            cache_dir.as_os_str().into(),
        ),
        ("LC_ALL".into(), "C".into()),
    ]);
    environment
}

/// A directory builder that creates owner-only (`0700`) directories on
/// Unix; elsewhere the platform default. `recursive` also creates parents.
pub(crate) fn owner_only_builder(recursive: bool) -> std::fs::DirBuilder {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

impl Runner {
    pub(crate) fn new(binary: PathBuf, cache_dir: PathBuf, limits: CliLimits) -> Self {
        let environment = build_environment(std::env::vars_os(), &cache_dir);
        Self {
            binary,
            cache_dir,
            limits,
            environment,
        }
    }

    /// Run the binary with `args` (never empty: the binary with no
    /// arguments starts a REPL). A non-zero exit is an `Ok(Output)`; a spawn
    /// failure, a deadline, or output past a cap is
    /// [`BlobStoreError::Unavailable`].
    pub(crate) fn run(&self, args: &[OsString], class: Class) -> Result<Output, BlobStoreError> {
        self.run_watched(args, class, None)
    }

    /// [`Self::run`] bounded by `bound`, a directory and the most bytes the
    /// files under it may total while the call runs: a call that outgrows it
    /// is killed and returned as an `Ok(Output)` with `exceeded` set.
    pub(crate) fn run_within(
        &self,
        args: &[OsString],
        class: Class,
        bound: (&Path, u64),
    ) -> Result<Output, BlobStoreError> {
        let watch = Watch {
            dir: bound.0.to_path_buf(),
            max_bytes: bound.1,
        };
        self.run_watched(args, class, Some(&watch))
    }

    fn run_watched(
        &self,
        args: &[OsString],
        class: Class,
        watch: Option<&Watch>,
    ) -> Result<Output, BlobStoreError> {
        if args.is_empty() {
            return Err(BlobStoreError::Unavailable);
        }
        owner_only_builder(true)
            .create(&self.cache_dir)
            .map_err(|_| BlobStoreError::Unavailable)?;
        let _serial = CLI_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // After the lock, so the time spent queued is not this call's.
        let deadline = Instant::now()
            + match class {
                Class::Quick => self.limits.deadline,
                Class::Transfer => self.limits.transfer_deadline,
            };
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(&self.cache_dir)
            .env_clear()
            .envs(self.environment.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group, so the deadline kills what it started.
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: a desktop app must not flash a console.
            command.creation_flags(0x0800_0000);
        }
        let spawned = {
            let _spawn = omnifrons_app::spawn_lock::spawn_lock();
            command.spawn()
        };
        let mut child = spawned.map_err(|_| BlobStoreError::Unavailable)?;
        let mut stdout = Pipe::new(read_pipe(child.stdout.take()), self.limits.stdout_limit);
        let mut stderr = Pipe::new(read_pipe(child.stderr.take()), STDERR_LIMIT);
        let mut step = MIN_POLL;
        let mut seen = 0;
        let mut next_watch = Instant::now();
        let code = loop {
            if stdout.drain().and_then(|()| stderr.drain()).is_err() {
                return Err(stop(&mut child));
            }
            match exit_status(&mut child) {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {}
                Err(_) => return Err(stop(&mut child)),
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(stop(&mut child));
            }
            if let Some(watch) = watch.filter(|_| now >= next_watch) {
                if watch.exceeded() {
                    return Ok(killed_over_bound(&mut child));
                }
                next_watch = now + WATCH_EVERY;
            }
            let received = stdout.bytes.len() + stderr.bytes.len();
            step = if received == seen {
                (step * 2).min(MAX_POLL)
            } else {
                MIN_POLL
            };
            seen = received;
            if stdout.wait(step.min(deadline - now)).is_err() {
                return Err(stop(&mut child));
            }
        };
        // The child is reaped: its group is never signalled from here on
        // (on Unix with `waitid`, the group was killed before the reap).
        // A last measure: a call that wrote it all between two polls.
        if watch.is_some_and(Watch::exceeded) {
            return Ok(over_bound());
        }
        let grace = Instant::now() + PIPE_GRACE;
        if stdout
            .finish(grace)
            .and_then(|()| stderr.finish(grace))
            .is_err()
        {
            return Err(BlobStoreError::Unavailable);
        }
        Ok(Output {
            code,
            exceeded: false,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        })
    }
}

/// Kill a call that outgrew its [`Watch`] and describe it.
fn killed_over_bound(child: &mut Child) -> Output {
    let _ = stop(child);
    over_bound()
}

fn over_bound() -> Output {
    Output {
        code: None,
        exceeded: true,
        stdout: Vec::new(),
        stderr: Vec::new(),
    }
}

/// Kill the call (and, on Unix, its group), reap it, and say why. Only for a
/// child that is not yet reaped: the group id is still its own.
fn stop(child: &mut Child) -> BlobStoreError {
    #[cfg(unix)]
    kill_group(child);
    let _ = child.kill();
    let _ = child.wait();
    BlobStoreError::Unavailable
}

/// Whether the child has exited, reaping it only when its group is safe to
/// leave. With `waitid` the exit is seen first without reaping, the group is
/// killed while the child is a zombie (its pid cannot be reused), and then the
/// child is reaped.
fn exit_status(child: &mut Child) -> std::io::Result<Option<ExitStatus>> {
    #[cfg(any(target_os = "android", target_os = "freebsd", target_os = "linux",))]
    {
        use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
        let pid = nix::unistd::Pid::from_raw(
            i32::try_from(child.id()).map_err(|_| std::io::ErrorKind::InvalidInput)?,
        );
        let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
        match waitid(Id::Pid(pid), flags) {
            Ok(WaitStatus::StillAlive) | Err(nix::errno::Errno::EINTR) => return Ok(None),
            Ok(_) => kill_group(child),
            Err(errno) => return Err(std::io::Error::from(errno)),
        }
    }
    child.try_wait()
}

#[cfg(unix)]
fn kill_group(child: &Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

/// A thread that reads `pipe` and sends each chunk over a bounded channel
/// (the child waits when the call has not taken them); it disconnects at
/// end-of-file.
fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::sync_channel(CHANNEL_CHUNKS);
    if let Some(mut pipe) = pipe {
        thread::spawn(move || {
            let mut buffer = vec![0; CHUNK_BYTES];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if sender.send(buffer[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
    }
    receiver
}

/// One output pipe as the call collects it: never more than its limit.
struct Pipe {
    receiver: mpsc::Receiver<Vec<u8>>,
    limit: usize,
    bytes: Vec<u8>,
    closed: bool,
}

struct OverLimit;

impl Pipe {
    const fn new(receiver: mpsc::Receiver<Vec<u8>>, limit: usize) -> Self {
        Self {
            receiver,
            limit,
            bytes: Vec::new(),
            closed: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), OverLimit> {
        if chunk.len() > self.limit - self.bytes.len() {
            return Err(OverLimit);
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    fn drain(&mut self) -> Result<(), OverLimit> {
        while !self.closed {
            match self.receiver.try_recv() {
                Ok(chunk) => self.push(&chunk)?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.closed = true,
            }
        }
        Ok(())
    }

    /// Wait up to `step` for the next chunk (or for end-of-file).
    fn wait(&mut self, step: Duration) -> Result<(), OverLimit> {
        if self.closed {
            thread::sleep(step);
            return Ok(());
        }
        match self.receiver.recv_timeout(step) {
            Ok(chunk) => self.push(&chunk),
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) => Ok(()),
        }
    }

    fn finish(&mut self, until: Instant) -> Result<(), OverLimit> {
        while !self.closed {
            match self
                .receiver
                .recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                Ok(chunk) => self.push(&chunk)?,
                Err(RecvTimeoutError::Disconnected) => self.closed = true,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::build_environment;
    #[cfg(target_os = "linux")]
    use super::{Class, CliLimits, Runner};

    fn pair(key: &str, value: &str) -> (OsString, OsString) {
        (OsString::from(key), OsString::from(value))
    }

    /// Only the allowlist and the pinned variables survive; the forbidden
    /// `PROTON_DRIVE_*` ones, `PATH`, and anything else are dropped, and a
    /// forwarded value never overrides a pinned one.
    #[test]
    fn the_environment_keeps_the_allowlist_and_pins_the_rest() {
        let source = [
            pair("HOME", "/home/user"),
            pair("XDG_RUNTIME_DIR", "/run/user/1000"),
            pair("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            pair("PATH", "/usr/bin"),
            pair("PROTON_DRIVE_BASE_URL", "evil.example"),
            pair("PROTON_DRIVE_UNSAFE_CACHE", "1"),
            pair("PROTON_DRIVE_CREDENTIALS_STORE", "unsafe_file"),
            pair("PROTON_DRIVE_LOG_LEVEL", "DEBUG"),
            pair("PROTON_DRIVE_CACHE_DIR", "/elsewhere"),
            pair("PROTON_DRIVE_ANYTHING", "x"),
            pair("SSH_AUTH_SOCK", "/tmp/agent"),
        ];

        let mut environment = build_environment(source, Path::new("/cache"));
        environment.sort();

        let expected = [
            pair("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            pair("HOME", "/home/user"),
            pair("LC_ALL", "C"),
            pair("PROTON_DRIVE_CACHE_DIR", "/cache"),
            pair("PROTON_DRIVE_CREDENTIALS_STORE", "keychain"),
            pair("PROTON_DRIVE_LOG_LEVEL", "ERROR"),
            pair("XDG_RUNTIME_DIR", "/run/user/1000"),
        ];
        assert_eq!(environment, expected);
    }

    /// A process that outlives the child and holds its pipes is killed with
    /// the child's group while the child is still unreaped (its pid, and the
    /// group id, cannot be reused), so the call returns at once and the
    /// leftover is gone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_left_holding_the_pipes_is_killed_with_the_group() {
        let dir = std::env::temp_dir().join(format!("omnifrons-runner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let pid_file = dir.join("leftover.pid");
        let runner = Runner::new(
            std::path::PathBuf::from("/bin/sh"),
            dir.join("cache"),
            CliLimits::default(),
        );
        let script = format!("/bin/sleep 30 & echo $! > '{}'; exit 0", pid_file.display());

        let started = std::time::Instant::now();
        let output = runner
            .run(
                &[OsString::from("-c"), OsString::from(script)],
                Class::Quick,
            )
            .map_err(|_| "unavailable")
            .expect("the call ends with the child");
        let elapsed = started.elapsed();

        assert!(output.success());
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        let alive = || {
            let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            state.contains(") S ") || state.contains(") R ")
        };
        // The kill is synchronous; allow the kernel a moment to update /proc.
        let settle = std::time::Instant::now();
        while alive() && settle.elapsed() < std::time::Duration::from_secs(2) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let still_alive = alive();
        // Clean up first, whatever the assertions say.
        let _ = std::process::Command::new("/bin/kill")
            .arg(pid.to_string())
            .stderr(std::process::Stdio::null())
            .status();
        assert!(!still_alive, "the leftover must be killed with the group");
        // A generous bound, safe on a loaded CI runner: the call must end
        // long before the leftover's own 30 s sleep would.
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "the call returns once the group is killed: {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
