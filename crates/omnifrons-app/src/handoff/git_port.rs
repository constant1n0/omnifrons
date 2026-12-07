//! The Git port the handoff coordinators run over (hexagonal: this crate
//! owns the trait, `omnifrons-adapters`' `GitCli` implements it).
//!
//! Every value is a domain type or a plain fact: the implementation maps
//! the installed Git's raw output to [`GitObjectId`], [`RepoPath`] and the
//! domain's file modes and change kinds, and counts what cannot be one.
//! Nothing here decides what blocks a handoff: the coordinators and the
//! domain do.

use std::fmt;
use std::path::{Path, PathBuf};

use omnifrons_domain::handoff::candidate::{DivergentState, FilterFinding};
use omnifrons_domain::handoff::ids::GitObjectId;
use omnifrons_domain::handoff::manifest::{ChangeKind, FileMode, RepoPath};

/// Why a Git port call failed. `detail` is display-safe: the adapter
/// scrubs Git's stderr of secret-shaped values before it gets here.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("git {}: {detail}", kind.as_str())]
pub struct GitPortError {
    /// What kind of failure.
    pub kind: GitFailure,
    /// The display-safe detail.
    pub detail: String,
}

/// The kind of a [`GitPortError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitFailure {
    /// The remote refused the credentials, or none were available.
    Authentication,
    /// The remote could not be reached or does not exist.
    RemoteUnavailable,
    /// The call ran past its deadline.
    TimedOut,
    /// A path the adapter would not read (missing, too large, behind a
    /// link): the worktree changed under the call.
    PathRefused,
    /// A configured filter driver the adapter cannot turn off for the
    /// call, which was refused rather than run: S4's filter block for the
    /// whole repository, not one path.
    UnsupportedFilterDriver,
    /// Any other failure.
    Failed,
}

impl GitFailure {
    /// The kind's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication-failed",
            Self::RemoteUnavailable => "remote-unavailable",
            Self::TimedOut => "timed-out",
            Self::PathRefused => "path-refused",
            Self::UnsupportedFilterDriver => "unsupported-filter-driver",
            Self::Failed => "failed",
        }
    }
}

impl GitPortError {
    /// An error of `kind` with `detail`.
    #[must_use]
    pub fn new(kind: GitFailure, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

/// A remote URL as Git would use it. The raw text may hold a credential,
/// so `Debug` shows only the display form.
#[derive(Clone, PartialEq, Eq)]
pub struct PortUrl {
    /// The URL exactly as Git resolved it, for the URL policy only.
    pub raw: String,
    /// The URL with any credential redacted, for the UI.
    pub display: String,
}

impl fmt::Debug for PortUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PortUrl({:?})", self.display)
    }
}

/// Every fetch and push URL of a remote, in Git's order, after
/// `insteadOf`/`pushInsteadOf` rewriting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUrls {
    /// Every `url`; a fetch or `ls-remote` goes to the first.
    pub fetch: Vec<PortUrl>,
    /// Every URL a push goes to: each `pushurl`, or each `url` when the
    /// remote has none. A push to the remote reaches all of them.
    pub push: Vec<PortUrl>,
}

/// Where a worktree's Git directory lies, every path resolved (links
/// included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitDirectory {
    /// Inside the worktree, with its common directory: an ordinary
    /// checkout's `.git` directory.
    Own,
    /// A linked worktree as `git worktree add` makes one (a claim's
    /// included): its `.git` file redirects to `<common>/worktrees/<name>`
    /// and that registration's `gitdir` names this worktree's `.git` file
    /// back. The common directory is the main repository's, whose
    /// configuration the consent per remote shows like any other.
    Linked,
    /// Any other redirection outside the worktree: a `.git` file or link
    /// naming another repository's Git directory or another worktree's
    /// registration, a submodule checkout, `--separate-git-dir`, or a
    /// directory that does not resolve. TM-001 counts it as
    /// execution-capable configuration; the coordinators refuse the
    /// repository.
    Redirected,
}

/// What a handoff reads from a repository before anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryFacts {
    /// The worktree root Git resolved.
    pub top_level: PathBuf,
    /// Where its Git directory lies; the coordinators refuse
    /// [`GitDirectory::Redirected`].
    pub git_dir: GitDirectory,
    /// A shallow clone: its root commits are a boundary, not the roots.
    pub shallow: bool,
    /// `HEAD`'s commit, `None` on an unborn branch.
    pub head: Option<GitObjectId>,
    /// The remote the current branch's upstream lives on.
    pub upstream_remote: Option<String>,
    /// Every root commit reachable from `HEAD`, sorted.
    pub root_commits: Vec<GitObjectId>,
    /// Operations in progress and a conflicted index, sorted.
    pub divergent: Vec<DivergentState>,
}

/// A submodule whose pointer or checkout differs from `HEAD`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleFacts {
    /// The submodule's path.
    pub path: RepoPath,
    /// Its worktree holds tracked or untracked changes.
    pub dirty: bool,
}

/// One status snapshot, every path a [`RepoPath`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusFacts {
    /// Tracked paths whose worktree differs from `HEAD`, with the change.
    pub tracked: Vec<(RepoPath, ChangeKind)>,
    /// Changed submodules.
    pub submodules: Vec<SubmoduleFacts>,
    /// Untracked files.
    pub untracked: Vec<RepoPath>,
    /// Untracked directories holding their own repository.
    pub nested_repositories: Vec<RepoPath>,
    /// Ignored paths (a wholly ignored directory once).
    pub ignored: Vec<RepoPath>,
    /// Paths that are not a [`RepoPath`] (not UTF-8, for example).
    pub unrepresentable: usize,
}

/// What a worktree path is, read without following a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeEntry {
    /// A regular file.
    File {
        /// Its size in bytes.
        size: u64,
        /// A NUL in its first 8000 bytes.
        binary: bool,
    },
    /// A symbolic link and its target text (`None` when not UTF-8).
    Symlink {
        /// The link target.
        target: Option<String>,
    },
    /// A directory.
    Directory,
    /// A device, socket, FIFO or other special file.
    Special,
    /// Nothing is there.
    Missing,
}

/// What [`HandoffGit::build_candidate`] builds: the base tree with
/// `include`'s worktree bytes written and `delete` removed.
#[derive(Debug, Clone, Copy)]
pub struct CandidateBuild<'a> {
    /// The base commit.
    pub base: &'a GitObjectId,
    /// Paths whose worktree bytes (file or link) are written.
    pub include: &'a [RepoPath],
    /// Paths removed from the base tree.
    pub delete: &'a [RepoPath],
    /// A file above this many bytes is refused.
    pub max_file_bytes: u64,
}

/// One path a candidate build wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenPath {
    /// The path.
    pub path: RepoPath,
    /// The type the build captured (a file or a link): what the path was
    /// when its bytes were read, which an earlier look may not have seen.
    pub mode: FileMode,
    /// The blob it was written as.
    pub object: GitObjectId,
    /// Whether the bytes start like an LFS pointer.
    pub lfs_pointer: bool,
}

/// A built candidate tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltCandidate {
    /// The tree.
    pub tree: GitObjectId,
    /// Every included path, as written.
    pub written: Vec<WrittenPath>,
}

/// One file of a recursive tree listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    /// The path.
    pub path: RepoPath,
    /// The mode.
    pub mode: FileMode,
    /// The blob, or the commit of a submodule pointer.
    pub object: GitObjectId,
    /// The blob's size; 0 for a submodule pointer.
    pub size: u64,
}

/// A commit's tree, parents and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFacts {
    /// The tree.
    pub tree: GitObjectId,
    /// The parents, in order.
    pub parents: Vec<GitObjectId>,
    /// The message, exactly as stored.
    pub message: String,
}

/// The result of a create-only local ref update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefCreated {
    /// The ref did not exist and now points at the commit.
    Created,
    /// The ref existed and was left as it was.
    Exists(Option<GitObjectId>),
}

/// The result of deleting a local ref at an expected commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefDeleted {
    /// Deleted.
    Deleted,
    /// Absent (`None`) or elsewhere; nothing was deleted.
    NotAtExpected(Option<GitObjectId>),
}

/// The result of moving a local ref from an expected commit to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefMoved {
    /// Moved.
    Moved,
    /// Absent (`None`) or elsewhere; nothing was changed.
    NotAtExpected(Option<GitObjectId>),
}

/// Why a remote refused a ref update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteRejection {
    /// The remote ref exists at a commit the update does not descend from.
    NonFastForward,
    /// A lease did not hold: for a delete, the remote ref is absent or
    /// elsewhere; for a create-only push, the ref already exists.
    StaleLease,
    /// The remote refused it; its scrubbed reason.
    Refused(String),
}

impl RemoteRejection {
    /// The rejection's stable token.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NonFastForward => "non-fast-forward",
            Self::StaleLease => "stale-lease",
            Self::Refused(_) => "refused",
        }
    }
}

/// The outcome of pushing one commit to one remote ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushResult {
    /// The remote ref now points at the commit.
    Pushed,
    /// The remote refused it.
    Rejected(RemoteRejection),
}

/// The outcome of fetching one remote ref into one local ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchResult {
    /// The local ref now points at this commit.
    Fetched(GitObjectId),
    /// The remote has no such ref.
    NotFound,
    /// The update was refused.
    Rejected(RemoteRejection),
}

/// The outcome of deleting a remote ref under a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteDeleted {
    /// Deleted.
    Deleted,
    /// Refused: a stale lease (the ref absent or elsewhere), or another
    /// refusal such as a server hook's.
    Rejected(RemoteRejection),
}

/// One consent-requiring configuration entry, display-safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFindingView {
    /// Where it came from (`global`, `local`...).
    pub scope: String,
    /// The key, redacted.
    pub key: String,
    /// The value, redacted; `None` for a key set without one.
    pub value: Option<String>,
    /// Runs code or chooses what runs (else: security-relevant).
    pub execution_capable: bool,
}

/// The configuration a Git operation against one remote would use.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteConfigFacts {
    /// Every consent-requiring entry, display-safe.
    pub findings: Vec<ConfigFindingView>,
    /// The raw bytes consent is bound to. They can hold a credential:
    /// the coordinators hash them at once and never store or log them.
    pub digest_input: Vec<u8>,
}

impl fmt::Debug for RemoteConfigFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteConfigFacts")
            .field("findings", &self.findings)
            .finish_non_exhaustive()
    }
}

/// The Git operations the handoff coordinators need, and no other.
pub trait HandoffGit {
    /// The repository's facts.
    ///
    /// # Errors
    /// A failed Git call.
    fn repository(&self, repo: &Path) -> Result<RepositoryFacts, GitPortError>;

    /// One status snapshot; the user's index is never written.
    ///
    /// # Errors
    /// A failed Git call.
    fn status(&self, repo: &Path) -> Result<StatusFacts, GitPortError>;

    /// What `path` is in the worktree, read without following a link.
    ///
    /// # Errors
    /// A failed read other than a missing path.
    fn worktree_entry(&self, repo: &Path, path: &RepoPath) -> Result<WorktreeEntry, GitPortError>;

    /// Each path's `filter` attribute, in order.
    ///
    /// # Errors
    /// A failed Git call.
    fn filters(
        &self,
        repo: &Path,
        paths: &[RepoPath],
    ) -> Result<Vec<Option<FilterFinding>>, GitPortError>;

    /// Build a candidate tree in a temporary index: the user's index,
    /// `HEAD` and branch are untouched, no hook runs, no ref is created.
    ///
    /// # Errors
    /// A refused path ([`GitFailure::PathRefused`]) or a failed Git call.
    fn build_candidate(
        &self,
        repo: &Path,
        build: &CandidateBuild<'_>,
    ) -> Result<BuiltCandidate, GitPortError>;

    /// Every file of `treeish`, recursively.
    ///
    /// # Errors
    /// A failed Git call, or a path that is not a [`RepoPath`].
    fn tree_files(&self, repo: &Path, treeish: &GitObjectId)
    -> Result<Vec<TreeFile>, GitPortError>;

    /// The bytes of blob `object`, refused above `max_bytes`.
    ///
    /// # Errors
    /// A failed Git call or a blob over the limit.
    fn read_blob(
        &self,
        repo: &Path,
        object: &GitObjectId,
        max_bytes: u64,
    ) -> Result<Vec<u8>, GitPortError>;

    /// `commit`'s tree, parents and message.
    ///
    /// # Errors
    /// A failed Git call (no such commit included).
    fn commit(&self, repo: &Path, commit: &GitObjectId) -> Result<CommitFacts, GitPortError>;

    /// Every root commit reachable from `commit`, sorted.
    ///
    /// # Errors
    /// A failed Git call.
    fn root_commits(
        &self,
        repo: &Path,
        commit: &GitObjectId,
    ) -> Result<Vec<GitObjectId>, GitPortError>;

    /// A commit of `tree` parented to `base`, unsigned, no hook.
    ///
    /// # Errors
    /// A failed Git call.
    fn create_commit(
        &self,
        repo: &Path,
        tree: &GitObjectId,
        base: &GitObjectId,
        message: &str,
    ) -> Result<GitObjectId, GitPortError>;

    /// Create the local ref `name` at `commit` only if it does not exist.
    ///
    /// # Errors
    /// A failed Git call.
    fn create_ref(
        &self,
        repo: &Path,
        name: &str,
        commit: &GitObjectId,
    ) -> Result<RefCreated, GitPortError>;

    /// Delete the local ref `name` only if it points at `expected`.
    ///
    /// # Errors
    /// A failed Git call.
    fn delete_ref(
        &self,
        repo: &Path,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RefDeleted, GitPortError>;

    /// Move the local ref `name` to `new` in one atomic update, only if it
    /// points at `expected`.
    ///
    /// # Errors
    /// A failed Git call.
    fn move_ref(
        &self,
        repo: &Path,
        name: &str,
        new: &GitObjectId,
        expected: &GitObjectId,
    ) -> Result<RefMoved, GitPortError>;

    /// The commit the local ref `name` points at, or `None` when the ref
    /// does not exist.
    ///
    /// # Errors
    /// A failed Git call.
    fn resolve_ref(&self, repo: &Path, name: &str) -> Result<Option<GitObjectId>, GitPortError>;

    /// `remote`'s URLs; nothing is sent to it.
    ///
    /// # Errors
    /// A failed Git call.
    fn remote_urls(&self, repo: &Path, remote: &str) -> Result<RemoteUrls, GitPortError>;

    /// The consent-requiring configuration an operation against `remote`
    /// would use.
    ///
    /// # Errors
    /// A failed Git call.
    fn remote_config(&self, repo: &Path, remote: &str) -> Result<RemoteConfigFacts, GitPortError>;

    /// Push `commit` to `dst` on `remote`: the exact refspec, never forced,
    /// and create-only: a `dst` that already exists, even at an ancestor
    /// of `commit`, is refused ([`RemoteRejection::StaleLease`], or
    /// [`RemoteRejection::NonFastForward`]) and never moved; one already at
    /// `commit` is [`PushResult::Pushed`] (a retried push).
    ///
    /// # Errors
    /// A failed Git call (authentication, network, deadline...).
    fn push(
        &self,
        repo: &Path,
        remote: &str,
        commit: &GitObjectId,
        dst: &str,
    ) -> Result<PushResult, GitPortError>;

    /// Fetch exactly `src` from `remote` into the local `dst`, never forced.
    ///
    /// # Errors
    /// As [`Self::push`].
    fn fetch(
        &self,
        repo: &Path,
        remote: &str,
        src: &str,
        dst: &str,
    ) -> Result<FetchResult, GitPortError>;

    /// The refs `remote` advertises under `pattern`, with their objects.
    ///
    /// # Errors
    /// As [`Self::push`].
    fn list_remote_refs(
        &self,
        repo: &Path,
        remote: &str,
        pattern: &str,
    ) -> Result<Vec<(String, GitObjectId)>, GitPortError>;

    /// Delete `name` on `remote` only while it points at `expected`.
    ///
    /// # Errors
    /// As [`Self::push`].
    fn delete_remote_ref(
        &self,
        repo: &Path,
        remote: &str,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RemoteDeleted, GitPortError>;

    /// Add a worktree at the absolute `path`, detached at `commit`; the
    /// source checkout's `HEAD`, branch and index are untouched.
    ///
    /// # Errors
    /// A failed Git call.
    fn add_worktree(
        &self,
        repo: &Path,
        path: &Path,
        commit: &GitObjectId,
    ) -> Result<(), GitPortError>;

    /// The commit checked out in the worktree at `path`, or `None` when
    /// nothing, or no worktree of its own, is there.
    ///
    /// # Errors
    /// A failed Git call.
    fn worktree_head(&self, path: &Path) -> Result<Option<GitObjectId>, GitPortError>;

    /// The root of every worktree registered to the repository whose
    /// worktree `repo` is: the main checkout (a bare repository's
    /// directory instead) and each linked worktree, one whose directory
    /// is gone included; canonical where it exists. A claim run from a
    /// linked worktree nests its new checkout inside none of them.
    ///
    /// # Errors
    /// A failed Git call.
    fn worktree_roots(&self, repo: &Path) -> Result<Vec<PathBuf>, GitPortError>;
}
