//! Running the installed `git`: explicit argv (never a shell), a bounded
//! environment, hooks disabled on every call, a deadline per call that
//! kills the child (and, on Unix, its whole process group), and stderr
//! scrubbed before it reaches an error value (ADR-0002 § Git, TM-001 §
//! Git).
//!
//! The spawn in [`Exec::run`] takes the process-wide spawn lock
//! (`omnifrons_app::spawn_lock`): a fork during a moment another thread
//! holds a descriptor that is not yet close-on-exec (the supervisor's
//! `openpty`, its sealed memfd, macOS `pipe`) would hand that descriptor
//! to `git` and everything `git` starts (ssh, credential helpers), however
//! close-on-exec this module's own pipes are; and on macOS std's own
//! `pipe` for this command has the same window in the other direction.
//! Only the spawn is under the lock, never the wait.
//!
//! Output is bounded while it is read, never after: each call has a
//! stdout limit and every call the same stderr limit ([`STDERR_LIMIT`]);
//! the pipes are drained through bounded channels, and the first byte
//! past a limit stops the call, kills it (with its process group on Unix)
//! and refuses with [`GitError::OutputTooLarge`]. The stdout limits:
//!
//! | Limit | Calls |
//! | --- | --- |
//! | [`DEFAULT_STDOUT_LIMIT`] (1 MiB) | every call not listed below: ids, one ref, one URL, the root commits, a push or fetch summary |
//! | [`LISTING_STDOUT_LIMIT`] (256 MiB) | listings that grow with the repository: `status`, `ls-tree -r`, `ls-files`, `check-attr`, `config --list`, a ref listing |
//! | [`REMOTE_LISTING_STDOUT_LIMIT`] (16 MiB) | `ls-remote`, whose size the remote decides |
//! | [`COMMIT_STDOUT_LIMIT`] (65 MiB) | `cat-file commit`: a handoff message's 64 MiB and the headers |
//! | the blob's size limit | `cat-file blob` |

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::error::GitError;

/// The environment variables a Git call inherits (when set): what Git
/// needs to find the user's configuration (`HOME`, `XDG_CONFIG_HOME`, and
/// on Windows `USERPROFILE`, `HOMEDRIVE`/`HOMEPATH`, `APPDATA`), its
/// helpers (`PATH`; `SYSTEMROOT`, without which Windows networking
/// fails), and the user's authentication (`SSH_AUTH_SOCK` for the SSH
/// agent; `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` for a
/// Secret Service credential helper). Nothing else reaches Git: not
/// `GIT_SSH`/`GIT_SSH_COMMAND`/`GIT_ASKPASS`, not `GIT_DIR`, not the app's
/// own variables.
pub const INHERITED_VARIABLES: [&str; 11] = [
    "HOME",
    "PATH",
    "XDG_CONFIG_HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "SYSTEMROOT",
    "SSH_AUTH_SOCK",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Variables every call sets, whatever the inherited values: C-locale
/// messages (so failures can be classified), no terminal prompt (a
/// missing credential fails instead of hanging), and no opportunistic
/// index refresh (`git status` would otherwise rewrite the user's index).
pub const FIXED_VARIABLES: [(&str, &str); 3] = [
    ("LC_ALL", "C"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
];

/// The inherited part of a Git call's environment: values for some of
/// [`INHERITED_VARIABLES`], read from the process or set by the caller
/// (a test points `HOME` at a temporary directory this way).
#[derive(Clone, Debug, Default)]
pub struct GitEnv {
    values: BTreeMap<&'static str, OsString>,
    skip_system_config: bool,
}

impl GitEnv {
    /// The allowlisted variables the current process has.
    #[must_use]
    pub fn from_process() -> Self {
        let values = INHERITED_VARIABLES
            .iter()
            .filter_map(|&key| std::env::var_os(key).map(|value| (key, value)))
            .collect();
        Self {
            values,
            skip_system_config: false,
        }
    }

    /// Set `key` to `value`. Refuses (returns `false`) a key outside
    /// [`INHERITED_VARIABLES`].
    pub fn set(&mut self, key: &str, value: impl Into<OsString>) -> bool {
        match INHERITED_VARIABLES.iter().find(|&&known| known == key) {
            Some(&known) => {
                self.values.insert(known, value.into());
                true
            }
            None => false,
        }
    }

    /// Make every call skip the system-wide configuration
    /// (`GIT_CONFIG_NOSYSTEM=1`), for a sandbox whose results must not
    /// depend on the machine's `/etc/gitconfig` (a test's: a runner's
    /// `credential.helper=osxkeychain` or `core.autocrlf=true` would show).
    /// The product never calls this: [`Self::from_process`] leaves the
    /// system configuration in force, as Git itself reads it, and the
    /// consent classification shows what it holds.
    pub fn skip_system_config(&mut self) {
        self.skip_system_config = true;
    }

    /// Drop `key`, so Git does not see it at all.
    pub fn remove(&mut self, key: &str) {
        self.values.retain(|&known, _| known != key);
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&OsStr> {
        self.values
            .iter()
            .find(|&(&known, _)| known == key)
            .map(|(_, value)| value.as_os_str())
    }
}

/// A directory this adapter created (owner-only on Unix) and removes when
/// dropped: the empty hooks directory, a temporary index's home.
pub(super) struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    /// A new, uniquely named directory under `root`. Never reuses one that
    /// already exists, so nobody can plant content in it beforehand.
    pub(super) fn create(root: &Path, label: &str) -> std::io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut last = None;
        for _ in 0..16 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                "omnifrons-git-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            let builder = owner_only_dir_builder();
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no unique scratch name")))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

/// A directory builder that creates owner-only (`0700`) directories on
/// Unix; elsewhere the platform default.
fn owner_only_dir_builder() -> std::fs::DirBuilder {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    }
    #[cfg(not(unix))]
    {
        std::fs::DirBuilder::new()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The most stderr an error value keeps, after scrubbing.
const STDERR_CAP: usize = 16 * 1024;
/// The most stderr any call may write: Git's own messages are short, so
/// more is a helper or a remote flooding it.
pub(super) const STDERR_LIMIT: usize = 1024 * 1024;
/// The stdout limit of a call that answers with a few lines.
pub(super) const DEFAULT_STDOUT_LIMIT: usize = 1024 * 1024;
/// The stdout limit of a listing that grows with the repository (about
/// two million paths).
pub(super) const LISTING_STDOUT_LIMIT: usize = 256 * 1024 * 1024;
/// The stdout limit of `ls-remote` (about 150,000 refs).
pub(super) const REMOTE_LISTING_STDOUT_LIMIT: usize = 16 * 1024 * 1024;
/// The stdout limit of `cat-file commit`: the largest handoff message a
/// receiver reads (64 MiB) and the commit's headers.
pub(super) const COMMIT_STDOUT_LIMIT: usize = 65 * 1024 * 1024;
/// How many chunks a pipe reader may have in flight: the reader waits
/// while the call has not taken them, so Git waits too.
const CHANNEL_CHUNKS: usize = 16;
/// The size of one chunk a pipe reader sends.
const CHUNK_BYTES: usize = 64 * 1024;
/// How long a call whose `git` has exited waits for its output pipes to
/// reach end-of-file. A process `git` started may outlive it and hold
/// them open (an ssh `ControlPersist` master, a helper's background
/// child); the call returns git's own result after this grace instead of
/// waiting for that process.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// One Git invocation: the argv after the adapter's own hardening options,
/// where it runs, per-call variables, optional stdin, and its deadline.
pub(super) struct Call<'a> {
    pub operation: &'static str,
    pub cwd: &'a Path,
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    /// The most stdout the call may write ([`DEFAULT_STDOUT_LIMIT`]
    /// unless set).
    pub stdout_limit: usize,
}

impl<'a> Call<'a> {
    pub(super) fn new(operation: &'static str, cwd: &'a Path, timeout: Duration) -> Self {
        Self {
            operation,
            cwd,
            args: Vec::new(),
            env: Vec::new(),
            stdin: None,
            timeout,
            stdout_limit: DEFAULT_STDOUT_LIMIT,
        }
    }

    /// The most stdout this call may write (see the module docs' table).
    pub(super) fn stdout_limit(mut self, limit: usize) -> Self {
        self.stdout_limit = limit;
        self
    }

    pub(super) fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub(super) fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub(super) fn env(mut self, key: &'static str, value: impl Into<OsString>) -> Self {
        self.env.push((key, value.into()));
        self
    }

    pub(super) fn stdin(mut self, bytes: Vec<u8>) -> Self {
        self.stdin = Some(bytes);
        self
    }
}

/// A call that ran to completion (successfully or not).
pub(super) struct Finished {
    pub operation: &'static str,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    /// Scrubbed and capped.
    pub stderr: String,
}

impl Finished {
    pub(super) fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// stdout as text, trailing newline removed.
    pub(super) fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout)
            .trim_end_matches(['\n', '\r'])
            .to_owned()
    }

    pub(super) fn into_failure(self) -> GitError {
        GitError::Failed {
            operation: self.operation,
            code: self.code,
            stderr: self.stderr,
        }
    }
}

/// The located `git`, its bounded environment, and the empty hooks
/// directory every call points `core.hooksPath` at.
pub(super) struct Exec {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    hooks: ScratchDir,
}

impl Exec {
    pub(super) fn new(program: PathBuf, env: &GitEnv, hooks: ScratchDir) -> Self {
        let mut pairs: Vec<(OsString, OsString)> = env
            .values
            .iter()
            .map(|(&key, value)| (OsString::from(key), value.clone()))
            .collect();
        pairs.extend(
            FIXED_VARIABLES
                .iter()
                .map(|&(key, value)| (OsString::from(key), OsString::from(value))),
        );
        if env.skip_system_config {
            pairs.push((OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")));
        }
        Self {
            program,
            env: pairs,
            hooks,
        }
    }

    pub(super) fn program(&self) -> &Path {
        &self.program
    }

    /// The options every call starts with: hooks pointed at an empty
    /// directory, no fsmonitor, no `ext::` transport, and no automatic
    /// gc/maintenance (which would start detached processes).
    fn hardening(&self) -> Vec<OsString> {
        let mut hooks = OsString::from("core.hooksPath=");
        hooks.push(self.hooks.path());
        let mut args = Vec::new();
        for setting in [
            hooks,
            OsString::from("core.fsmonitor=false"),
            OsString::from("protocol.ext.allow=never"),
            OsString::from("gc.auto=0"),
            OsString::from("maintenance.auto=false"),
        ] {
            args.push(OsString::from("-c"));
            args.push(setting);
        }
        args
    }

    /// Run `call` to completion or to its deadline. A non-zero exit is an
    /// `Ok(Finished)`; only a spawn/pipe failure or `git` still running at
    /// the deadline is an error. Once `git` has exited, its output is
    /// collected for at most [`PIPE_GRACE`] more, whatever the deadline.
    pub(super) fn run(&self, call: Call<'_>) -> Result<Finished, GitError> {
        let operation = call.operation;
        let deadline = Instant::now() + call.timeout;
        let mut command = Command::new(&self.program);
        command
            .args(self.hardening())
            .args(&call.args)
            .current_dir(call.cwd)
            .env_clear()
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .envs(call.env.iter().map(|(key, value)| (key, value)))
            .stdin(if call.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            // Its own process group, so the deadline kills ssh and the
            // credential helpers `git` started along with it.
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW: a desktop app must not flash a console.
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        // The one spawn site, under the process-wide spawn lock (module docs).
        let spawned = {
            let _spawn = omnifrons_app::spawn_lock::spawn_lock();
            command.spawn()
        };
        let mut child = spawned.map_err(|error| GitError::io(operation, &error))?;
        if let (Some(bytes), Some(mut pipe)) = (call.stdin, child.stdin.take()) {
            // A broken pipe means Git stopped reading; its exit status says why.
            thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
            });
        }
        let mut stdout = Stream::new(read_pipe(child.stdout.take()), "stdout", call.stdout_limit);
        let mut stderr = Stream::new(read_pipe(child.stderr.take()), "stderr", STDERR_LIMIT);
        let code = loop {
            if let Err(over) = stdout.drain().and_then(|()| stderr.drain()) {
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(over.into_error(operation));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() >= deadline => {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    return Err(GitError::TimedOut {
                        operation,
                        after: call.timeout,
                    });
                }
                Ok(None) => thread::sleep(Duration::from_millis(2)),
                Err(error) => {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    return Err(GitError::io(operation, &error));
                }
            }
        };
        // Git exited in time: its result stands, whatever still holds its
        // output. Everything git wrote is already in the pipes.
        let grace_until = Instant::now() + PIPE_GRACE;
        let collected = stdout
            .finish(grace_until)
            .and_then(|()| stderr.finish(grace_until));
        if let Err(over) = collected {
            kill_leftovers(&child);
            return Err(over.into_error(operation));
        }
        if !(stdout.closed && stderr.closed) {
            kill_leftovers(&child);
        }
        Ok(Finished {
            operation,
            code,
            stdout: stdout.bytes,
            stderr: scrub_stderr(&stderr.bytes),
        })
    }

    /// Run `call` and return its stdout, or the failure as an error.
    pub(super) fn run_ok(&self, call: Call<'_>) -> Result<Vec<u8>, GitError> {
        let finished = self.run(call)?;
        if finished.success() {
            Ok(finished.stdout)
        } else {
            Err(finished.into_failure())
        }
    }
}

/// A thread that reads `pipe` and sends each chunk as it arrives, over a
/// bounded channel (at most [`CHANNEL_CHUNKS`] chunks in flight: it waits
/// for the call to take them); the channel disconnects at end-of-file (at
/// once without a pipe), and the thread ends when the call drops it.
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

/// A stream that went past its limit.
struct OverLimit {
    stream: &'static str,
    limit: usize,
}

impl OverLimit {
    fn into_error(self, operation: &'static str) -> GitError {
        GitError::OutputTooLarge {
            operation,
            stream: self.stream,
            limit: self.limit,
        }
    }
}

/// One output pipe as the call collects it: never more than its limit.
struct Stream {
    receiver: mpsc::Receiver<Vec<u8>>,
    name: &'static str,
    limit: usize,
    bytes: Vec<u8>,
    /// End-of-file was seen.
    closed: bool,
}

impl Stream {
    const fn new(receiver: mpsc::Receiver<Vec<u8>>, name: &'static str, limit: usize) -> Self {
        Self {
            receiver,
            name,
            limit,
            bytes: Vec::new(),
            closed: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), OverLimit> {
        if chunk.len() > self.limit - self.bytes.len() {
            return Err(OverLimit {
                stream: self.name,
                limit: self.limit,
            });
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    /// Take every chunk that already arrived, without waiting.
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

    /// Take chunks until end-of-file or `until`.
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

/// Kill `child` and, on Unix, every process in its group (it leads its
/// own group, `process_group(0)`). On Windows only `git` itself is killed:
/// a job object would need a Windows API dependency this crate does not
/// take.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    kill_group(child);
    let _ = child.kill();
}

/// After `git` itself has exited, end what is left of its process group
/// on Unix (whatever still holds its output and did not leave the group).
/// On Windows nothing is left to address (see [`kill_tree`]).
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

/// `bytes` as text, secret-shaped values replaced, capped at
/// [`STDERR_CAP`] bytes (on a character boundary).
fn scrub_stderr(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut scrubbed = omnifrons_domain::redaction::scrub_secrets(text.trim_end());
    if scrubbed.len() > STDERR_CAP {
        let mut end = STDERR_CAP;
        while !scrubbed.is_char_boundary(end) {
            end -= 1;
        }
        scrubbed.truncate(end);
        scrubbed.push_str(" [truncated]");
    }
    scrubbed
}

/// The first `git` (`git.exe` on Windows) in `path`'s absolute entries.
/// Relative entries are skipped: they would resolve against whatever the
/// current directory happens to be.
pub(super) fn locate_program(path: Option<&OsStr>) -> Option<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}
