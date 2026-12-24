//! Fixtures for the `GitCli` tests: a sandbox per test (its own `HOME`,
//! XDG config directory, and adapter scratch root under the system
//! temporary directory, removed on drop) and a test-side `git` that builds
//! repositories without ever reading the user's global or system config.
//! The sandbox's adapter skips the system config too
//! ([`GitEnv::skip_system_config`]): a runner's `/etc/gitconfig` (macOS's
//! `credential.helper=osxkeychain`, Git for Windows' `core.autocrlf=true`)
//! must not change a test's result.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use omnifrons_adapters::git_cli::{GitCli, GitCliOptions, GitEnv, GitError, ObjectId};

/// Variables the test-side `git` must not inherit from the test runner.
const SCRUBBED: [&str; 14] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_CONFIG",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
];

pub struct Sandbox {
    root: PathBuf,
    pub home: PathBuf,
    xdg: PathBuf,
    pub cli: GitCli,
}

impl Sandbox {
    pub fn new(label: &str) -> Self {
        Self::with_timeouts(label, Duration::from_secs(30), Duration::from_secs(60))
    }

    pub fn with_timeouts(label: &str, local: Duration, network: Duration) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "omnifrons-git-cli-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let xdg = root.join("xdg");
        let scratch = root.join("scratch");
        for dir in [&home, &xdg, &scratch] {
            std::fs::create_dir_all(dir).expect("sandbox dir");
        }
        let cli = cli(&home, &xdg, &scratch, local, network, None, true);
        Self {
            root,
            home,
            xdg,
            cli,
        }
    }

    /// Another adapter for this sandbox whose `PATH` starts with `dir`, so
    /// a `git` placed there (a wrapper) is the one it runs. Only the
    /// Unix-only tests (shell-script wrappers) need it.
    #[cfg(unix)]
    pub fn cli_with_program_dir(&self, dir: &Path) -> GitCli {
        self.cli_with_program_dir_and_timeout(dir, Duration::from_secs(30))
    }

    /// [`Self::cli_with_program_dir`] with `timeout` as both deadlines.
    #[cfg(unix)]
    pub fn cli_with_program_dir_and_timeout(&self, dir: &Path, timeout: Duration) -> GitCli {
        let scratch = self.root.join("scratch");
        cli(
            &self.home,
            &self.xdg,
            &scratch,
            timeout,
            timeout,
            Some(dir),
            true,
        )
    }

    /// Another adapter for this sandbox that reads the system config, as
    /// the product's does.
    #[cfg(unix)]
    pub fn cli_reading_system_config(&self) -> GitCli {
        let scratch = self.root.join("scratch");
        let timeout = Duration::from_secs(30);
        cli(
            &self.home, &self.xdg, &scratch, timeout, timeout, None, false,
        )
    }

    /// A path inside the sandbox (not created).
    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The test-side `git` in `cwd`, with the sandbox's `HOME`, no system
    /// config, a test identity, and `main` as the initial branch.
    pub fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new("git");
        for key in SCRUBBED {
            command.env_remove(key);
        }
        command
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", &self.xdg)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgSign=false",
            ])
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "protocol.file.allow=always",
            ]);
        command
    }

    /// Run the test-side `git`; panic unless it succeeds.
    pub fn git<S: AsRef<OsStr>>(&self, cwd: &Path, args: &[S]) -> String {
        let output = self.try_git(cwd, args);
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned()
    }

    pub fn try_git<S: AsRef<OsStr>>(&self, cwd: &Path, args: &[S]) -> Output {
        self.command(cwd).args(args).output().expect("spawn git")
    }

    pub fn oid(&self, cwd: &Path, revision: &str) -> ObjectId {
        ObjectId::parse(&self.git(cwd, &["rev-parse", "--verify", revision])).expect("oid")
    }

    /// A new repository `name` whose first commit holds `files`.
    pub fn init_repo(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let repo = self.path(name);
        std::fs::create_dir_all(&repo).expect("repo dir");
        self.git(&repo, &["init", "-q"]);
        for (path, bytes) in files {
            write(&repo, path, bytes);
        }
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        repo
    }

    /// A new bare repository `name`.
    pub fn init_bare(&self, name: &str) -> PathBuf {
        let repo = self.path(name);
        std::fs::create_dir_all(&repo).expect("bare dir");
        self.git(&repo, &["init", "-q", "--bare"]);
        repo
    }

    /// Commit everything in `repo` with `message`.
    pub fn commit_all(&self, repo: &Path, message: &str) -> ObjectId {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", message]);
        self.oid(repo, "HEAD")
    }
}

fn cli(
    home: &Path,
    xdg: &Path,
    scratch: &Path,
    local: Duration,
    network: Duration,
    program_dir: Option<&Path>,
    skip_system_config: bool,
) -> GitCli {
    let mut env = GitEnv::from_process();
    assert!(env.set("HOME", home));
    assert!(env.set("XDG_CONFIG_HOME", xdg));
    assert!(env.set("USERPROFILE", home));
    env.remove("HOMEDRIVE");
    env.remove("HOMEPATH");
    if skip_system_config {
        env.skip_system_config();
    }
    if let Some(dir) = program_dir {
        let inherited = env.get("PATH").map(std::env::split_paths);
        let path = std::env::join_paths(
            std::iter::once(dir.to_path_buf()).chain(inherited.into_iter().flatten()),
        )
        .expect("PATH");
        assert!(env.set("PATH", path));
    }
    // `locate` runs `git version`: the first execution of a wrapper script
    // this test just wrote. See `retry_while_busy` for why that can fail.
    retry_while_busy(BUSY_ATTEMPTS, BUSY_PAUSE, || {
        GitCli::locate(GitCliOptions {
            env: env.clone(),
            scratch_root: scratch.to_path_buf(),
            local_timeout: local,
            network_timeout: network,
        })
    })
    .expect("git on PATH")
}

/// How many times a first execution is tried when the kernel reports the
/// program busy, and the pause between tries: at most about 1 s in total.
const BUSY_ATTEMPTS: u32 = 20;
const BUSY_PAUSE: Duration = Duration::from_millis(50);

/// Runs `attempt`, trying again (up to `attempts` runs in all, `pause`
/// apart) while it fails with `ExecutableFileBusy` (`ETXTBSY`).
///
/// A test writes an executable and runs it at once while another test
/// thread forks: the child inherits the write descriptor of the new file
/// and holds it until its own `exec`, so `execve` of the file fails with
/// "Text file busy". The descriptor is gone within microseconds, and once
/// one execution has succeeded no later one can race again, so retrying
/// the first execution is enough. Any other result, success or failure, is
/// returned as it is.
fn retry_while_busy<T>(
    attempts: u32,
    pause: Duration,
    mut attempt: impl FnMut() -> Result<T, GitError>,
) -> Result<T, GitError> {
    let mut tries = 1;
    loop {
        match attempt() {
            Err(GitError::Io {
                kind: std::io::ErrorKind::ExecutableFileBusy,
                ..
            }) if tries < attempts => {
                tries += 1;
                std::thread::sleep(pause);
            }
            other => return other,
        }
    }
}

fn busy() -> GitError {
    GitError::Io {
        operation: "version",
        kind: std::io::ErrorKind::ExecutableFileBusy,
        message: "Text file busy (os error 26)".to_owned(),
    }
}

#[test]
fn a_busy_first_execution_is_retried_until_it_succeeds() {
    let mut runs = 0;
    let result = retry_while_busy(5, Duration::ZERO, || {
        runs += 1;
        if runs <= 2 { Err(busy()) } else { Ok(runs) }
    });
    assert!(matches!(result, Ok(3)), "{result:?}");
    assert_eq!(runs, 3);
}

#[test]
fn a_program_that_stays_busy_gives_up_after_the_bound_with_that_error() {
    let mut runs = 0;
    let result: Result<(), GitError> = retry_while_busy(5, Duration::ZERO, || {
        runs += 1;
        Err(busy())
    });
    assert!(
        matches!(
            result,
            Err(GitError::Io {
                kind: std::io::ErrorKind::ExecutableFileBusy,
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(runs, 5);
}

#[test]
fn any_other_failure_is_returned_at_once() {
    let mut runs = 0;
    let result: Result<(), GitError> = retry_while_busy(5, Duration::ZERO, || {
        runs += 1;
        Err(GitError::GitNotFound)
    });
    assert!(matches!(result, Err(GitError::GitNotFound)), "{result:?}");
    assert_eq!(runs, 1);
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Write `bytes` to `path` under `repo`, creating parent directories.
pub fn write(repo: &Path, path: &str, bytes: &[u8]) {
    let full = repo.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("parent dir");
    }
    std::fs::write(full, bytes).expect("write file");
}

/// The bytes of `repo`'s index file.
pub fn index_bytes(repo: &Path) -> Vec<u8> {
    std::fs::read(repo.join(".git").join("index")).expect("index file")
}

/// Give `path` an mtime an hour in the past, bytes unchanged: Git's stat
/// data no longer matches, so the next status must compare its content
/// (and may refresh the index). Git compares whole seconds on some builds,
/// so a short sleep would not do.
pub fn backdate(path: &Path) {
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(past))
        .expect("set mtime");
}
