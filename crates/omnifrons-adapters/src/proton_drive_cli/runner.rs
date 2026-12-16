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
//! Which bytes run. On Linux the binary is read once, through the same
//! prober the launch gate uses ([`crate::FsExecutableProber`]), into a sealed
//! in-memory copy (a `memfd` with every write and resize sealed), and its
//! digest must equal the approved one: otherwise no call runs. Every call
//! then executes that copy through `/proc/self/fd/<n>`, made inheritable only
//! inside the process-wide spawn lock (threat-model PRC-6), so replacing the
//! file at the path after the check cannot change what runs (#274). On the
//! other platforms the binary is hashed at first use, and again before a
//! later spawn whenever its length or modification time changed; a digest
//! that is not the approved one refuses the spawn. The binary is still
//! spawned by its path, so a swap between that check and the spawn, or one
//! that keeps both length and modification time, stays a residual risk there
//! (docs/threat-model.md, HAR-4).
//!
//! A digest that is not the approved one is [`BlobStoreError::Unapproved`] on
//! every platform, apart from a spawn or read failure, which stays
//! `Unavailable`: the user is told to re-approve the binary, and nothing
//! runs until they do.
//!
//! The deadline of a call starts when the call holds that lock and its binary
//! is ready, never before: time spent queued behind another call (an upload
//! can hold the lock for hours) and the one-time read, hash and seal of the
//! binary are not the call's own time, and a quick call must not be killed
//! the moment it finally starts.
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
#[cfg(any(not(target_os = "linux"), test))]
use std::time::SystemTime;
use std::time::{Duration, Instant};

use omnifrons_app::blob_store::BlobStoreError;
use omnifrons_domain::executable::Sha256Digest;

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
        self.exceeded_with(open_size)
    }

    /// [`Self::exceeded`] with the open-handle size of a file as a seam: a
    /// file the seam cannot size counts at its listing size alone.
    fn exceeded_with(&self, open_size: impl Fn(&Path) -> std::io::Result<u64>) -> bool {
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
                    let current = open_size(&entry.path()).unwrap_or(0);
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

/// The size of the file at `path` read through an open handle.
fn open_size(path: &Path) -> std::io::Result<u64> {
    std::fs::File::open(path)
        .and_then(|file| file.metadata())
        .map(|live| live.len())
}

pub(crate) struct Runner {
    binary: PathBuf,
    cache_dir: PathBuf,
    limits: CliLimits,
    environment: Vec<(OsString, OsString)>,
    /// The digest the approval recorded, which the sealed copy must match.
    #[cfg(target_os = "linux")]
    approved: Sha256Digest,
    /// The sealed copy of the binary, made on the first call and kept for
    /// the runner's life; a copy whose digest differs from `approved` is
    /// never kept.
    #[cfg(target_os = "linux")]
    sealed: Mutex<Option<std::fs::File>>,
    /// The approved digest and the last hash of the file at the path: the
    /// other platforms spawn by path, so the file is hashed before a spawn
    /// whenever it may have changed.
    #[cfg(not(target_os = "linux"))]
    path_check: PathCheck,
}

/// What a call executes, made ready before the call's deadline starts.
struct Prepared {
    /// A descriptor of the sealed copy (Linux).
    #[cfg(target_os = "linux")]
    sealed: std::fs::File,
}

/// The length and modification time of the file a digest was taken from: a
/// file whose stamp is unchanged is taken to hold the same bytes.
#[cfg(any(not(target_os = "linux"), test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
}

/// The approval check of a binary spawned by its path (macOS, Windows): the
/// file is hashed at first use, and again before a later spawn only when its
/// stamp changed, so a call costs one `stat` rather than a read of the whole
/// binary. A swap that keeps both length and modification time, and a swap
/// between this check and the spawn, remain residuals (HAR-4).
#[cfg(any(not(target_os = "linux"), test))]
struct PathCheck {
    approved: Sha256Digest,
    /// The stamp of the file the last hash matched the approval for.
    verified: Mutex<Option<Stamp>>,
}

#[cfg(any(not(target_os = "linux"), test))]
impl PathCheck {
    const fn new(approved: Sha256Digest) -> Self {
        Self {
            approved,
            verified: Mutex::new(None),
        }
    }

    /// `Ok` when the file at `path` holds the approved bytes as far as the
    /// stamp can tell. A file that cannot be read is `Unavailable`, as a
    /// spawn failure is; one that hashes to another digest is `Unapproved`.
    fn verify(&self, path: &Path) -> Result<(), BlobStoreError> {
        let mut verified = self.verified.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp_now = std::fs::metadata(path)
            .ok()
            .and_then(|metadata| Some((metadata.len(), metadata.modified().ok()?)))
            .map(|(len, modified)| Stamp { len, modified });
        if stamp_now.is_some() && *verified == stamp_now {
            return Ok(());
        }
        *verified = None;
        // The stamp of the handle that is hashed, taken before the read: a
        // change during the read makes the next call hash again.
        let (stamp, digest) = Self::hash(path).map_err(|_| BlobStoreError::Unavailable)?;
        if digest != self.approved {
            return Err(BlobStoreError::Unapproved);
        }
        *verified = Some(stamp);
        Ok(())
    }

    fn hash(path: &Path) -> std::io::Result<(Stamp, Sha256Digest)> {
        use sha2::{Digest, Sha256};
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        // Never wait on a FIFO with no writer: this runs under the CLI lock
        // and before any deadline. The open returns at once, and the type
        // check on the handle refuses anything but a regular file.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            nix::fcntl::OFlag::O_NONBLOCK.bits(),
        );
        let mut file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the approved binary is not a regular file",
            ));
        }
        let stamp = Stamp {
            len: metadata.len(),
            modified: metadata.modified()?,
        };
        let mut hasher = Sha256::new();
        let mut chunk = vec![0_u8; CHUNK_BYTES];
        loop {
            let read = file.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            hasher.update(&chunk[..read]);
        }
        Ok((stamp, Sha256Digest(hasher.finalize().into())))
    }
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
    pub(crate) fn new(
        binary: PathBuf,
        cache_dir: PathBuf,
        limits: CliLimits,
        approved: Sha256Digest,
    ) -> Self {
        let environment = build_environment(std::env::vars_os(), &cache_dir);
        Self {
            binary,
            cache_dir,
            limits,
            environment,
            #[cfg(target_os = "linux")]
            approved,
            #[cfg(target_os = "linux")]
            sealed: Mutex::new(None),
            #[cfg(not(target_os = "linux"))]
            path_check: PathCheck::new(approved),
        }
    }

    /// A descriptor of the sealed copy of the approved binary, sealing it on
    /// first use. Unavailable when the binary cannot be read or is not a
    /// launchable executable; `Unapproved` when it is not what the approval
    /// recorded.
    #[cfg(target_os = "linux")]
    fn sealed_copy(&self) -> Result<std::fs::File, BlobStoreError> {
        use omnifrons_app::{ExecHandle, ExecutableProber, ProbeOutcome};

        let mut held = self.sealed.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            let ProbeOutcome::Identity(probed) =
                crate::FsExecutableProber::new().probe(&self.binary)
            else {
                return Err(BlobStoreError::Unavailable);
            };
            let ExecHandle::SealedMemory(file) = probed.handle else {
                return Err(BlobStoreError::Unavailable);
            };
            if probed.identity.sha256 != self.approved {
                return Err(BlobStoreError::Unapproved);
            }
            *held = Some(file);
        }
        held.as_ref()
            .ok_or(BlobStoreError::Unavailable)?
            .try_clone()
            .map_err(|_| BlobStoreError::Unavailable)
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

    /// Make the approved binary ready to run: on Linux seal it (reading and
    /// hashing the whole file on the first call), elsewhere check its digest
    /// when the file changed since the last check. Only the first call, or
    /// one after a change, pays for the read.
    fn prepare(&self) -> Result<Prepared, BlobStoreError> {
        #[cfg(target_os = "linux")]
        {
            Ok(Prepared {
                sealed: self.sealed_copy()?,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.path_check.verify(&self.binary)?;
            Ok(Prepared {})
        }
    }

    /// Start the approved binary with `args`: on Linux the sealed copy, on
    /// the other platforms the path.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(unused_variables, clippy::needless_pass_by_value)
    )]
    fn spawn(&self, args: &[OsString], prepared: Prepared) -> Result<Child, BlobStoreError> {
        #[cfg(target_os = "linux")]
        let sealed = prepared.sealed;
        #[cfg(target_os = "linux")]
        let mut command = {
            use std::os::fd::AsRawFd as _;
            Command::new(format!("/proc/self/fd/{}", sealed.as_raw_fd()))
        };
        #[cfg(not(target_os = "linux"))]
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
        let _spawn = omnifrons_app::spawn_lock::spawn_lock();
        // The duplicate is close-on-exec like every descriptor here; it is
        // inheritable only while the lock is held, so no other fork of this
        // process can carry it (PRC-6), and the parent's copy is closed
        // before the lock is released.
        #[cfg(target_os = "linux")]
        inheritable(&sealed, true).map_err(|_| BlobStoreError::Unavailable)?;
        let spawned = command.spawn();
        #[cfg(target_os = "linux")]
        drop(sealed);
        spawned.map_err(|_| BlobStoreError::Unavailable)
    }

    fn run_watched(
        &self,
        args: &[OsString],
        class: Class,
        watch: Option<&Watch>,
    ) -> Result<Output, BlobStoreError> {
        self.run_prepared(args, class, watch, Self::prepare)
    }

    /// [`Self::run_watched`] with the preparation of the binary as a seam.
    fn run_prepared(
        &self,
        args: &[OsString],
        class: Class,
        watch: Option<&Watch>,
        prepare: impl FnOnce(&Self) -> Result<Prepared, BlobStoreError>,
    ) -> Result<Output, BlobStoreError> {
        if args.is_empty() {
            return Err(BlobStoreError::Unavailable);
        }
        owner_only_builder(true)
            .create(&self.cache_dir)
            .map_err(|_| BlobStoreError::Unavailable)?;
        let _serial = CLI_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // The one-time read, hash and seal of the binary (or the digest
        // check of a changed file) comes before the deadline: it is not the
        // call's own time, and a quick call must not be killed for it.
        let prepared = prepare(self)?;
        // After the lock and the preparation, so neither the time spent
        // queued nor the time spent preparing is this call's.
        let deadline = Instant::now()
            + match class {
                Class::Quick => self.limits.deadline,
                Class::Transfer => self.limits.transfer_deadline,
            };
        let mut child = self.spawn(args, prepared)?;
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

/// Make `file` inheritable across `exec` (or close-on-exec again).
#[cfg(target_os = "linux")]
fn inheritable(file: &std::fs::File, yes: bool) -> nix::Result<()> {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    let flags = if yes {
        FdFlag::empty()
    } else {
        FdFlag::FD_CLOEXEC
    };
    fcntl(file, FcntlArg::F_SETFD(flags)).map(|_| ())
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
        exit_status_with(child, |pid| {
            use nix::sys::wait::{Id, WaitPidFlag, waitid};
            let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
            waitid(Id::Pid(pid), flags)
        })
    }
    #[cfg(not(any(target_os = "android", target_os = "freebsd", target_os = "linux",)))]
    {
        child.try_wait()
    }
}

/// [`exit_status`] with the `waitid(WNOWAIT)` call of the child as a seam, so
/// a test can inject its result. `EINTR` is "not seen exited yet" (the next
/// poll asks again); any other errno is an error that stops the call; an
/// exit kills the group first and only then reaps.
#[cfg(any(target_os = "android", target_os = "freebsd", target_os = "linux",))]
fn exit_status_with(
    child: &mut Child,
    waitid: impl FnOnce(nix::unistd::Pid) -> nix::Result<nix::sys::wait::WaitStatus>,
) -> std::io::Result<Option<ExitStatus>> {
    use nix::sys::wait::WaitStatus;
    let pid = nix::unistd::Pid::from_raw(
        i32::try_from(child.id()).map_err(|_| std::io::ErrorKind::InvalidInput)?,
    );
    match waitid(pid) {
        Ok(WaitStatus::StillAlive) | Err(nix::errno::Errno::EINTR) => return Ok(None),
        Ok(_) => kill_group(child),
        Err(errno) => return Err(std::io::Error::from(errno)),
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

    use super::{BlobStoreError, Class, CliLimits, PathCheck, Runner, Watch, build_environment};
    #[cfg(target_os = "linux")]
    use super::{exit_status, exit_status_with};
    use omnifrons_domain::executable::Sha256Digest;

    /// The digest an approval of the executable at `path` records.
    #[cfg(target_os = "linux")]
    fn approved_digest(path: &str) -> omnifrons_domain::executable::Sha256Digest {
        use omnifrons_app::{ExecutableProber, ProbeOutcome};
        match crate::FsExecutableProber::new().probe(Path::new(path)) {
            ProbeOutcome::Identity(probed) => probed.identity.sha256,
            _ => panic!("{path} is a launchable executable"),
        }
    }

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
            approved_digest("/bin/sh"),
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
    /// A directory with one file of `len` bytes, and a watch of `max_bytes`
    /// over it.
    fn watched_file(name: &str, len: usize, max_bytes: u64) -> (std::path::PathBuf, Watch) {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-watch-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        std::fs::write(dir.join("download"), vec![0_u8; len]).expect("file");
        let watch = Watch {
            dir: dir.clone(),
            max_bytes,
        };
        (dir, watch)
    }

    /// #279: the size is also read through an open handle, because Windows
    /// keeps a stale listing size for a file another process still writes;
    /// growth only the handle shows counts. The seam answers what the handle
    /// reports.
    #[test]
    fn the_watch_counts_growth_seen_through_an_open_handle() {
        let (dir, watch) = watched_file("grown", 10, 50);

        assert!(
            !watch.exceeded_with(|_| Ok(10)),
            "no growth: within the bound"
        );
        assert!(
            watch.exceeded_with(|_| Ok(100)),
            "the handle reports more than the listing: past the bound"
        );
        assert!(
            !watch.exceeded_with(|_| Ok(0)),
            "a handle smaller than the listing never lowers the count below it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #279: a file that cannot be opened still counts at its listing size.
    #[test]
    fn the_watch_counts_the_listing_size_when_the_open_fails() {
        let (dir, watch) = watched_file("unopened", 100, 50);
        let refuse = |_: &Path| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));

        assert!(watch.exceeded_with(refuse), "100 listed bytes are past 50");
        let (other, within) = watched_file("unopened-within", 10, 50);
        assert!(
            !within.exceeded_with(refuse),
            "10 listed bytes are within 50"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// The real open-handle read, with no seam, agrees with the listing.
    #[test]
    fn the_watch_reads_a_real_file_through_a_handle() {
        let (dir, watch) = watched_file("real", 100, 50);
        assert!(watch.exceeded());
        let (other, within) = watched_file("real-within", 10, 50);
        assert!(!within.exceeded());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// A child that has exited but is not reaped, in its own group.
    #[cfg(target_os = "linux")]
    fn exited_child() -> std::process::Child {
        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new("/bin/true")
            .process_group(0)
            .spawn()
            .expect("spawns");
        // Let it exit without reaping it (`waitid` with `WNOWAIT`).
        let flags = nix::sys::wait::WaitPidFlag::WEXITED | nix::sys::wait::WaitPidFlag::WNOWAIT;
        let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).expect("pid"));
        nix::sys::wait::waitid(nix::sys::wait::Id::Pid(pid), flags).expect("it exits");
        assert!(child.stdout.is_none());
        child
    }

    /// #277: `EINTR` from `waitid` means "not seen exited yet", even for a
    /// child that has exited: the call goes on and the next poll asks
    /// again, and the real wait then reports the exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_interrupted_waitid_is_not_exited_yet() {
        let mut child = exited_child();

        let seen = exit_status_with(&mut child, |_| Err(nix::errno::Errno::EINTR));
        assert!(matches!(seen, Ok(None)), "EINTR reads as still running");

        let next = exit_status(&mut child).expect("the next poll");
        assert!(next.is_some_and(|status| status.success()), "then the exit");
    }

    /// #277: any other errno stops the call with an `io::Error` of that
    /// errno, and the child is left unreaped and unsignalled for the caller
    /// to stop.
    #[cfg(target_os = "linux")]
    #[test]
    fn another_waitid_errno_is_an_error_that_stops_the_call() {
        let mut child = exited_child();

        let seen = exit_status_with(&mut child, |_| Err(nix::errno::Errno::ECHILD));
        let error = seen.expect_err("ECHILD is an error, not a finished call");
        assert_eq!(error.raw_os_error(), Some(nix::errno::Errno::ECHILD as i32));

        let reaped = child.try_wait().expect("still its child");
        assert!(
            reaped.is_some_and(|status| status.success()),
            "never reaped by the error"
        );
    }

    /// The injected result of a still-running child reads as running.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_waitid_that_sees_nothing_is_not_exited_yet() {
        let mut child = exited_child();

        let seen = exit_status_with(&mut child, |_| Ok(nix::sys::wait::WaitStatus::StillAlive));
        assert!(matches!(seen, Ok(None)));
        let _ = child.wait();
    }

    /// The digest of the bytes at `path`.
    fn digest_of(path: &Path) -> Sha256Digest {
        use sha2::{Digest, Sha256};
        Sha256Digest(Sha256::digest(std::fs::read(path).expect("the file")).into())
    }

    /// A scratch directory under the system temp dir, removed on drop.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-runner-unit-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// #280: the one-time read, hash and seal of the binary happens before
    /// the deadline starts. A first preparation slower than the whole
    /// deadline must not eat the call's own time.
    #[test]
    fn a_slow_first_preparation_does_not_count_against_the_deadline() {
        use std::time::{Duration, Instant};

        let scratch = Scratch::new();
        let fake = omnifrons_test_fakes::fake_proton_drive();
        let runner = Runner::new(
            fake.clone(),
            scratch.0.join("cache"),
            CliLimits {
                deadline: Duration::from_secs(2),
                transfer_deadline: Duration::from_secs(2),
                ..CliLimits::default()
            },
            digest_of(&fake),
        );
        let args: Vec<OsString> = ["filesystem", "list", "/my-files", "--json"]
            .into_iter()
            .map(OsString::from)
            .collect();

        let started = Instant::now();
        let output = runner.run_prepared(&args, Class::Quick, None, |runner| {
            std::thread::sleep(Duration::from_secs(3));
            runner.prepare()
        });

        assert!(
            started.elapsed() >= Duration::from_secs(3),
            "the preparation was slow"
        );
        assert!(
            output.is_ok(),
            "the call ran on its own deadline, after the preparation"
        );
        assert!(
            scratch
                .0
                .join("cache")
                .join("fake")
                .join("calls.jsonl")
                .exists(),
            "the fake ran"
        );
    }

    /// A preparation that fails is the call's error, and nothing is spawned.
    #[test]
    fn a_failed_preparation_spawns_nothing() {
        let scratch = Scratch::new();
        let fake = omnifrons_test_fakes::fake_proton_drive();
        let runner = Runner::new(
            fake.clone(),
            scratch.0.join("cache"),
            CliLimits::default(),
            digest_of(&fake),
        );
        let args = [OsString::from("filesystem")];

        let output = runner.run_prepared(&args, Class::Quick, None, |_| {
            Err(BlobStoreError::Unapproved)
        });

        assert!(matches!(output, Err(BlobStoreError::Unapproved)));
        assert!(
            !scratch.0.join("cache").join("fake").exists(),
            "nothing ran"
        );
    }

    /// The path check of macOS and Windows (compiled everywhere, so Linux
    /// tests it): hashed at first use, re-hashed only when the length or the
    /// modification time changed, and a mismatch refuses.
    #[test]
    fn the_path_check_hashes_at_first_use_and_refuses_a_mismatch() {
        let scratch = Scratch::new();
        let binary = scratch.0.join("proton-drive");
        std::fs::write(&binary, b"approved bytes").expect("binary");
        let approved = digest_of(&binary);

        assert_eq!(PathCheck::new(approved).verify(&binary), Ok(()));
        assert_eq!(
            PathCheck::new(Sha256Digest([1; 32])).verify(&binary),
            Err(BlobStoreError::Unapproved),
            "another approved digest refuses on the first use"
        );
        assert_eq!(
            PathCheck::new(approved).verify(&scratch.0.join("missing")),
            Err(BlobStoreError::Unavailable),
            "a file that cannot be read is unavailable, not unapproved"
        );
    }

    /// A path swapped for a FIFO is refused at once: the check runs under
    /// the process-wide CLI lock and before any deadline, so an open that
    /// waited for a writer would stall every later provider call.
    #[cfg(unix)]
    #[test]
    fn the_path_check_refuses_a_fifo_without_blocking() {
        let scratch = Scratch::new();
        let fifo = scratch.0.join("proton-drive");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).expect("mkfifo");
        let (sender, receiver) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = sender.send(PathCheck::new(Sha256Digest([1; 32])).verify(&path));
        });

        let verdict = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the check blocked on the FIFO");

        assert_eq!(
            verdict,
            Err(BlobStoreError::Unavailable),
            "not a regular file: unavailable, as an unreadable binary is"
        );
    }

    #[test]
    fn the_path_check_rehashes_only_when_the_length_or_time_changed() {
        let scratch = Scratch::new();
        let binary = scratch.0.join("proton-drive");
        std::fs::write(&binary, b"approved bytes").expect("binary");
        let approved = digest_of(&binary);
        let check = PathCheck::new(approved);
        assert_eq!(check.verify(&binary), Ok(()));
        let original_time = std::fs::metadata(&binary)
            .and_then(|metadata| metadata.modified())
            .expect("modification time");

        // Same length, same time, other bytes: not re-hashed, the residual
        // the stamp cannot see (documented in HAR-4).
        std::fs::write(&binary, b"swapped  bytes").expect("same length");
        set_modified(&binary, original_time);
        assert_eq!(
            check.verify(&binary),
            Ok(()),
            "an unchanged stamp is trusted"
        );

        // Same length, later time: re-hashed, and now refused.
        set_modified(&binary, original_time + std::time::Duration::from_secs(60));
        assert_eq!(check.verify(&binary), Err(BlobStoreError::Unapproved));
        assert_eq!(
            check.verify(&binary),
            Err(BlobStoreError::Unapproved),
            "a refused file stays refused: it is hashed again, never trusted"
        );

        // Another length, whatever the time: refused.
        std::fs::write(&binary, b"swapped, and longer").expect("longer");
        set_modified(&binary, original_time);
        assert_eq!(check.verify(&binary), Err(BlobStoreError::Unapproved));

        // The approved bytes back (a re-install): accepted again.
        std::fs::write(&binary, b"approved bytes").expect("restored");
        set_modified(&binary, original_time + std::time::Duration::from_secs(120));
        assert_eq!(check.verify(&binary), Ok(()));
    }

    fn set_modified(path: &Path, time: std::time::SystemTime) {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(time))
            .expect("set the modification time");
    }
}
