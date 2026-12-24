//! The memory repository port for the Git Sync profile's "Publish memory"
//! (RSP-001 Profile A, delivery 2): committing and pushing `.engram/`,
//! fetching the upstream, and reading the manifest at the upstream head.

use std::fmt;
use std::path::{Path, PathBuf};

/// The largest `.engram/manifest.json` this port returns (4 MiB, like the
/// Engram adapter's own manifest bound).
pub const MANIFEST_LIMIT_BYTES: u64 = 4 * 1024 * 1024;

/// The fixed commit message of a memory commit.
pub const COMMIT_MESSAGE: &str = "sync engram memories";

/// Why a pull answered [`MemoryRepoError::PullInterrupted`]. Typed and
/// path-free: it names the step that could not complete, never a path,
/// Git's message or a URL, so it is safe to log or show.
///
/// When several added paths stay, the cause is the worst of them, never
/// the one of the last path: a removal that failed (`AddedFileNotRemoved`)
/// outranks a file with other content (`ContentMismatch`), since it hides
/// a worse state. A link or special file (`AddedPathNotAFile`) or an
/// uncomparable name stops the check before any file is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PullInterruptedCause {
    /// The merge was cut off at its deadline; what it wrote was taken back
    /// as far as it could be.
    #[error("cut off at its deadline")]
    CutOff,
    /// The killed merge's index lock could not be removed.
    #[error("the killed merge's index lock stays")]
    StaleLockKept,
    /// The branch head could not be read after the cut-off.
    #[error("the branch head could not be read")]
    HeadUnreadable,
    /// The branch is neither where the pull started nor where it ends.
    #[error("the branch moved elsewhere")]
    BranchMoved,
    /// The files at the added paths could not be compared with the pulled
    /// blobs (a name this platform cannot spell, a failed listing or hash).
    #[error("the added files could not be compared")]
    AddedPathsNotComparable,
    /// A link, special file or unreadable entry stands at an added path.
    #[error("a non-file entry stands at an added path")]
    AddedPathNotAFile,
    /// A file at an added path has other content than the pulled blob (made
    /// meanwhile), so it stays.
    #[error("a file at an added path differs from the pulled content")]
    ContentMismatch,
    /// A file that matched the pulled blob could not be removed.
    #[error("an added file could not be removed")]
    AddedFileNotRemoved,
    /// The two-tree switch could not be run.
    #[error("the take-back switch could not run")]
    SwitchNotRun,
    /// The two-tree switch ran and failed for a reason other than a lock.
    #[error("the take-back switch failed")]
    SwitchFailed,
    /// The merge failed on a lock another process holds and the take-back
    /// switch, which should have found the same lock, ran and failed (one
    /// that could not run is `SwitchNotRun`).
    #[error("the take-back switch failed while a lock was held")]
    LockSwitchFailed,
    /// The take-back switch met a lock another Git process holds.
    #[error("the take-back met a lock another process holds")]
    TakeBackLockHeld,
    /// The pulled paths could not all be rewritten.
    #[error("the pulled paths could not be rewritten")]
    RestoreIncomplete,
}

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
    /// The repository's ignore rules would leave something the manifest
    /// lists out of the commit: the manifest itself (`git check-ignore`) or
    /// an untracked file under `.engram/chunks/`. A file ignored elsewhere
    /// under `.engram/` is the repository's own choice and does not refuse.
    /// Detected before anything is staged; nothing is committed.
    #[error(
        "the manifest or a chunk under .engram is ignored by the memory repository's ignore rules"
    )]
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
    /// The manifest the commit would record is not the one the caller
    /// confirmed ([`MemoryRepoPort::commit_engram_confirmed`]): something
    /// else changed `.engram` meanwhile. Nothing was committed and the
    /// user's index is untouched.
    #[error("the staged manifest is not the confirmed one")]
    ManifestUnconfirmed,
    /// A merge, rebase, cherry-pick or revert is in progress in the memory
    /// repository, or its index holds a conflict: `git commit` would refuse
    /// a commit, and so does Publish. Nothing was written; finish or abort
    /// that operation first.
    #[error("a Git operation is in progress in the memory repository")]
    OperationInProgress,
    /// The current branch and the fetched upstream head each hold commits
    /// the other lacks: a fast-forward is impossible, and nothing is merged
    /// or rewritten. A person reconciles them (RSP-001 D7).
    #[error("the memory repository diverged from its upstream")]
    Diverged,
    /// Local changes the fast-forward would overwrite (for example an export
    /// not yet published): nothing moved, and the changes are kept.
    #[error("local changes in the memory repository are in the way")]
    LocalChanges,
    /// The fast-forward was cut off at its deadline (Git killed mid-way), or
    /// failed and what it had written could not be taken back completely.
    /// What it wrote was taken back as far as it could be; the repository
    /// may need attention before the next pull.
    ///
    /// The cause is a typed, path-free reason kept for diagnostics; it never
    /// carries a path, Git's message or a URL, and the shell answers every
    /// cause with the same code.
    #[error("the pull of the memory repository was cut off or interrupted ({0})")]
    PullInterrupted(PullInterruptedCause),
    /// The fast-forward failed for a reason other than its deadline, a lock
    /// another Git process holds, local changes in the way or a moved
    /// branch, and everything it had written was taken back: the working
    /// tree, the index and the branch are as they were. The cause is not
    /// read from Git's message; a file it could not write (a read-only
    /// folder, a full disk, a file another program holds open) is the usual
    /// one.
    #[error("the pull of the memory repository failed and was taken back")]
    PullFailed,
}

/// The result of committing `.engram/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// A commit holding only `.engram/` changes; its full object name.
    Committed(String),
    /// `.engram/` did not change.
    NothingToCommit,
}

/// What a confirmed commit left to publish: its outcome, and the commit
/// whose manifest was confirmed, the one a push must carry. That is the new
/// commit, or, with nothing to commit, the branch tip the check ran on. It
/// is `None` only on a branch with no commit at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedCommit {
    /// Whether a commit was made.
    pub outcome: CommitOutcome,
    /// Where it must be pushed: the upstream of the branch it was built
    /// on, captured then, so a branch checked out afterwards never
    /// redirects the push.
    pub target: PushTarget,
    /// The confirmed commit's full object name: what a push must carry,
    /// which is not necessarily the branch's tip by the time it runs.
    pub commit: Option<String>,
}

/// A push destination: a remote and the ref on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    /// The remote's name.
    pub remote: String,
    /// The full ref on the remote (`refs/heads/...`).
    pub remote_ref: String,
}

/// What a fast-forward to the fetched upstream head did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastForward {
    /// The branch, its index and its working tree moved to the head.
    Advanced,
    /// The branch already holds the head (it may be ahead of it): nothing
    /// moved.
    UpToDate,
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
    /// The directory of the repository that owns the remote, which a
    /// relative local path resolves against, as Git does.
    base: Option<PathBuf>,
}

impl RemoteUrl {
    /// A URL with the text safe to show for it.
    #[must_use]
    pub fn new(raw: String, redacted: String) -> Self {
        Self {
            raw,
            redacted,
            base: None,
        }
    }

    /// The same URL, owned by the repository whose Git base is `base` (the
    /// directory Git resolves relative remotes from: a worktree's top level,
    /// or the folder itself outside a worktree): a relative local path names
    /// a directory under it, not under the process's working directory.
    #[must_use]
    pub fn owned_by(mut self, base: &Path) -> Self {
        self.base = Some(base.to_path_buf());
        self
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

    /// What the URL names, whatever its spelling ([`remote_identity`]).
    #[must_use]
    pub fn identity(&self) -> RemoteIdentity {
        remote_identity_in(&self.raw, self.base.as_deref())
    }
}

/// The repository a remote URL names, with the spelling and the credentials
/// removed, for comparing two remotes (RSP-001-R10). It never carries a
/// user, a password or a query, so it is safe to hold and hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RemoteIdentity {
    /// A local path or a `file://` URL: the canonical filesystem path, or,
    /// when it does not exist, the path with `.` and `..` resolved on its
    /// text.
    Local(PathBuf),
    /// A network URL or an `scp`-like address: the lowercase host and the
    /// path without its slashes and `.git` suffix. The scheme, the user and
    /// the port are ignored, so `https://h/o/r`, `ssh://git@h/o/r.git` and
    /// `git@h:o/r` are one repository. Over-matching is the safe direction:
    /// the result is a refusal, never a leak.
    Network { host: String, path: String },
}

/// The [`RemoteIdentity`] of a remote URL as Git holds it.
#[must_use]
pub fn remote_identity(raw: &str) -> RemoteIdentity {
    remote_identity_in(raw, None)
}

/// [`remote_identity`] for a remote owned by the repository at `base`: a
/// relative local path resolves against it.
#[must_use]
pub fn remote_identity_in(raw: &str, base: Option<&Path>) -> RemoteIdentity {
    let raw = raw.trim();
    if let Some((scheme, rest)) = raw.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return local_identity(&file_url_path(rest, cfg!(windows)), base);
        }
        // Git decodes URL escapes before it connects, so `%72epo` is `repo`.
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let authority = percent_decode(authority);
        return network_identity(host_of(&authority), &percent_decode(path));
    }
    if let Some((host, path)) = raw.split_once(':')
        && !host.contains('/')
        && host.len() > 1
    {
        // The scp-like form is not a URL: a `%` is a literal for Git.
        return network_identity(host_of(host), path);
    }
    local_identity(raw, base)
}

/// The path of a `file://` URL, `rest` being the text after the scheme:
/// `[host]/path`, percent-decoded.
///
/// With `drives` (Windows), a drive letter names the path in every form Git
/// accepts: `C:/x` (the drive read as a host), `/C:/x`, and
/// `localhost/C:/x`, with `/` or `\\` as separator. The result then starts at
/// the drive. Without it the host is skipped and the rest is the path.
fn file_url_path(rest: &str, drives: bool) -> String {
    if drives && let Some(path) = drive_path(&percent_decode(rest)) {
        return path;
    }
    percent_decode(rest.find('/').map_or("", |at| &rest[at..]))
}

/// `text` from its drive letter on, when `text` is `[localhost][/]X:` and
/// then nothing or a separator.
fn drive_path(text: &str) -> Option<String> {
    let after_host = text
        .get(..9)
        .filter(|head| head.eq_ignore_ascii_case("localhost"))
        .map_or(text, |_| &text[9..]);
    let path = after_host.trim_start_matches(['/', '\\']);
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes.get(2).is_none_or(|&b| b == b'/' || b == b'\\');
    drive.then(|| path.to_string())
}

/// `text` with its valid `%XX` escapes decoded, as Git does: an invalid
/// escape stays literal. Bytes that are not UTF-8 once decoded never name a
/// repository we could compare, so the undecoded text stands (it cannot
/// equal a decoded identity: a refusal is the only risk, never a leak).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(at + 1).copied().and_then(hex),
                bytes.get(at + 2).copied().and_then(hex),
            )
        {
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'%'));
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

fn local_identity(path: &str, base: Option<&Path>) -> RemoteIdentity {
    let path = match base {
        Some(base) => base.join(path),
        None => PathBuf::from(path),
    };
    RemoteIdentity::Local(std::fs::canonicalize(&path).unwrap_or_else(|_| lexical(&path)))
}

/// `path` with `.` and `..` resolved on its text, for a path that does not
/// exist (nothing on disk to canonicalize). A `..` above the root stays at
/// the root, and a leading `..` of a relative path is kept.
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other),
        }
    }
    out
}

/// The host of an authority (`[user[:password]@]host[:port]`), lowercase.
fn host_of(authority: &str) -> &str {
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, rest)| rest);
    if host.starts_with('[') {
        return host.find(']').map_or(host, |end| &host[..=end]);
    }
    host.split(':').next().unwrap_or(host)
}

fn network_identity(host: &str, path: &str) -> RemoteIdentity {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    RemoteIdentity::Network {
        host: host.to_ascii_lowercase(),
        path: path.trim_matches('/').to_string(),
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
    /// Commit only `.engram/`, when it changed, under [`COMMIT_MESSAGE`] and
    /// the user's configured Git identity. Nothing else in the repository is
    /// committed, and no repository filter driver runs.
    ///
    /// Nothing is written unless the commit can be pushed: a detached `HEAD`
    /// or a branch without an upstream is refused first. So is a merge,
    /// rebase, cherry-pick or revert in progress, or a conflicted index, as
    /// `git commit` would refuse them. The commit is built off the branch,
    /// in a temporary index (`HEAD` plus `.engram/` as the working tree has
    /// it). The user's index entries for `.engram/` are then set to the new
    /// commit, and `HEAD` advances to it only by a compare and swap from the
    /// `HEAD` it was built on. A failure before that leaves no commit on the
    /// branch and the user's index as it was.
    ///
    /// # Errors
    ///
    /// - [`MemoryRepoError::NoIdentity`] without a configured identity.
    /// - [`MemoryRepoError::NoUpstream`] on a detached `HEAD` or a branch
    ///   without an upstream.
    /// - [`MemoryRepoError::EngramIgnored`] when the manifest, or any
    ///   untracked file under `.engram/chunks/`, is ignored.
    /// - [`MemoryRepoError::Busy`] when another Git process holds the index
    ///   lock, or moved `HEAD` meanwhile. Their commit stays, this one is on
    ///   no branch, and the `.engram/` index entries go back to `HEAD`.
    /// - [`MemoryRepoError::OperationInProgress`] for a merge, rebase,
    ///   cherry-pick or revert in progress, or a conflicted index.
    /// - Another [`MemoryRepoError`].
    fn commit_engram(&self, repository: &Path) -> Result<CommitOutcome, MemoryRepoError> {
        self.commit_engram_confirmed(repository, &|_| true)
            .map(|confirmed| confirmed.outcome)
    }

    /// [`Self::commit_engram`], committing only what `confirm` accepts: the
    /// `.engram/manifest.json` of the temporary index (`None` when there is
    /// none) is handed to `confirm` before any commit exists, and the commit
    /// records exactly that index. A write to the working tree after the
    /// check stays there.
    ///
    /// # Errors
    ///
    /// - [`MemoryRepoError::ManifestUnconfirmed`] when `confirm` refuses.
    /// - [`MemoryRepoError::Unreadable`] when the manifest is over
    ///   [`MANIFEST_LIMIT_BYTES`] or not a regular file.
    ///
    /// Either way nothing is committed and the user's index is untouched.
    /// Otherwise as [`Self::commit_engram`].
    fn commit_engram_confirmed(
        &self,
        repository: &Path,
        confirm: &dyn Fn(Option<&[u8]>) -> bool,
    ) -> Result<ConfirmedCommit, MemoryRepoError>;

    /// Push the current branch to its upstream, fast-forward only; never
    /// forced.
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::NonFastForward`] when the remote is ahead, or
    /// another [`MemoryRepoError`].
    fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError>;

    /// Push exactly `commit` (a full object name) to `target`, fast-forward
    /// only; never forced. Publish pushes the commit it confirmed to the
    /// destination captured with it ([`ConfirmedCommit`]). Neither a commit
    /// made on the branch afterwards nor another branch checked out
    /// meanwhile changes what is pushed, or where.
    ///
    /// # Errors
    ///
    /// As [`Self::push_current`]; [`MemoryRepoError::Unreadable`] for a
    /// `commit` that is not an object name, or a `target` that is not a
    /// remote name and a `refs/` ref.
    fn push_confirmed(
        &self,
        repository: &Path,
        commit: &str,
        target: &PushTarget,
    ) -> Result<PushOutcome, MemoryRepoError>;

    /// Update the remote-tracking ref of the current branch's upstream.
    ///
    /// # Errors
    ///
    /// [`MemoryRepoError::Offline`] when the remote cannot be reached, or
    /// another [`MemoryRepoError`].
    fn fetch_upstream(&self, repository: &Path) -> Result<FetchOutcome, MemoryRepoError>;

    /// Fast-forward the current branch, its index and its working tree to
    /// `commit` (the head [`Self::fetch_upstream`] returned): Receive's
    /// pull. Never a merge commit, never a rewrite, and no repository filter
    /// runs.
    ///
    /// # Errors
    ///
    /// - [`MemoryRepoError::NoUpstream`] on a detached `HEAD` or a branch
    ///   without an upstream.
    /// - [`MemoryRepoError::OperationInProgress`] for a merge, rebase,
    ///   cherry-pick or revert in progress.
    /// - [`MemoryRepoError::Diverged`] when the branch and `commit` each hold
    ///   commits the other lacks.
    /// - [`MemoryRepoError::LocalChanges`] when a path the pull changes has
    ///   a local change, staged or not, even one that already holds the
    ///   incoming content, or an ignored file the pull would bring in is in
    ///   the way. The user's merge
    ///   configuration (autostash, a squash merge option) never applies.
    /// - [`MemoryRepoError::Busy`] when another process holds the index
    ///   lock, `commit` is not the upstream tracking ref's head (it moved
    ///   since the fetch, or never was), the branch moved during the
    ///   fast-forward, or its ref is locked (what the merge checked out
    ///   before it failed to move the branch is taken back): fetch again and
    ///   retry.
    /// - [`MemoryRepoError::PullInterrupted`] when the merge was cut off at
    ///   its deadline: the index lock only it held is removed and what it
    ///   wrote is taken back as far as it can be, but the repository may
    ///   need attention. Also when the merge failed for another reason and
    ///   the same take-back could not complete.
    /// - [`MemoryRepoError::PullFailed`] when the merge failed for another
    ///   reason (a file it could not write) and its checkout was taken back
    ///   completely: the working tree, the index and the branch are as they
    ///   were.
    /// - Another [`MemoryRepoError`].
    ///
    /// Whatever the error but `PullInterrupted`, nothing moved.
    fn fast_forward(&self, repository: &Path, commit: &str)
    -> Result<FastForward, MemoryRepoError>;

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
    /// [`MemoryRepoError::NotARepository`] when `repository` is not inside a
    /// Git repository (it has no remotes to share), or another
    /// [`MemoryRepoError`] when Git cannot list or read them.
    fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(host: &str, path: &str) -> RemoteIdentity {
        RemoteIdentity::Network {
            host: host.to_string(),
            path: path.to_string(),
        }
    }

    #[test]
    fn every_spelling_of_one_network_repository_has_one_identity() {
        let one = network("h.example", "o/r");
        for url in [
            "https://h.example/o/r",
            "https://h.example/o/r.git",
            "https://h.example/o/r/",
            "https://h.example/o/r.git/",
            "HTTPS://H.Example/o/r",
            "https://user:secret@h.example/o/r",
            "https://h.example:8443/o/r",
            "ssh://git@h.example/o/r",
            "ssh://git@h.example:2222/o/r.git",
            "git@h.example:o/r",
            "git@h.example:o/r.git",
            "h.example:o/r",
            "git@h.example:/o/r",
        ] {
            assert_eq!(remote_identity(url), one, "{url}");
        }
    }

    #[test]
    fn different_repositories_have_different_identities() {
        let base = remote_identity("https://h.example/o/r");
        for url in [
            "https://h.example/o/other",
            "https://h.example/p/r",
            "https://other.example/o/r",
            "git@h.example:o/r2.git",
        ] {
            assert_ne!(remote_identity(url), base, "{url}");
        }
    }

    /// A relative remote whose target does not exist is normalized
    /// lexically (#296): `.` and `..` are resolved on the path's text, so
    /// it names the same identity as its absolute spelling.
    #[test]
    fn a_missing_relative_target_is_normalized_lexically() {
        let base = std::env::temp_dir()
            .join(format!("omnifrons-missing-{}", std::process::id()))
            .join("ws")
            .join("sub");
        let absolute = base
            .parent()
            .and_then(Path::parent)
            .expect("two levels up")
            .join("shared.git");
        let relative = remote_identity_in("../../shared.git", Some(&base));
        assert_eq!(relative, RemoteIdentity::Local(absolute.clone()));
        assert_eq!(relative, remote_identity(absolute.to_str().expect("utf-8")));
        assert_eq!(
            remote_identity_in("./x/../../../shared.git", Some(&base)),
            relative
        );
    }

    #[test]
    fn local_spellings_share_the_canonical_path() {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-remote-identity-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("repo.git")).expect("dir");
        let plain = dir.join("repo.git");
        let plain = plain.to_str().expect("utf-8");
        let one = remote_identity(plain);
        assert!(matches!(one, RemoteIdentity::Local(_)));
        assert_eq!(remote_identity(&format!("{plain}/")), one);
        // Git's own `file://` form: `file:///C:/...` on Windows.
        let (bare, local) = if cfg!(windows) {
            let forward = plain.replace('\\', "/");
            (
                format!("file:///{forward}"),
                format!("file://localhost/{forward}"),
            )
        } else {
            (
                format!("file://{plain}"),
                format!("file://localhost{plain}"),
            )
        };
        assert_eq!(remote_identity(&bare), one);
        assert_eq!(remote_identity(&local), one);
        if cfg!(windows) {
            let forward = plain.replace('\\', "/");
            assert_eq!(remote_identity(&format!("file://{forward}")), one);
            assert_eq!(remote_identity(&format!("file://{plain}")), one);
            assert_eq!(remote_identity(&format!("file:///{plain}")), one);
        }
        assert_eq!(remote_identity(&format!("{plain}/../repo.git")), one);
        assert_ne!(remote_identity(&format!("{plain}.other")), one);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_url_names_a_windows_drive_path_in_every_form_git_accepts() {
        for rest in [
            "C:/x/repo.git",
            "/C:/x/repo.git",
            "localhost/C:/x/repo.git",
            "LocalHost/C:/x/repo.git",
            "/C:/x/repo.git",
            r"C:\x\repo.git",
            r"/C:\x\repo.git",
            r"localhost\C:\x\repo.git",
            "C%3A/x/repo.git",
            "/c:/x/repo.git",
        ] {
            let path = file_url_path(rest, true);
            let norm = path.replace('\\', "/");
            assert!(
                norm.eq_ignore_ascii_case("C:/x/repo.git"),
                "{rest:?} -> {path:?}"
            );
        }
        assert_eq!(file_url_path("C:", true), "C:");
        assert_eq!(file_url_path("/C:/", true), "C:/");
    }

    #[test]
    fn a_file_url_keeps_its_unix_meaning_everywhere_but_on_windows() {
        // Without drive handling nothing changes: the host is skipped and
        // the rest is the path, so `/c:/x` stays a directory called `c:`.
        assert_eq!(file_url_path("/srv/repo.git", false), "/srv/repo.git");
        assert_eq!(
            file_url_path("localhost/srv/repo.git", false),
            "/srv/repo.git"
        );
        assert_eq!(file_url_path("/c:/x", false), "/c:/x");
        assert_eq!(file_url_path("C:/x", false), "/x");
        assert_eq!(file_url_path("", false), "");
        // A host that is not `localhost` is not a drive.
        assert_eq!(file_url_path("host/C:/x", true), "/C:/x");
        assert_eq!(file_url_path("host/srv/r", true), "/srv/r");
        // Backslashes mean nothing in a Unix path.
        assert_eq!(file_url_path(r"/srv/a\b", false), r"/srv/a\b");
    }

    #[test]
    fn url_escapes_are_decoded_before_comparing_remotes() {
        let plain = remote_identity("https://github.com/org/repo.git");
        for disguised in [
            "ssh://git@github.com/org/%72epo.git",
            "https://github.com/org%2Frepo.git",
            "https://github.com/org/repo%2Egit",
            "https://%67ithub.com/org/repo.git",
            "https://github.com/%6Frg/repo.git",
            "https://github.com/org%2frepo.git",
            "https://us%65r@GITHUB.com:443/org/repo.git",
        ] {
            assert_eq!(remote_identity(disguised), plain, "{disguised}");
        }
    }

    #[test]
    fn escapes_are_decoded_in_file_urls_but_never_in_plain_paths() {
        let dir = std::env::temp_dir().join(format!("omnifrons-escapes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("repo.git")).expect("dir");
        let plain = dir.join("repo.git");
        let plain = plain.to_str().expect("utf-8");
        let one = remote_identity(plain);
        let escaped = plain.replace("repo", "%72epo");
        let url = if cfg!(windows) {
            format!("file:///{}", escaped.replace('\\', "/"))
        } else {
            format!("file://{escaped}")
        };
        assert_eq!(remote_identity(&url), one);
        // A plain path and the scp-like form keep a literal `%`.
        assert_ne!(remote_identity(&escaped), one);
        assert_eq!(
            remote_identity("git@github.com:org/%72epo.git"),
            network("github.com", "org/%72epo")
        );
        assert_eq!(
            remote_identity("/srv/100%25/repo.git"),
            RemoteIdentity::Local(PathBuf::from("/srv/100%25/repo.git"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_invalid_or_non_utf8_escape_never_decodes_into_another_identity() {
        // Git keeps an invalid escape as it is; non-UTF-8 bytes cannot name
        // a UTF-8 repository, so the undecoded text is the identity.
        assert_eq!(
            remote_identity("https://h.example/o/%zzr"),
            network("h.example", "o/%zzr")
        );
        assert_eq!(
            remote_identity("https://h.example/o/r%"),
            network("h.example", "o/r%")
        );
        assert_eq!(
            remote_identity("https://h.example/o/r%ff"),
            network("h.example", "o/r%ff")
        );
        assert_ne!(
            remote_identity("https://h.example/o/r%ff"),
            remote_identity("https://h.example/o/r")
        );
    }

    #[test]
    fn a_windows_drive_path_is_a_local_path() {
        assert!(matches!(
            remote_identity(r"C:\work\repo.git"),
            RemoteIdentity::Local(_)
        ));
    }

    #[test]
    fn an_identity_never_carries_credentials() {
        let shown = format!(
            "{:?}",
            remote_identity("https://user:hunter2@h.example/o/r")
        );
        assert!(
            !shown.contains("hunter2") && !shown.contains("user"),
            "{shown}"
        );
    }
}
