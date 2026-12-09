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
use std::process::{Child, Command, Stdio};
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
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub(crate) fn success(&self) -> bool {
        self.code == Some(0)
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
        if args.is_empty() {
            return Err(BlobStoreError::Unavailable);
        }
        owner_only_builder(true)
            .create(&self.cache_dir)
            .map_err(|_| BlobStoreError::Unavailable)?;
        let deadline = Instant::now()
            + match class {
                Class::Quick => self.limits.deadline,
                Class::Transfer => self.limits.transfer_deadline,
            };
        let _serial = CLI_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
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
        let code = loop {
            if stdout.drain().and_then(|()| stderr.drain()).is_err() {
                return Err(stop(&mut child));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() >= deadline => return Err(stop(&mut child)),
                Ok(None) => thread::sleep(Duration::from_millis(2)),
                Err(_) => return Err(stop(&mut child)),
            }
        };
        let grace = Instant::now() + PIPE_GRACE;
        if stdout
            .finish(grace)
            .and_then(|()| stderr.finish(grace))
            .is_err()
        {
            kill_leftovers(&child);
            return Err(BlobStoreError::Unavailable);
        }
        if !(stdout.closed && stderr.closed) {
            kill_leftovers(&child);
        }
        Ok(Output {
            code,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        })
    }
}

/// Kill the call (and, on Unix, its group), reap it, and say why.
fn stop(child: &mut Child) -> BlobStoreError {
    #[cfg(unix)]
    kill_group(child);
    let _ = child.kill();
    let _ = child.wait();
    BlobStoreError::Unavailable
}

fn kill_leftovers(child: &Child) {
    #[cfg(unix)]
    kill_group(child);
    #[cfg(not(unix))]
    let _ = child;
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
}
