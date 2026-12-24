//! The memory repository port of "Publish memory" (RSP-001 Profile A,
//! delivery 2) over [`GitCli`]: commit only `.engram/`, push the current
//! branch to its upstream without force, fetch the upstream, read
//! `.engram/manifest.json` at the upstream head, and list the remotes.
//!
//! Every call goes through the same bounded `Exec` as the handoff's Git
//! calls (scrubbed environment, no hooks, deadlines, capped and scrubbed
//! output). A [`MemoryRepoError`] carries no path, URL or remote answer.
//! The repository must be given at its top level, so a folder inside
//! another repository is never committed into that one.

use std::path::Path;

use omnifrons_app::memory_repo::{
    self as port, COMMIT_MESSAGE, MANIFEST_LIMIT_BYTES, MemoryRepoError, MemoryRepoPort,
    PullInterruptedCause as Cause,
};

use super::error::GitError;
use super::exec::ScratchDir;
use super::remote::{Rejection, every_push_status, rejection, remote_failure};
use super::types::ObjectId;
use super::{GitCli, checked_ref, not_an_option};

const ENGRAM_DIR: &str = ".engram";
/// Where Engram writes the chunks the manifest lists.
const CHUNKS_DIR: &str = ".engram/chunks";
const MANIFEST_PATH: &str = ".engram/manifest.json";

/// The current branch's upstream: where to push, and what to track.
struct Upstream {
    /// The branch as a full ref (`refs/heads/main`).
    branch_ref: String,
    remote: String,
    /// The branch on the remote (`refs/heads/main`).
    remote_ref: String,
    /// The remote-tracking ref (`refs/remotes/origin/main`).
    tracking_ref: String,
}

/// The push destination of `upstream`.
fn target_of(upstream: &Upstream) -> port::PushTarget {
    port::PushTarget {
        remote: upstream.remote.clone(),
        remote_ref: upstream.remote_ref.clone(),
    }
}

/// The object id a plumbing command printed (`write-tree`, `commit-tree`).
fn printed_object_id(stdout: &[u8]) -> Result<ObjectId, MemoryRepoError> {
    ObjectId::parse(String::from_utf8_lossy(stdout).trim()).ok_or(MemoryRepoError::Unreadable)
}

/// An error of a call that stays on this device.
fn local_error(error: &GitError) -> MemoryRepoError {
    match error {
        GitError::GitNotFound
        | GitError::UnsupportedVersion { .. }
        | GitError::Io { .. }
        | GitError::TimedOut { .. } => MemoryRepoError::Unavailable,
        _ => MemoryRepoError::Unreadable,
    }
}

/// The paths `git <args> --name-only -z --no-renames` prints, with the
/// repository filters off (a diff against the working tree runs clean
/// filters). Pathspecs are never given, so no path is read as a pattern.
impl GitCli {
    fn names(
        &self,
        repository: &Path,
        neutralizers: &[std::ffi::OsString],
        args: &[&str],
    ) -> Result<PathSet, MemoryRepoError> {
        let stdout = self
            .exec
            .run_ok(
                self.local("memory pull paths", repository)
                    .args(neutralizers)
                    .args(args)
                    .args(["--name-only", "-z", "--no-renames"]),
            )
            .map_err(|error| local_error(&error))?;
        Ok(stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }
}

impl GitCli {
    /// The paths the pull from `head` to `commit` changes, and those it
    /// adds, once no local change stands on any of them.
    ///
    /// A local change on a path the pull changes is refused, even one that
    /// already holds the incoming content (Git would accept it): the merge
    /// then writes only paths that match `head` in the index and the
    /// working tree, so a take-back restores them exactly. Nothing may stand
    /// where the pull adds a file (Git refuses it too, but only once the
    /// merge runs): a file found there after a merge cut off at its deadline
    /// is then the merge's own.
    fn pulled_paths_clear(
        &self,
        repository: &Path,
        neutralizers: &[std::ffi::OsString],
        head: &ObjectId,
        commit: &ObjectId,
    ) -> Result<(PathSet, PathSet), MemoryRepoError> {
        let pulled = self.names(
            repository,
            neutralizers,
            &["diff", head.as_str(), commit.as_str()],
        )?;
        if !pulled.is_empty() {
            let staged = self.names(
                repository,
                neutralizers,
                &["diff", "--cached", head.as_str()],
            )?;
            let unstaged = self.names(repository, neutralizers, &["diff"])?;
            if pulled
                .iter()
                .any(|path| staged.contains(path) || unstaged.contains(path))
            {
                return Err(MemoryRepoError::LocalChanges);
            }
        }
        let added = self.names(
            repository,
            neutralizers,
            &["diff", "--diff-filter=A", head.as_str(), commit.as_str()],
        )?;
        let deleted = self.names(
            repository,
            neutralizers,
            &["diff", "--diff-filter=D", head.as_str(), commit.as_str()],
        )?;
        if added.iter().any(|path| {
            leading_symlink(repository, path)
                || in_tree(repository, path)
                    .is_none_or(|on_disk| obstructs(&on_disk, path, &deleted))
        }) {
            return Err(MemoryRepoError::LocalChanges);
        }
        Ok((pulled, added))
    }
}

/// Paths as Git prints them (`-z`), one entry each.
type PathSet = std::collections::HashSet<Vec<u8>>;

/// What a take-back of a failed fast-forward needs: where the merge ran and
/// what the pull changes.
#[derive(Clone, Copy)]
struct TakeBack<'a> {
    repository: &'a Path,
    neutralizers: &'a [std::ffi::OsString],
    head: &'a ObjectId,
    commit: &'a ObjectId,
    pulled: &'a PathSet,
    added: &'a PathSet,
}

/// How a take-back ended.
enum TakenBack {
    /// Every step ran: the working tree and the index are as before the
    /// merge.
    Restored,
    /// The two-tree switch met a lock another Git process holds (the index
    /// lock); the added paths were removed, the rest was not touched.
    LockHeld,
    /// A step could not complete, for the cause.
    Incomplete(Cause),
}

/// A fast-forward merge cut off at its deadline, and what was known before
/// it ran.
struct CutOff<'a> {
    back: TakeBack<'a>,
    index_lock: &'a Path,
    lock_before: bool,
    killed_at: std::time::SystemTime,
}

/// How long a lock found after a merge was cut off must stay, unchanged,
/// before it is taken as the killed merge's own.
const LOCK_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether the index lock at `lock` is the killed merge's own: written no
/// later than the kill, and still there, unchanged, after [`LOCK_GRACE`].
fn killed_merges_lock(lock: &Path, killed_at: std::time::SystemTime) -> bool {
    let written = |path: &Path| path.symlink_metadata().and_then(|meta| meta.modified());
    let Ok(first) = written(lock) else {
        return false;
    };
    if first > killed_at {
        return false;
    }
    std::thread::sleep(LOCK_GRACE);
    written(lock).is_ok_and(|again| again == first)
}

/// Whether `on_disk`, standing where the pull adds `path`, is in its way.
/// Nothing there is not. A real directory holding nothing but tracked files
/// the pull deletes is a tracked directory the pull replaces with a file,
/// and is not either (Codex review of #308). Anything else is.
fn obstructs(on_disk: &Path, path: &[u8], deleted: &PathSet) -> bool {
    let Ok(meta) = on_disk.symlink_metadata() else {
        return false;
    };
    !(meta.is_dir() && only_deleted_files(on_disk, path, deleted))
}

/// Whether every file under `dir` (named `prefix` in the repository), at any
/// depth and never through a link, is one of `deleted`.
fn only_deleted_files(dir: &Path, prefix: &[u8], deleted: &PathSet) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Some(name) = os_bytes(&entry.file_name()) else {
            return false;
        };
        let mut named = prefix.to_vec();
        named.push(b'/');
        named.extend_from_slice(&name);
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        let clear = if kind.is_dir() {
            only_deleted_files(&entry.path(), &named, deleted)
        } else {
            deleted.contains(&named)
        };
        if !clear {
            return false;
        }
    }
    true
}

/// `name`'s bytes as Git spells a path; `None` when this platform cannot.
fn os_bytes(name: &std::ffi::OsStr) -> Option<Vec<u8>> {
    #[cfg(unix)]
    let bytes = Some(name.as_bytes().to_vec());
    #[cfg(not(unix))]
    let bytes = name.to_str().map(|text| text.as_bytes().to_vec());
    bytes
}

/// Whether a directory on the way to `path` under `repository` is a
/// symbolic link (or cannot be spelled on this platform): a write or a
/// removal there would reach outside the repository.
fn leading_symlink(repository: &Path, path: &[u8]) -> bool {
    let parts: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
    let mut prefix: Vec<u8> = Vec::new();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        prefix.extend_from_slice(part);
        let Some(dir) = in_tree(repository, &prefix) else {
            return true;
        };
        if dir
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return true;
        }
    }
    false
}

/// `path`, as Git printed it, under `repository`; `None` for a name this
/// platform cannot spell (never taken as absent).
fn in_tree(repository: &Path, path: &[u8]) -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    let name = Some(std::ffi::OsStr::from_bytes(path));
    #[cfg(not(unix))]
    let name = std::str::from_utf8(path).ok().map(std::ffi::OsStr::new);
    name.map(|name| repository.join(name))
}

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt as _;

impl GitCli {
    /// Where the index lock of `repository` is (`git rev-parse --git-path
    /// index.lock`, which follows worktrees).
    fn index_lock(&self, repository: &Path) -> Result<std::path::PathBuf, MemoryRepoError> {
        let stdout = self
            .exec
            .run_ok(self.local("memory index lock", repository).args([
                "rev-parse",
                "--git-path",
                "index.lock",
            ]))
            .map_err(|error| local_error(&error))?;
        let text = String::from_utf8(stdout).map_err(|_| MemoryRepoError::Unreadable)?;
        Ok(repository.join(text.trim_end_matches(['\n', '\r'])))
    }

    /// Recover from a fast-forward merge cut off at its deadline (#306),
    /// as far as it can be done safely, and answer `PullInterrupted`
    /// unless the merge had finished. The killed merge may have left its
    /// index lock, a renamed index and part of the pulled files.
    ///
    /// 1. An index lock that was not there before the merge, was written
    ///    before the merge was killed, and is still there unchanged after a
    ///    grace period is taken as the killed merge's own and removed: the
    ///    killed merge's lock never goes away by itself, and another Git
    ///    process's brief hold (a `git status` refresh) does. A lock that
    ///    fails either test is left, and the take-back then stops at it.
    /// 2. A branch already at `commit` means the merge finished: Git moves
    ///    the branch last.
    /// 3. A branch still at `head` is taken back ([`Self::take_back`]).
    fn after_cut_off(&self, cut: &CutOff<'_>) -> Result<port::FastForward, MemoryRepoError> {
        let back = &cut.back;
        if !cut.lock_before
            && killed_merges_lock(cut.index_lock, cut.killed_at)
            && std::fs::remove_file(cut.index_lock).is_err()
        {
            return Err(MemoryRepoError::PullInterrupted(Cause::StaleLockKept));
        }
        let Ok(now) = self.resolve_commit(back.repository, "HEAD") else {
            return Err(MemoryRepoError::PullInterrupted(Cause::HeadUnreadable));
        };
        if now.as_ref() == Some(back.commit) {
            return Ok(port::FastForward::Advanced);
        }
        if now.as_ref() != Some(back.head) {
            return Err(MemoryRepoError::PullInterrupted(Cause::BranchMoved));
        }
        Err(MemoryRepoError::PullInterrupted(
            match self.take_back(back) {
                TakenBack::Restored => Cause::CutOff,
                TakenBack::LockHeld => Cause::TakeBackLockHeld,
                TakenBack::Incomplete(cause) => cause,
            },
        ))
    }

    /// The two-tree switch from `commit` to `head`: it restores an index the
    /// merge had written or renamed, and the working tree files that index
    /// says the merge changed. A path the merge did not reach already
    /// matches `head` and is kept, and so is a local change of the user's.
    fn switch_back(&self, back: &TakeBack<'_>) -> Result<super::exec::Finished, GitError> {
        self.exec.run(
            self.local("memory take-back", back.repository)
                .args(back.neutralizers)
                .args([
                    "read-tree",
                    "-m",
                    "-u",
                    back.commit.as_str(),
                    back.head.as_str(),
                ]),
        )
    }

    /// Remove the files the merge wrote at the paths the pull adds, and
    /// only those: a file there is the merge's own when its content is the
    /// blob the pull adds at that path: `hash-object` maps the bytes on
    /// disk back through Git's own checkout conversions (`core.autocrlf`,
    /// the `text` and `eol` attributes), as the merge applied them, and the
    /// neutralizers keep every external filter driver off, as for the merge.
    /// Anything else was put there
    /// meanwhile (the user, another Git process) and stays. `false` when a
    /// file stays, or one cannot be compared, for the cause.
    fn remove_added(&self, back: &TakeBack<'_>) -> Result<(), Cause> {
        if back.added.is_empty() {
            return Ok(());
        }
        let Ok(blobs) = self.added_blobs(back) else {
            return Err(Cause::AddedPathsNotComparable);
        };
        // The files standing at added paths, in a fixed order.
        let mut standing: Vec<(&Vec<u8>, std::path::PathBuf)> = Vec::new();
        let mut names: Vec<&Vec<u8>> = back.added.iter().collect();
        names.sort_unstable();
        for path in names {
            // Never through a link: the check before the merge refused one,
            // so a link here now was made meanwhile.
            if leading_symlink(back.repository, path) {
                return Err(Cause::AddedPathNotAFile);
            }
            // A name this platform cannot spell is not known to be absent
            // (the old take-back skipped it silently): the repository needs
            // a look.
            let Some(on_disk) = in_tree(back.repository, path) else {
                return Err(Cause::AddedPathsNotComparable);
            };
            match on_disk.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                // A directory still there is one the merge never replaced
                // (a tracked directory the pull turns into a file): it
                // stays, and its files are rewritten below with the other
                // pulled paths.
                Ok(meta) if meta.is_dir() => {}
                Ok(meta) if meta.is_file() => standing.push((path, on_disk)),
                // Unreadable, or a link or special file: never the merge's
                // blob.
                _ => return Err(Cause::AddedPathNotAFile),
            }
        }
        if standing.is_empty() {
            return Ok(());
        }
        // `--stdin-paths` reads one path per line.
        if standing.iter().any(|(path, _)| path.contains(&b'\n')) {
            return Err(Cause::AddedPathsNotComparable);
        }
        let input: Vec<u8> = standing
            .iter()
            .flat_map(|(path, _)| path.iter().copied().chain(std::iter::once(b'\n')))
            .collect();
        let Ok(hashed) = self.exec.run_ok(
            self.local("memory take-back hash", back.repository)
                .args(back.neutralizers)
                .args(["hash-object", "--stdin-paths"])
                .stdin(input),
        ) else {
            return Err(Cause::AddedPathsNotComparable);
        };
        let printed = String::from_utf8_lossy(&hashed);
        let ids: Vec<&str> = printed.lines().collect();
        if ids.len() != standing.len() {
            return Err(Cause::AddedPathsNotComparable);
        }
        let mut outcome = Ok(());
        for ((path, on_disk), id) in standing.iter().zip(ids) {
            if blobs.get(*path).is_some_and(|blob| blob == id) {
                if let Err(error) = std::fs::remove_file(on_disk)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    outcome = Err(Cause::AddedFileNotRemoved);
                }
            } else if outcome.is_ok() {
                // A failed removal outranks a mismatch (see the enum), and
                // the order of the paths never decides.
                outcome = Err(Cause::ContentMismatch);
            }
        }
        outcome
    }

    /// The blob the pull adds at each added path (`diff --raw -z`, the
    /// full object names).
    fn added_blobs(
        &self,
        back: &TakeBack<'_>,
    ) -> Result<std::collections::HashMap<Vec<u8>, String>, MemoryRepoError> {
        let stdout = self
            .exec
            .run_ok(
                self.local("memory take-back blobs", back.repository)
                    .args(back.neutralizers)
                    .args([
                        "diff",
                        "--raw",
                        "-z",
                        "--no-abbrev",
                        "--no-renames",
                        "--diff-filter=A",
                        back.head.as_str(),
                        back.commit.as_str(),
                    ]),
            )
            .map_err(|error| local_error(&error))?;
        // `:<mode> <mode> <old> <new> A` NUL `<path>` NUL, per added path.
        let mut fields = stdout.split(|byte| *byte == 0).filter(|f| !f.is_empty());
        let mut blobs = std::collections::HashMap::new();
        while let Some(meta) = fields.next() {
            let path = fields.next().ok_or(MemoryRepoError::Unreadable)?;
            let meta = String::from_utf8_lossy(meta);
            let new = meta.split(' ').nth(3).ok_or(MemoryRepoError::Unreadable)?;
            blobs.insert(path.to_vec(), new.to_owned());
        }
        Ok(blobs)
    }

    /// The answer for a fast-forward merge that failed with the branch still
    /// at `head`, after taking back what it wrote.
    fn after_failed_merge(
        &self,
        merged: &super::exec::Finished,
        back: &TakeBack<'_>,
    ) -> MemoryRepoError {
        // A lock the merge could not take is `Busy`: the index lock (the
        // merge wrote nothing, and the take-back finds the same lock) or a
        // branch ref's, whose checkout was just taken back. Which lock is
        // never read from its path, so a branch named `index` is no index
        // lock (#305). The two-tree switch alone takes it back: it writes
        // nothing while the index lock is held, and a file at an added path
        // may be another Git process's own (a concurrent pull of the same
        // upstream), so no file is removed or rewritten here. With a branch
        // ref's lock the merge had written the index, and the switch takes
        // back what it wrote, added paths included.
        if merged.stderr.contains(LOCK_HELD) {
            // Only a switch that succeeded or met the same lock proves the
            // merge's checkout is back (or never was): any other outcome,
            // failed or not run, may leave part of the pull checked out.
            return match self.switch_back(back) {
                Ok(taken_back) if taken_back.success() || taken_back.stderr.contains(LOCK_HELD) => {
                    MemoryRepoError::Busy
                }
                Ok(_) => MemoryRepoError::PullInterrupted(Cause::LockSwitchFailed),
                Err(_) => MemoryRepoError::PullInterrupted(Cause::SwitchNotRun),
            };
        }
        // Any other failure (a file it could not write) may have left the
        // pulled changes checked out on the unmoved branch: the same
        // take-back as after a cut-off, the added paths removed, the
        // two-tree switch, the pulled paths rewritten. A path the merge did
        // not reach already matches `head` and is kept, and so is a local
        // change of the user's, as the merge kept it.
        match self.take_back(back) {
            // Nothing moved, whatever the merge failed on: its own answer,
            // neither "local changes in the way" nor "Git is unavailable".
            TakenBack::Restored => MemoryRepoError::PullFailed,
            // The tree may hold part of the pull: the repository needs a look.
            TakenBack::LockHeld => MemoryRepoError::PullInterrupted(Cause::TakeBackLockHeld),
            TakenBack::Incomplete(cause) => MemoryRepoError::PullInterrupted(cause),
        }
    }

    /// Take back what a failed fast-forward wrote while the branch is still
    /// at `head`. Every path the pull adds is removed first. The two-tree
    /// switch from `commit` to `head` then restores an index the merge had
    /// renamed, and every pulled path in `head` is rewritten from that
    /// index. The pull touched only paths that matched `head` and added
    /// only paths where nothing stood ([`Self::pulled_paths_clear`]), so
    /// this restores what was there.
    fn take_back(&self, back: &TakeBack<'_>) -> TakenBack {
        // The added paths first: nothing stood there before the merge, and
        // the switch below refuses to remove a file the index does not hold.
        if let Err(cause) = self.remove_added(back) {
            return TakenBack::Incomplete(cause);
        }
        let Ok(switched) = self.switch_back(back) else {
            return TakenBack::Incomplete(Cause::SwitchNotRun);
        };
        if !switched.success() {
            return if switched.stderr.contains(LOCK_HELD) {
                TakenBack::LockHeld
            } else {
                TakenBack::Incomplete(Cause::SwitchFailed)
            };
        }
        let restore: Vec<u8> = back
            .pulled
            .iter()
            .filter(|path| !back.added.contains(*path))
            .flat_map(|path| path.iter().copied().chain(std::iter::once(0)))
            .collect();
        if !restore.is_empty() {
            let rewritten = self.exec.run(
                self.local("memory take-back restore", back.repository)
                    .args(back.neutralizers)
                    .args(["checkout-index", "-f", "-q", "-z", "--stdin"])
                    .stdin(restore),
            );
            if !rewritten.is_ok_and(|finished| finished.success()) {
                return TakenBack::Incomplete(Cause::RestoreIncomplete);
            }
        }
        TakenBack::Restored
    }
}

/// Git's own words (under `LC_ALL=C`) for a lock file it could not create,
/// never any path that merely ends in `.lock`.
const LOCK_HELD: &str = ".lock': File exists";

/// An error of a call that reaches the remote.
fn network_error(error: &GitError) -> MemoryRepoError {
    match error {
        GitError::RemoteUnavailable { .. } | GitError::TimedOut { .. } => MemoryRepoError::Offline,
        GitError::AuthenticationFailed { .. } => MemoryRepoError::AuthenticationFailed,
        other => local_error(other),
    }
}

impl GitCli {
    /// Refuse a folder that is not the top level of a work tree.
    fn memory_top_level(&self, repo: &Path) -> Result<(), MemoryRepoError> {
        let finished = self
            .exec
            .run(self.local("memory top level", repo).args([
                "rev-parse",
                "--is-inside-work-tree",
                "--show-prefix",
            ]))
            .map_err(|error| local_error(&error))?;
        if !finished.success() {
            return Err(MemoryRepoError::NotARepository);
        }
        let text = finished.stdout_text();
        let mut lines = text.split('\n');
        let inside = lines.next() == Some("true");
        let at_top = lines.all(str::is_empty);
        if inside && at_top {
            Ok(())
        } else {
            Err(MemoryRepoError::NotARepository)
        }
    }

    /// Whether Git has a configured author and committer identity (never
    /// guessed from the account and host: `user.useConfigOnly`).
    fn memory_identity_configured(&self, repo: &Path) -> Result<bool, MemoryRepoError> {
        for ident in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
            let finished = self
                .exec
                .run(self.local("memory identity", repo).args([
                    "-c",
                    "user.useConfigOnly=true",
                    "var",
                    ident,
                ]))
                .map_err(|error| local_error(&error))?;
            if !finished.success() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The current branch's upstream, or `None` for a detached `HEAD`, a
    /// branch with none, or one that tracks a local branch.
    fn memory_upstream(&self, repo: &Path) -> Result<Option<Upstream>, MemoryRepoError> {
        let head = self
            .exec
            .run(
                self.local("memory branch", repo)
                    .args(["symbolic-ref", "--quiet", "HEAD"]),
            )
            .map_err(|error| local_error(&error))?;
        match head.code {
            Some(0) => {}
            Some(1) => return Ok(None),
            _ => return Err(MemoryRepoError::Unreadable),
        }
        let branch_ref = head.stdout_text();
        let format = "--format=%(upstream:remotename)%09%(upstream:remoteref)%09%(upstream)";
        let stdout = self
            .exec
            .run_ok(self.local("memory upstream", repo).args([
                "for-each-ref",
                format,
                branch_ref.as_str(),
            ]))
            .map_err(|error| local_error(&error))?;
        let text = String::from_utf8_lossy(&stdout);
        let mut fields = text.trim_end().split('\t');
        let (Some(remote), Some(remote_ref), Some(tracking_ref)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Ok(None);
        };
        if remote.is_empty() || remote == "." || remote_ref.is_empty() || tracking_ref.is_empty() {
            return Ok(None);
        }
        not_an_option("memory upstream", "remote", remote).map_err(|error| local_error(&error))?;
        checked_ref("memory upstream", &branch_ref).map_err(|error| local_error(&error))?;
        checked_ref("memory upstream", remote_ref).map_err(|error| local_error(&error))?;
        checked_ref("memory upstream", tracking_ref).map_err(|error| local_error(&error))?;
        Ok(Some(Upstream {
            branch_ref,
            remote: remote.to_owned(),
            remote_ref: remote_ref.to_owned(),
            tracking_ref: tracking_ref.to_owned(),
        }))
    }

    /// Whether the ignore rules would exclude `.engram/manifest.json`,
    /// whether or not it is already tracked (`check-ignore --no-index`
    /// exits 0 for an ignored path and 1 for one that is not; the path is a
    /// fixed literal, and `check-ignore` takes no pathspec magic).
    fn memory_engram_ignored(&self, repo: &Path) -> Result<bool, MemoryRepoError> {
        let finished = self
            .exec
            .run(self.local("memory ignore check", repo).args([
                "check-ignore",
                "--quiet",
                "--no-index",
                "--",
                MANIFEST_PATH,
            ]))
            .map_err(|error| local_error(&error))?;
        match finished.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(MemoryRepoError::Unreadable),
        }
    }

    /// Whether a merge, rebase, cherry-pick or revert is in progress, or the
    /// index holds a conflict: `git commit` refuses a commit then, and so
    /// does Publish, so the user's operation is never interleaved with one.
    fn memory_operation_in_progress(&self, repo: &Path) -> Result<bool, MemoryRepoError> {
        const STATE_PATHS: [&str; 5] = [
            "MERGE_HEAD",
            "rebase-merge",
            "rebase-apply",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
        ];
        let mut call = self.local("memory state", repo).arg("rev-parse");
        for name in STATE_PATHS {
            call = call.args(["--git-path", name]);
        }
        let paths = self
            .exec
            .run_ok(call)
            .map_err(|error| local_error(&error))?;
        let paths = String::from_utf8_lossy(&paths);
        if paths.lines().any(|path| repo.join(path).exists()) {
            return Ok(true);
        }
        let unmerged = self
            .exec
            .run_ok(
                self.local("memory unmerged", repo)
                    .args(["ls-files", "--unmerged", "-z"]),
            )
            .map_err(|error| local_error(&error))?;
        Ok(!unmerged.is_empty())
    }

    /// The tree `commit` records.
    fn tree_of(&self, repo: &Path, commit: &ObjectId) -> Result<ObjectId, MemoryRepoError> {
        self.commit_info(repo, commit)
            .map(|info| info.tree)
            .map_err(|error| local_error(&error))
    }

    /// Best effort: restore the index entries for `.engram` to `HEAD`,
    /// leaving every file as it is. A failure here (for example a lock held
    /// by another process) cannot be reported better than the error that
    /// led here.
    fn unstage_engram(&self, repo: &Path, neutralizers: &[std::ffi::OsString]) {
        let _ = self
            .exec
            .run(self.local("memory unstage", repo).args(neutralizers).args([
                "--literal-pathspecs",
                "reset",
                "--quiet",
                "HEAD",
                "--",
                ENGRAM_DIR,
            ]));
    }

    /// Delete a remote-tracking ref (and nothing else).
    fn drop_tracking_ref(&self, repo: &Path, tracking_ref: &str) -> Result<(), MemoryRepoError> {
        if !tracking_ref.starts_with("refs/remotes/") {
            return Err(MemoryRepoError::Unreadable);
        }
        self.exec
            .run_ok(self.local("memory drop tracking ref", repo).args([
                "update-ref",
                "-d",
                tracking_ref,
            ]))
            .map(|_| ())
            .map_err(|error| local_error(&error))
    }
}

impl MemoryRepoPort for GitCli {
    fn commit_engram_confirmed(
        &self,
        repository: &Path,
        confirm: &dyn Fn(Option<&[u8]>) -> bool,
    ) -> Result<port::ConfirmedCommit, MemoryRepoError> {
        self.memory_top_level(repository)?;
        if !self.memory_identity_configured(repository)? {
            return Err(MemoryRepoError::NoIdentity);
        }
        // A commit that cannot be pushed must never land. The branch is
        // also the ref the commit lands on, named, never through `HEAD`.
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Err(MemoryRepoError::NoUpstream);
        };
        if self.memory_engram_ignored(repository)? {
            return Err(MemoryRepoError::EngramIgnored);
        }
        // The user's merge, rebase, cherry-pick or revert is never
        // interleaved with a memory commit.
        if self.memory_operation_in_progress(repository)? {
            return Err(MemoryRepoError::OperationInProgress);
        }
        // No repository filter driver runs on any call that reads the
        // working tree or refreshes an index: `add`, `write-tree` and the
        // `reset` of the user's index included.
        let neutralizers = self
            .filter_neutralizers(repository)
            .map_err(|error| local_error(&error))?;
        // The commit is built off the branch, in a temporary index: `HEAD`
        // as it is now, plus `.engram` as the working tree has it. The check
        // runs on exactly that index, the commit object is made from it,
        // and `HEAD` advances to it only by a compare and swap from
        // `before`. A refusal leaves no commit and the user's index as it
        // was, and a `HEAD` that moved meanwhile drops nothing.
        let before = self
            .resolve_commit(repository, "HEAD")
            .map_err(|error| local_error(&error))?;
        let Some(commit) =
            self.build_engram_commit(repository, before.as_ref(), &neutralizers, confirm)?
        else {
            // Nothing new: the confirmed manifest is the one `before` holds,
            // and `before` is what a push carries, whatever the branch
            // holds by then.
            return Ok(port::ConfirmedCommit {
                outcome: port::CommitOutcome::NothingToCommit,
                target: target_of(&upstream),
                commit: before.map(|before| before.as_str().to_owned()),
            });
        };
        self.advance_head(
            repository,
            &upstream.branch_ref,
            &commit,
            before.as_ref(),
            &neutralizers,
        )?;
        Ok(port::ConfirmedCommit {
            outcome: port::CommitOutcome::Committed(commit.as_str().to_owned()),
            target: target_of(&upstream),
            commit: Some(commit.as_str().to_owned()),
        })
    }

    fn push_current(&self, repository: &Path) -> Result<port::PushOutcome, MemoryRepoError> {
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Ok(port::PushOutcome::NoUpstream);
        };
        self.push_refspec(
            repository,
            &upstream.remote,
            &upstream.branch_ref,
            &upstream.remote_ref,
        )
    }

    fn push_confirmed(
        &self,
        repository: &Path,
        commit: &str,
        target: &port::PushTarget,
    ) -> Result<port::PushOutcome, MemoryRepoError> {
        let commit = ObjectId::parse(commit).ok_or(MemoryRepoError::Unreadable)?;
        not_an_option("memory push", "remote", &target.remote)
            .and_then(|()| checked_ref("memory push", &target.remote_ref).map(|_| ()))
            .map_err(|_| MemoryRepoError::Unreadable)?;
        self.push_refspec(
            repository,
            &target.remote,
            commit.as_str(),
            &target.remote_ref,
        )
    }

    fn fetch_upstream(&self, repository: &Path) -> Result<port::FetchOutcome, MemoryRepoError> {
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Ok(port::FetchOutcome::NoUpstream);
        };
        // The remote-tracking ref mirrors the remote, so it is forced (`+`):
        // a remote whose history was rewritten must not wedge it. Nothing
        // else is fetched or written, and every object is checked.
        let finished = self
            .exec
            .run(self.network("memory fetch", repository).args([
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "transfer.fsckObjects=true",
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--no-prune",
                "--refmap=",
                upstream.remote.as_str(),
                &format!("+{}:{}", upstream.remote_ref, upstream.tracking_ref),
            ]))
            .map_err(|error| network_error(&error))?;
        if !finished.success() {
            if finished.stderr.contains("couldn't find remote ref") {
                // The remote branch is gone: its tracking ref must not
                // keep answering for it. Dropping it is best effort (a ref
                // lock held by another git process makes it fail): the
                // answer is `NoUpstream` either way, and a caller that sees
                // `NoUpstream` never weighs the upstream manifest.
                let _ = self.drop_tracking_ref(repository, &upstream.tracking_ref);
                return Ok(port::FetchOutcome::NoUpstream);
            }
            return Err(network_error(&remote_failure(finished)));
        }
        match self
            .resolve_commit(repository, &upstream.tracking_ref)
            .map_err(|error| local_error(&error))?
        {
            Some(commit) => Ok(port::FetchOutcome::Fetched(commit.as_str().to_owned())),
            None => Err(MemoryRepoError::Unreadable),
        }
    }

    fn fast_forward(
        &self,
        repository: &Path,
        commit: &str,
    ) -> Result<port::FastForward, MemoryRepoError> {
        self.memory_top_level(repository)?;
        let commit = ObjectId::parse(commit).ok_or(MemoryRepoError::Unreadable)?;
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Err(MemoryRepoError::NoUpstream);
        };
        // Only the fetched upstream head: a tracking ref that moved since
        // the fetch (another fetch) or a commit that never was its head is
        // refused, and Receive fetches again.
        let tracked = self
            .resolve_commit(repository, &upstream.tracking_ref)
            .map_err(|error| local_error(&error))?
            .ok_or(MemoryRepoError::NoUpstream)?;
        if tracked != commit {
            return Err(MemoryRepoError::Busy);
        }
        if self.memory_operation_in_progress(repository)? {
            return Err(MemoryRepoError::OperationInProgress);
        }
        let head = self
            .resolve_commit(repository, "HEAD")
            .map_err(|error| local_error(&error))?
            .ok_or(MemoryRepoError::NoUpstream)?;
        let ancestor = |a: &ObjectId, b: &ObjectId| {
            self.is_ancestor(repository, a, b)
                .map_err(|error| local_error(&error))
        };
        if head == commit || ancestor(&commit, &head)? {
            return Ok(port::FastForward::UpToDate);
        }
        if !ancestor(&head, &commit)? {
            return Err(MemoryRepoError::Diverged);
        }
        // The checkout writes the working tree, which may run a smudge
        // filter: the filters stay off, as on every Publish call.
        let neutralizers = self
            .filter_neutralizers(repository)
            .map_err(|error| local_error(&error))?;
        let (pulled, added) = self.pulled_paths_clear(repository, &neutralizers, &head, &commit)?;
        let index_lock = self.index_lock(repository)?;
        let lock_before = index_lock.symlink_metadata().is_ok();
        let ran = self.exec.run(
            self.local("memory fast-forward", repository)
                .args(&neutralizers)
                .args([
                    "merge",
                    "--ff-only",
                    // The user's configuration never changes what the
                    // pull does: no autostash (it would reapply local
                    // changes with conflicts and still succeed), no
                    // squash (the working tree would move without the
                    // branch), and an ignored file in the way is
                    // refused, never overwritten.
                    "--no-autostash",
                    "--no-squash",
                    "--no-overwrite-ignore",
                    "--quiet",
                    "--no-edit",
                    "--no-verify",
                    commit.as_str(),
                ]),
        );
        let merged = match ran {
            Ok(merged) => merged,
            Err(GitError::TimedOut { .. }) => {
                return self.after_cut_off(&CutOff {
                    back: TakeBack {
                        repository,
                        neutralizers: &neutralizers,
                        head: &head,
                        commit: &commit,
                        pulled: &pulled,
                        added: &added,
                    },
                    index_lock: &index_lock,
                    lock_before,
                    killed_at: std::time::SystemTime::now(),
                });
            }
            Err(error) => return Err(local_error(&error)),
        };
        if merged.success() {
            return Ok(port::FastForward::Advanced);
        }
        if merged.stderr.contains("would be overwritten") {
            return Err(MemoryRepoError::LocalChanges);
        }
        // A branch another process moved after the checks above is refused
        // by the merge; the next Receive classifies it afresh.
        let moved = self
            .resolve_commit(repository, "HEAD")
            .map_err(|error| local_error(&error))?;
        if moved.as_ref() != Some(&head) {
            return Err(MemoryRepoError::Busy);
        }
        Err(self.after_failed_merge(
            &merged,
            &TakeBack {
                repository,
                neutralizers: &neutralizers,
                head: &head,
                commit: &commit,
                pulled: &pulled,
                added: &added,
            },
        ))
    }

    fn manifest_at_upstream(
        &self,
        repository: &Path,
    ) -> Result<port::UpstreamManifest, MemoryRepoError> {
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Ok(port::UpstreamManifest::NoUpstream);
        };
        let Some(head) = self
            .resolve_commit(repository, &upstream.tracking_ref)
            .map_err(|error| local_error(&error))?
        else {
            return Ok(port::UpstreamManifest::NoUpstream);
        };
        Ok(match self.manifest_in(repository, &head)? {
            Some(bytes) => port::UpstreamManifest::Present(bytes),
            None => port::UpstreamManifest::Absent,
        })
    }

    fn remotes(&self, repository: &Path) -> Result<Vec<port::RepoRemote>, MemoryRepoError> {
        let names = self
            .exec
            .run_ok(self.local("memory remotes", repository).arg("remote"))
            .map_err(|error| match &error {
                // `Exec` pins the C locale, so Git's words are stable.
                GitError::Failed { stderr, .. } if stderr.contains("not a git repository") => {
                    MemoryRepoError::NotARepository
                }
                other => local_error(other),
            })?;
        let base = self.remote_base(repository)?;
        let to_port = |urls: Vec<super::types::RemoteUrl>| -> Vec<port::RemoteUrl> {
            urls.iter()
                .map(|url| {
                    port::RemoteUrl::new(url.as_str().to_owned(), url.redacted()).owned_by(&base)
                })
                .collect()
        };
        String::from_utf8_lossy(&names)
            .lines()
            .filter(|name| !name.is_empty())
            .map(|name| {
                let urls = self
                    .remote_urls(repository, name)
                    .map_err(|error| local_error(&error))?;
                Ok(port::RepoRemote {
                    name: name.to_owned(),
                    fetch: to_port(urls.fetch),
                    push: to_port(urls.push),
                })
            })
            .collect()
    }
}

impl GitCli {
    /// Push `source` (a ref or an object name) to `remote_ref` on `remote`.
    fn push_refspec(
        &self,
        repository: &Path,
        remote: &str,
        source: &str,
        remote_ref: &str,
    ) -> Result<port::PushOutcome, MemoryRepoError> {
        let push_urls = self
            .remote_urls(repository, remote)
            .map_err(|error| local_error(&error))?
            .push
            .len();
        // A plain refspec, never `+`, never `--force`: a remote that is
        // ahead refuses it.
        let finished = self
            .exec
            .run(self.network("memory push", repository).args([
                "push",
                "--porcelain",
                "--no-verify",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--no-signed",
                remote,
                &format!("{source}:{remote_ref}"),
            ]))
            .map_err(|error| network_error(&error))?;
        let statuses = every_push_status("memory push", finished, remote_ref, push_urls)
            .map_err(|error| network_error(&error))?;
        let mut pushed = false;
        let mut refused = None;
        for (flag, summary) in statuses {
            match flag {
                '*' | ' ' => pushed = true,
                '=' => {}
                '!' => {
                    let error = match rejection(&summary) {
                        Rejection::NonFastForward => MemoryRepoError::NonFastForward,
                        _ => MemoryRepoError::Rejected,
                    };
                    refused = match refused {
                        Some(MemoryRepoError::NonFastForward) => refused,
                        _ => Some(error),
                    };
                }
                _ => return Err(MemoryRepoError::Unreadable),
            }
        }
        match (refused, pushed) {
            (Some(error), _) => Err(error),
            (None, true) => Ok(port::PushOutcome::Pushed),
            (None, false) => Ok(port::PushOutcome::UpToDate),
        }
    }

    /// The commit of `HEAD` (`before`) plus `.engram` as the working tree
    /// has it, built in a temporary index and on no branch, if `confirm`
    /// accepts that index's manifest; `None` when there is nothing new.
    fn build_engram_commit(
        &self,
        repository: &Path,
        before: Option<&ObjectId>,
        neutralizers: &[std::ffi::OsString],
        confirm: &dyn Fn(Option<&[u8]>) -> bool,
    ) -> Result<Option<ObjectId>, MemoryRepoError> {
        let scratch = ScratchDir::create(&self.scratch_root, "memory-index")
            .map_err(|_| MemoryRepoError::Unavailable)?;
        let index: std::ffi::OsString = scratch.path().join("index").into_os_string();
        // Every call on it runs with the filters off: even `write-tree` can
        // run a clean filter over an index whose entries carry no stat data.
        let indexed = |operation| {
            self.local(operation, repository)
                .env("GIT_INDEX_FILE", index.clone())
                .args(neutralizers)
        };
        let base = before.map_or("--empty", ObjectId::as_str);
        self.exec
            .run_ok(indexed("memory read-tree").args(["read-tree", base]))
            .map_err(|error| local_error(&error))?;
        // `add --all` skips an untracked file the ignore rules match, and
        // the commit would then lack a chunk the manifest lists (#315). Any
        // such file under `.engram/chunks` that stands on disk is refused
        // here (a file ignored elsewhere under `.engram`, a scratch file
        // for example, is the repository's own choice),
        // against the index just read: a tracked file a rule now matches
        // is in it, so it is staged as ever.
        let ignored = self
            .exec
            .run_ok(indexed("memory ignored files").args([
                "--literal-pathspecs",
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
                "--",
                CHUNKS_DIR,
            ]))
            .map_err(|error| local_error(&error))?;
        if !ignored.is_empty() {
            return Err(MemoryRepoError::EngramIgnored);
        }
        let staged = self
            .exec
            .run(indexed("memory add").args([
                "--literal-pathspecs",
                "add",
                "--all",
                "--",
                ENGRAM_DIR,
            ]))
            .map_err(|error| local_error(&error))?;
        if !staged.success() {
            // Neither the folder nor anything tracked under it exists.
            if staged.stderr.contains("did not match any files") {
                return if confirm(None) {
                    Ok(None)
                } else {
                    Err(MemoryRepoError::ManifestUnconfirmed)
                };
            }
            return Err(local_error(&staged.into_failure()));
        }
        // Only the caller's refusal is `ManifestUnconfirmed`; a staged
        // manifest that cannot be read keeps its own error, which a retry
        // does not clear.
        let manifest = self.staged_manifest(repository, indexed("memory staged manifest"))?;
        if !confirm(manifest.as_deref()) {
            return Err(MemoryRepoError::ManifestUnconfirmed);
        }
        let tree = self
            .exec
            .run_ok(indexed("memory write-tree").arg("write-tree"))
            .map_err(|error| local_error(&error))
            .and_then(|stdout| printed_object_id(&stdout))?;
        if let Some(before) = before
            && self.tree_of(repository, before)? == tree
        {
            return Ok(None);
        }
        let mut commit_tree = self
            .local("memory commit", repository)
            .args([
                "-c",
                "user.useConfigOnly=true",
                "commit-tree",
                "--no-gpg-sign",
            ])
            .arg(tree.as_str());
        if let Some(before) = before {
            commit_tree = commit_tree.args(["-p", before.as_str()]);
        }
        let commit = self
            .exec
            .run_ok(commit_tree.args(["-m", COMMIT_MESSAGE]))
            .map_err(|error| local_error(&error))
            .and_then(|stdout| printed_object_id(&stdout))?;
        Ok(Some(commit))
    }

    /// Set the user's index entries for `.engram` to `commit`, then move
    /// `branch` (the checked-out branch, named) to it only from `before` (a
    /// compare and swap). `Busy` when another process holds the index lock
    /// (nothing committed), moved the branch (their commit stays), or
    /// checked out another branch meanwhile (the commit is on `branch`,
    /// which is not the one a push would carry now). In the last two cases
    /// the `.engram` entries go back to `HEAD`.
    fn advance_head(
        &self,
        repository: &Path,
        branch: &str,
        commit: &ObjectId,
        before: Option<&ObjectId>,
        neutralizers: &[std::ffi::OsString],
    ) -> Result<(), MemoryRepoError> {
        // A merge or rebase another process started while the commit was
        // being built is caught here, before the user's index changes.
        if self.memory_operation_in_progress(repository)? {
            return Err(MemoryRepoError::OperationInProgress);
        }
        // The user's index for `.engram` follows the commit before `HEAD`
        // moves: another process holding the index lock stops everything
        // here, with nothing committed.
        // `reset` refreshes the index, which may run a clean filter: the
        // filters stay off here too.
        let synced = self
            .exec
            .run(
                self.local("memory index", repository)
                    .args(neutralizers)
                    .args([
                        "--literal-pathspecs",
                        "reset",
                        "--quiet",
                        commit.as_str(),
                        "--",
                        ENGRAM_DIR,
                    ]),
            )
            .map_err(|error| local_error(&error))?;
        if !synced.success() {
            if synced.stderr.contains("index.lock") {
                return Err(MemoryRepoError::Busy);
            }
            return Err(local_error(&synced.into_failure()));
        }
        // An all-zero old value is Git's "this ref must not exist yet", the
        // compare-and-swap of an unborn branch.
        let unborn = "0".repeat(commit.as_str().len());
        let advanced = self
            .exec
            .run(self.local("memory advance", repository).args([
                "update-ref",
                "-m",
                &format!("commit: {COMMIT_MESSAGE}"),
                branch,
                commit.as_str(),
                before.map_or(unborn.as_str(), ObjectId::as_str),
            ]));
        match advanced {
            Ok(finished) if finished.success() => self.still_on(repository, branch, neutralizers),
            failed => {
                // `HEAD` did not move to this commit (or nothing says it
                // did): the `.engram` index entries go back to `HEAD` as it
                // is, whatever the failure, so the user's index never stages
                // a commit that is on no branch.
                self.unstage_engram(repository, neutralizers);
                let head = self
                    .resolve_commit(repository, branch)
                    .map_err(|error| local_error(&error))?;
                if head.as_ref() == Some(commit) {
                    // It landed after all (a call ended after writing).
                    return self.still_on(repository, branch, neutralizers);
                }
                if head.as_ref() != before {
                    // Someone else moved `HEAD`: their commit stays, and
                    // this one is on no branch.
                    return Err(MemoryRepoError::Busy);
                }
                Err(match failed {
                    Ok(finished) if finished.stderr.contains(".lock") => MemoryRepoError::Busy,
                    Ok(finished) => local_error(&finished.into_failure()),
                    Err(error) => local_error(&error),
                })
            }
        }
    }

    /// After the commit landed on `branch`: `Ok` while `HEAD` still points
    /// at it. Otherwise another branch was checked out (or `HEAD` was
    /// detached, or cannot be read) meanwhile, and a push now would carry
    /// something else. That is `Busy`, with the `.engram` entries back to
    /// `HEAD`, and the commit stays on `branch`.
    fn still_on(
        &self,
        repository: &Path,
        branch: &str,
        neutralizers: &[std::ffi::OsString],
    ) -> Result<(), MemoryRepoError> {
        if self.checked_out_branch(repository).as_deref() == Some(branch) {
            return Ok(());
        }
        self.unstage_engram(repository, neutralizers);
        Err(MemoryRepoError::Busy)
    }

    /// The branch `HEAD` points at now, as a full ref name; `None` when it
    /// is detached or cannot be read.
    fn checked_out_branch(&self, repository: &Path) -> Option<String> {
        let finished = self
            .exec
            .run(
                self.local("memory head", repository)
                    .args(["symbolic-ref", "-q", "HEAD"]),
            )
            .ok()?;
        finished
            .success()
            .then(|| finished.stdout_text().trim().to_owned())
    }

    /// `.engram/manifest.json` as staged in the index, at most
    /// [`MANIFEST_LIMIT_BYTES`] bytes; `None` when it is not staged. An
    /// entry that is not a regular file is unreadable, never followed.
    fn staged_manifest(
        &self,
        repository: &Path,
        index: super::exec::Call<'_>,
    ) -> Result<Option<Vec<u8>>, MemoryRepoError> {
        let listing = self
            .exec
            .run_ok(index.args([
                "--literal-pathspecs",
                "ls-files",
                "--stage",
                "-z",
                "--",
                MANIFEST_PATH,
            ]))
            .map_err(|error| local_error(&error))?;
        if listing.is_empty() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&listing);
        let record = text.trim_end_matches('\0');
        let (meta, _path) = record.split_once('\t').ok_or(MemoryRepoError::Unreadable)?;
        let mut parts = meta.split_whitespace();
        let (Some(mode), Some(oid), Some("0"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(MemoryRepoError::Unreadable);
        };
        if mode != "100644" && mode != "100755" {
            return Err(MemoryRepoError::Unreadable);
        }
        let oid = ObjectId::parse(oid).ok_or(MemoryRepoError::Unreadable)?;
        self.read_blob(repository, &oid, MANIFEST_LIMIT_BYTES)
            .map(Some)
            .map_err(|error| local_error(&error))
    }

    /// `.engram/manifest.json` in `commit`, at most [`MANIFEST_LIMIT_BYTES`]
    /// bytes; `None` when the commit has none. A symlink or any other
    /// non-file entry is unreadable, never followed.
    fn manifest_in(
        &self,
        repository: &Path,
        commit: &ObjectId,
    ) -> Result<Option<Vec<u8>>, MemoryRepoError> {
        let listing = self
            .exec
            .run_ok(self.local("memory manifest", repository).args([
                "--literal-pathspecs",
                "ls-tree",
                "-z",
                "--long",
                commit.as_str(),
                "--",
                MANIFEST_PATH,
            ]))
            .map_err(|error| local_error(&error))?;
        if listing.is_empty() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&listing);
        let record = text.trim_end_matches('\0');
        let (meta, _path) = record.split_once('\t').ok_or(MemoryRepoError::Unreadable)?;
        let mut parts = meta.split_whitespace();
        let (Some(mode), Some("blob"), Some(oid), Some(size)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(MemoryRepoError::Unreadable);
        };
        // A symlink's blob is its target, never the manifest.
        if mode != "100644" && mode != "100755" {
            return Err(MemoryRepoError::Unreadable);
        }
        let size: u64 = size.parse().map_err(|_| MemoryRepoError::Unreadable)?;
        if size > MANIFEST_LIMIT_BYTES {
            return Err(MemoryRepoError::ManifestTooLarge);
        }
        let oid = ObjectId::parse(oid).ok_or(MemoryRepoError::Unreadable)?;
        self.read_blob(repository, &oid, MANIFEST_LIMIT_BYTES)
            .map(Some)
            .map_err(|error| local_error(&error))
    }

    /// The directory Git resolves a relative local remote against when it
    /// runs from `repository`. Inside a worktree Git first moves to its top
    /// level, so a subdirectory resolves from there; anywhere else (a bare
    /// repository, or inside a `.git` directory) Git stays where it was
    /// started, so `repository` itself is the base.
    ///
    /// # Errors
    ///
    /// A Git call that fails, or an answer that is not one absolute UTF-8
    /// path: R10 is never decided against a guessed base.
    fn remote_base(&self, repository: &Path) -> Result<std::path::PathBuf, MemoryRepoError> {
        let rev_parse = |flag: &str| {
            self.exec
                .run_ok(
                    self.local("memory remote base", repository)
                        .args(["rev-parse", flag]),
                )
                .map_err(|error| local_error(&error))
                .and_then(|stdout| {
                    String::from_utf8(stdout).map_err(|_| MemoryRepoError::Unreadable)
                })
        };
        match rev_parse("--is-inside-work-tree")?.trim_end() {
            "true" => {}
            // Absolute, as Git's own answer below is, so a relative spelling
            // names no other directory. Not canonicalized: on Windows that
            // gives a verbatim `\\?\` path, under which a joined `..` is
            // never resolved. The identity canonicalizes the joined path.
            "false" => {
                return std::path::absolute(repository).map_err(|_| MemoryRepoError::Unreadable);
            }
            _ => return Err(MemoryRepoError::Unreadable),
        }
        let printed = rev_parse("--show-toplevel")?;
        let base = std::path::PathBuf::from(printed.trim_end_matches(['\n', '\r']));
        if base.as_os_str().is_empty() || !base.is_absolute() {
            return Err(MemoryRepoError::Unreadable);
        }
        Ok(base)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    // A real authentication failure needs a network remote, so the
    // classifier is checked on the errors `GitCli` gives it.
    #[test]
    fn the_network_classes_map_to_their_own_errors() {
        let auth = GitError::AuthenticationFailed {
            operation: "memory push",
            stderr: String::from("fatal: could not read Username"),
        };
        let down = GitError::RemoteUnavailable {
            operation: "memory fetch",
            stderr: String::new(),
        };
        let slow = GitError::TimedOut {
            operation: "memory fetch",
            after: Duration::from_secs(1),
        };
        assert_eq!(network_error(&auth), MemoryRepoError::AuthenticationFailed);
        assert_eq!(network_error(&down), MemoryRepoError::Offline);
        assert_eq!(network_error(&slow), MemoryRepoError::Offline);
        assert_eq!(local_error(&slow), MemoryRepoError::Unavailable);
        assert_eq!(
            local_error(&GitError::GitNotFound),
            MemoryRepoError::Unavailable
        );
    }

    #[test]
    fn no_error_text_carries_a_path_or_a_url() {
        for error in [
            MemoryRepoError::EngramIgnored,
            MemoryRepoError::Busy,
            MemoryRepoError::NoUpstream,
            MemoryRepoError::AuthenticationFailed,
        ] {
            let text = error.to_string();
            assert!(!text.contains("://") && !text.contains('/'), "{text}");
        }
    }
}
