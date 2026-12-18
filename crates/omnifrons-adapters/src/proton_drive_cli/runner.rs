//! Running the approved `proton-drive` binary: the Proton Drive adapter's
//! side of the shared [`crate::cli_runner`], which holds the machinery (which
//! bytes run, the deadline, the kill group, the capped pipes). What is the
//! provider's own lives here: its environment policy, its working directory
//! (the cache directory), its error type and its one-call-at-a-time lock.
//!
//! One call at a time because nothing locks the CLI's session: a token
//! refresh writes the secret store, and a refresh that fails with a 4xx
//! signs the user out, so two concurrent calls can race into a sign-out
//! (L3, odd/tasks/proton-drive-provider.md). The lock covers only this
//! process; another process using the same session is outside this
//! adapter's reach.
//!
//! The binary is always run with arguments (it starts a REPL with none), by
//! its absolute path as given, never looked up in `PATH`. A digest that is
//! not the approved one is [`BlobStoreError::Unapproved`] on every platform,
//! apart from a spawn or read failure, which stays `Unavailable`: the user is
//! told to re-approve the binary, and nothing runs until they do. A swap
//! between the check and the spawn off Linux stays a residual risk
//! (docs/threat-model.md, HAR-4).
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

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use omnifrons_app::blob_store::BlobStoreError;
use omnifrons_domain::executable::Sha256Digest;

pub use crate::cli_runner::CliLimits;
use crate::cli_runner::{self, CliError};
pub(crate) use crate::cli_runner::{Class, Output, owner_only_builder};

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

/// The process-wide lock behind "one CLI call at a time".
static CLI_LOCK: Mutex<()> = Mutex::new(());

/// The runner of the approved `proton-drive` binary.
pub(crate) struct Runner {
    inner: cli_runner::Runner,
    cache_dir: PathBuf,
}

/// The environment of a call: the allowlisted entries of `source`, then the
/// pinned ones.
pub(crate) fn build_environment(
    source: impl IntoIterator<Item = (OsString, OsString)>,
    cache_dir: &Path,
) -> Vec<(OsString, OsString)> {
    cli_runner::build_environment(
        source,
        &INHERITED,
        [
            ("PROTON_DRIVE_CREDENTIALS_STORE".into(), "keychain".into()),
            ("PROTON_DRIVE_LOG_LEVEL".into(), "ERROR".into()),
            (
                "PROTON_DRIVE_CACHE_DIR".into(),
                cache_dir.as_os_str().into(),
            ),
            ("LC_ALL".into(), "C".into()),
        ],
    )
}

fn blob_error(error: CliError) -> BlobStoreError {
    match error {
        CliError::Unavailable => BlobStoreError::Unavailable,
        CliError::Unapproved => BlobStoreError::Unapproved,
    }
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
            inner: cli_runner::Runner::new(binary, environment, limits, approved, &CLI_LOCK),
            cache_dir,
        }
    }

    /// Run the binary with `args` (never empty: the binary with no
    /// arguments starts a REPL). A non-zero exit is an `Ok(Output)`; a spawn
    /// failure, a deadline, or output past a cap is
    /// [`BlobStoreError::Unavailable`].
    pub(crate) fn run(&self, args: &[OsString], class: Class) -> Result<Output, BlobStoreError> {
        self.ready(args)?;
        self.inner
            .run(args, &self.cache_dir, class)
            .map_err(blob_error)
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
        self.ready(args)?;
        self.inner
            .run_within(args, &self.cache_dir, class, bound)
            .map_err(blob_error)
    }

    /// The checks that come before the lock: no call without arguments, and
    /// the cache directory (the call's working directory) exists, owner-only.
    fn ready(&self, args: &[OsString]) -> Result<(), BlobStoreError> {
        if args.is_empty() {
            return Err(BlobStoreError::Unavailable);
        }
        owner_only_builder(true)
            .create(&self.cache_dir)
            .map_err(|_| BlobStoreError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::build_environment;
    #[cfg(target_os = "linux")]
    use super::{Class, CliLimits, Runner};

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
}
