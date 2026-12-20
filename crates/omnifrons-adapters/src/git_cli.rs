//! `GitCli`: the handoff's Git adapter over the installed `git` executable
//! (ADR-0002 § Git; TM-001 § Git; target architecture § Initial
//! portable-work contract).
//!
//! Every call runs the located `git` with an explicit argv, never a shell,
//! and a bounded environment ([`INHERITED_VARIABLES`] plus
//! [`FIXED_VARIABLES`]); points `core.hooksPath` at an empty directory the
//! adapter owns, turns `core.fsmonitor` off, refuses the `ext::` transport,
//! and disables automatic gc/maintenance; and has a deadline
//! ([`GitCliOptions::local_timeout`] or, for a call that reaches a remote,
//! [`GitCliOptions::network_timeout`]) after which the child is killed --
//! with its whole process group on Unix. Its output is bounded while it
//! is read (a per-call stdout limit, one stderr limit; see the `exec`
//! module), and the first byte past a limit stops and kills the call
//! ([`GitError::OutputTooLarge`]). Calls that can read worktree
//! content through a filter driver (`status`, `worktree add`) also
//! neutralize every configured `filter.<driver>` for that call. The
//! candidate's blobs are hashed from bytes the adapter read itself: a
//! path with no `filter` attribute gets Git's line-ending conversion
//! (`hash-object --path`) with every filter driver neutralized, and a
//! filtered path, a symlink, or a non-UTF-8 path is hashed raw
//! (`--no-filters`), so no clean, smudge, or process filter runs. A
//! conversion that fails is an error, except for a path with a
//! `working-tree-encoding`, which is then hashed raw. stderr is scrubbed
//! (`omnifrons_domain::redaction::scrub_secrets`) before it reaches a
//! [`GitError`].
//!
//! The adapter never checks out a branch, moves `HEAD`, writes the user's
//! index (a candidate tree is built in a temporary `GIT_INDEX_FILE`, and
//! `GIT_OPTIONAL_LOCKS=0` stops `status` from refreshing the index), runs
//! hooks, resets, merges, or force-pushes: the handoff push is create-only,
//! and a fetch checks every object it receives (`fetch.fsckObjects`). It reports raw facts; what
//! blocks a handoff, which URL schemes are allowed, and what needs consent
//! are the domain's and the app's decisions.
//!
//! Residual gaps, disclosed rather than hidden: a submodule's *own*
//! configured filter drivers are not neutralized when `status` recurses
//! into it (the superproject's are); on Windows a timed-out call kills
//! `git` but not what it started; and on Windows a candidate file is read
//! by path after its parents are checked (Unix reads through directory
//! handles anchored at the repository root). Every spawn takes the process-wide spawn
//! lock (see the `exec` module docs).

mod config;
mod error;
mod exec;
mod handoff_port;
mod memory_repo;
mod remote;
mod repo;
mod status;
mod tree;
mod types;
mod version;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use config::{ConfigClass, ConfigFinding, ConfigScope, RemoteConfig};
pub use error::{GitError, PathProblem};
pub use exec::{FIXED_VARIABLES, GitEnv, INHERITED_VARIABLES};
pub use remote::{
    DeleteOutcome, FetchOutcome, PushOutcome, Rejection, RemoteRef, SubmoduleReachability,
};
pub use repo::{
    AttrValue, CommitInfo, DivergentState, PathAttributes, RemoteUrls, RepositoryFacts, TreeEntry,
};
pub use status::{ChangeKind, ConflictedEntry, SubmoduleChange, TrackedChange, WorktreeStatus};
pub use tree::{
    CandidateAction, CandidateEntry, CandidateRequest, CandidateSelection, CandidateTree,
    CommitIdentity, FALLBACK_IDENTITY_EMAIL, FALLBACK_IDENTITY_NAME, HandoffCommit, RefCreation,
    RefDeletion, RefMovement, looks_like_lfs_pointer,
};
pub use types::{FileMode, GitPath, ObjectFormat, ObjectId, RemoteUrl, redact_for_display};
pub use version::{GitVersion, MINIMUM_GIT_VERSION};

use exec::{Exec, ScratchDir};

/// How a [`GitCli`] is built.
#[derive(Clone, Debug)]
pub struct GitCliOptions {
    /// The inherited environment (and the `PATH` `git` is located on).
    pub env: GitEnv,
    /// Where the adapter creates its private directories (the empty hooks
    /// directory, each temporary index). The system temporary directory
    /// by default.
    pub scratch_root: PathBuf,
    /// The deadline of a call that stays on this device. Assumption: 30 s.
    pub local_timeout: Duration,
    /// The deadline of a call that reaches a remote (push, fetch,
    /// `ls-remote`). Assumption: 120 s.
    pub network_timeout: Duration,
}

impl Default for GitCliOptions {
    fn default() -> Self {
        Self {
            env: GitEnv::from_process(),
            scratch_root: std::env::temp_dir(),
            local_timeout: Duration::from_secs(30),
            network_timeout: Duration::from_secs(120),
        }
    }
}

/// The installed Git, located once, with its recorded version.
pub struct GitCli {
    exec: Exec,
    version: GitVersion,
    scratch_root: PathBuf,
    local_timeout: Duration,
    network_timeout: Duration,
}

impl std::fmt::Debug for GitCli {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitCli")
            .field("version", &self.version)
            .field("local_timeout", &self.local_timeout)
            .field("network_timeout", &self.network_timeout)
            .finish_non_exhaustive()
    }
}

impl GitCli {
    /// Locate `git` on `options.env`'s `PATH`, create the empty hooks
    /// directory, and record the version.
    ///
    /// # Errors
    /// [`GitError::GitNotFound`], [`GitError::UnsupportedVersion`] below
    /// [`MINIMUM_GIT_VERSION`], or the failure of `git --version`.
    pub fn locate(options: GitCliOptions) -> Result<Self, GitError> {
        let program = exec::locate_program(options.env.get("PATH")).ok_or(GitError::GitNotFound)?;
        let hooks = ScratchDir::create(&options.scratch_root, "hooks")
            .map_err(|error| GitError::io("locate", &error))?;
        let exec = Exec::new(program, &options.env, hooks);
        let output = exec.run_ok(
            exec::Call::new("version", &options.scratch_root, options.local_timeout)
                .arg("--version"),
        )?;
        let text = String::from_utf8_lossy(&output);
        let version = GitVersion::parse(text.lines().next().unwrap_or_default())
            .ok_or_else(|| GitError::malformed("version", text.trim().to_owned()))?;
        if !version.at_least(MINIMUM_GIT_VERSION) {
            return Err(GitError::UnsupportedVersion {
                found: version,
                minimum: MINIMUM_GIT_VERSION,
            });
        }
        Ok(Self {
            exec,
            version,
            scratch_root: options.scratch_root,
            local_timeout: options.local_timeout,
            network_timeout: options.network_timeout,
        })
    }

    /// The located executable.
    #[must_use]
    pub fn program(&self) -> &Path {
        self.exec.program()
    }

    /// The installed Git's version, as recorded by [`GitCli::locate`].
    #[must_use]
    pub fn version(&self) -> &GitVersion {
        &self.version
    }

    fn local<'a>(&self, operation: &'static str, repo: &'a Path) -> exec::Call<'a> {
        exec::Call::new(operation, repo, self.local_timeout)
    }

    fn network<'a>(&self, operation: &'static str, repo: &'a Path) -> exec::Call<'a> {
        exec::Call::new(operation, repo, self.network_timeout)
    }
}

/// Refuse an argument that Git would read as an option.
fn not_an_option(operation: &'static str, what: &str, value: &str) -> Result<(), GitError> {
    if value.is_empty() || value.starts_with('-') {
        return Err(GitError::invalid(operation, format!("{what} {value:?}")));
    }
    Ok(())
}

/// Refuse a ref name outside `refs/`, one with an empty component, a
/// component starting with `.` or ending with `.lock` (any case), or one
/// that could change the meaning of a refspec or revision (`:`, `*`, `^`,
/// `~`, `?`, `[`, `\`, `..`, `@{`, whitespace, control characters).
fn checked_ref<'r>(operation: &'static str, name: &'r str) -> Result<&'r str, GitError> {
    let bad_component = |component: &str| {
        component.is_empty()
            || component.starts_with('.')
            || Path::new(component)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lock"))
    };
    let bad = !name.starts_with("refs/")
        || name.split('/').any(bad_component)
        || name.contains("..")
        || name.contains("@{")
        || name.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, ':' | '*' | '^' | '~' | '?' | '[' | '\\')
        });
    if bad {
        return Err(GitError::invalid(operation, format!("ref name {name:?}")));
    }
    Ok(name)
}
