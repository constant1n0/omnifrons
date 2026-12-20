//! The memory repository port for the Git Sync profile's "Publish memory"
//! (RSP-001 Profile A, delivery 2): committing and pushing `.engram/`,
//! fetching the upstream, and reading the manifest at the upstream head.

use std::fmt;
use std::path::Path;

/// The largest `.engram/manifest.json` this port returns (4 MiB, like the
/// Engram adapter's own manifest bound).
pub const MANIFEST_LIMIT_BYTES: u64 = 4 * 1024 * 1024;

/// The fixed commit message of a memory commit.
pub const COMMIT_MESSAGE: &str = "sync engram memories";

/// Why a memory repository operation failed. Closed: its text never
/// carries a path, a URL or a remote's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MemoryRepoError {
    /// Git is missing, could not start, or ran past a local deadline.
    #[error("Git is unavailable")]
    Unavailable,
    /// The folder is not the top level of a Git repository.
    #[error("the memory folder is not the top level of a Git repository")]
    NotARepository,
    /// No Git identity (`user.name` and `user.email`) is configured; none
    /// is ever invented.
    #[error("no Git identity is configured; set user.name and user.email")]
    NoIdentity,
    /// `.engram/` is ignored by the repository's ignore rules, so it could
    /// never be committed. Detected with `git check-ignore`, before anything
    /// is staged.
    #[error(".engram is ignored by the memory repository's ignore rules")]
    EngramIgnored,
    /// Another Git process holds the repository's index lock; nothing was
    /// staged or committed. Retry once it finishes.
    #[error("another Git process is using the memory repository")]
    Busy,
    /// The current branch has no upstream (or `HEAD` is detached), so a
    /// commit could never be pushed. Nothing is staged.
    #[error("the memory repository has no upstream branch to publish to")]
    NoUpstream,
    /// The remote could not be reached (offline, no such repository, or a
    /// network deadline).
    #[error("the memory remote is offline or unreachable")]
    Offline,
    /// The remote refused the credentials, or none were available without
    /// a prompt.
    #[error("the memory remote refused the credentials")]
    AuthenticationFailed,
    /// The push was not a fast-forward: the remote is ahead. Receive first.
    #[error("the remote is ahead of this repository; receive first")]
    NonFastForward,
    /// The remote refused the push for another reason (a hook, a
    /// protected branch).
    #[error("the remote refused the push")]
    Rejected,
    /// `.engram/manifest.json` at the upstream head is over
    /// [`MANIFEST_LIMIT_BYTES`].
    #[error("the manifest at the upstream head is too large")]
    ManifestTooLarge,
    /// Git ran but its answer could not be read, or the manifest is not a
    /// regular file.
    #[error("the memory repository could not be read")]
    Unreadable,
}

/// The result of committing `.engram/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// A commit holding only `.engram/` changes; its full object name.
    Committed(String),
    /// `.engram/` did not change.
    NothingToCommit,
}

/// The result of pushing the current branch to its upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// The upstream branch advanced (or was created).
    Pushed,
    /// The upstream already held the branch's commit.
    UpToDate,
    /// The current branch has no upstream (or `HEAD` is detached).
    NoUpstream,
}

/// The result of fetching the current branch's upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The remote-tracking ref now points at this commit.
    Fetched(String),
    /// The current branch has no upstream, or the remote no longer has
    /// its branch.
    NoUpstream,
}

/// `.engram/manifest.json` at the upstream head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamManifest {
    /// The current branch has no upstream, or its remote-tracking ref is
    /// not there yet (nothing fetched).
    NoUpstream,
    /// The upstream head has no manifest.
    Absent,
    /// The manifest's bytes.
    Present(Vec<u8>),
}

/// A remote URL, raw for comparison and redacted for display.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteUrl {
    raw: String,
    redacted: String,
}

impl RemoteUrl {
    /// A URL with the text safe to show for it.
    #[must_use]
    pub fn new(raw: String, redacted: String) -> Self {
        Self { raw, redacted }
    }

    /// The URL as Git uses it, credentials included when it has them.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// The URL with credentials and secret-shaped values hidden.
    #[must_use]
    pub fn redacted(&self) -> &str {
        &self.redacted
    }
}

impl fmt::Debug for RemoteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RemoteUrl({:?})", self.redacted)
    }
}

/// One remote of a repository, its URLs after `insteadOf` rewriting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRemote {
    pub name: String,
    pub fetch: Vec<RemoteUrl>,
    pub push: Vec<RemoteUrl>,
}

/// A port for the Git operations "Publish memory" runs in the memory
/// repository (RSP-001 Profile A, delivery 2). Every operation works on the
/// repository whose top level is `repository`.
pub trait MemoryRepoPort {
    /// Stage and commit only `.engram/`, when it changed, under
    /// [`COMMIT_MESSAGE`] and the user's configured Git identity. Nothing
    /// else in the repository is staged or committed, and no repository
    /// filter driver runs.
    ///
    /// Nothing is staged unless the commit can be pushed: a detached `HEAD`
    /// or a branch without an upstream is refused first. If the commit
    /// fails after `.engram/` was staged, the index entries for `.engram/`
    /// are restored to `HEAD` (so any change to `.engram/` the user had
    /// staged beforehand is unstaged too; the files are untouched).
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::NoIdentity`] without a configured identity,
    /// [`MemoryRepoError::NoUpstream`] on a detached `HEAD` or a branch
    /// without an upstream, [`MemoryRepoError::EngramIgnored`] when
    /// `.engram/` is ignored, [`MemoryRepoError::Busy`] when another Git
    /// process holds the index lock, or another [`MemoryRepoError`].
    fn commit_engram(&self, repository: &Path) -> Result<CommitOutcome, MemoryRepoError>;

    /// Push the current branch to its upstream, fast-forward only; never
    /// forced.
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::NonFastForward`] when the remote is ahead, or
    /// another [`MemoryRepoError`].
    fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError>;

    /// Update the remote-tracking ref of the current branch's upstream.
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::Offline`] when the remote cannot be reached, or
    /// another [`MemoryRepoError`].
    fn fetch_upstream(&self, repository: &Path) -> Result<FetchOutcome, MemoryRepoError>;

    /// `.engram/manifest.json` at the upstream head, at most
    /// [`MANIFEST_LIMIT_BYTES`] bytes. Reads what is already fetched.
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::ManifestTooLarge`] over the bound, or another
    /// [`MemoryRepoError`].
    fn manifest_at_upstream(&self, repository: &Path) -> Result<UpstreamManifest, MemoryRepoError>;

    /// Every remote of `repository`, for R10's comparison with the
    /// workspace's remotes.
    ///
    /// # Errors
    ///
    /// A [`MemoryRepoError`] when Git cannot list or read them.
    fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError>;
}
