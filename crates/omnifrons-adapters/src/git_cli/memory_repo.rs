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
};

use super::error::GitError;
use super::remote::{Rejection, every_push_status, rejection, remote_failure};
use super::types::ObjectId;
use super::{GitCli, checked_ref, not_an_option};

const ENGRAM_DIR: &str = ".engram";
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

    /// Commit what is staged under `.engram` (after `add`), if anything.
    fn memory_commit_staged(
        &self,
        repo: &Path,
        neutralizers: &[std::ffi::OsString],
    ) -> Result<port::CommitOutcome, MemoryRepoError> {
        let diff = self
            .exec
            .run(self.local("memory diff", repo).args([
                "--literal-pathspecs",
                "diff",
                "--cached",
                "--quiet",
                "--",
                ENGRAM_DIR,
            ]))
            .map_err(|error| local_error(&error))?;
        match diff.code {
            Some(0) => return Ok(port::CommitOutcome::NothingToCommit),
            Some(1) => {}
            _ => return Err(local_error(&diff.into_failure())),
        }
        let committed = self
            .exec
            .run(self.local("memory commit", repo).args(neutralizers).args([
                "--literal-pathspecs",
                "-c",
                "user.useConfigOnly=true",
                "commit",
                "--quiet",
                "--no-verify",
                "--no-gpg-sign",
                "--only",
                "-m",
                COMMIT_MESSAGE,
                "--",
                ENGRAM_DIR,
            ]))
            .map_err(|error| local_error(&error))?;
        if !committed.success() {
            return Err(self.after_failed_step(repo, committed, true));
        }
        match self
            .resolve_commit(repo, "HEAD")
            .map_err(|error| local_error(&error))?
        {
            Some(commit) => Ok(port::CommitOutcome::Committed(commit.as_str().to_owned())),
            None => Err(MemoryRepoError::Unreadable),
        }
    }

    /// The error of a failed `add` or `commit`: [`MemoryRepoError::Busy`]
    /// when another Git process holds the index lock (Git names the lock
    /// file in its message, and `Exec` pins the C locale), otherwise the
    /// ordinary class. With `unstage`, the `.engram` index entries go back
    /// to `HEAD` first (a failed `add` stages nothing).
    fn after_failed_step(
        &self,
        repo: &Path,
        finished: super::exec::Finished,
        unstage: bool,
    ) -> MemoryRepoError {
        if unstage {
            self.unstage_engram(repo);
        }
        if finished.stderr.contains("index.lock") {
            return MemoryRepoError::Busy;
        }
        local_error(&finished.into_failure())
    }

    /// Whether `commit`, read back as `HEAD`, is Publish's own commit made
    /// on `before`: its only parent is `before`, its message is
    /// [`COMMIT_MESSAGE`], and it changes nothing outside `.engram`. A
    /// commit someone else made right after Publish's own, before `HEAD` was
    /// read back, fails this and is never taken back. So does Publish's own
    /// commit when someone else committed between `before` and it.
    fn is_own_commit(&self, repo: &Path, commit: &ObjectId, before: &ObjectId) -> bool {
        let on_before = self
            .commit_info(repo, commit)
            .is_ok_and(|info| info.parents.as_slice() == std::slice::from_ref(before));
        let ours = self
            .commit_message(repo, commit)
            .is_ok_and(|message| message.trim_end() == COMMIT_MESSAGE);
        let only_engram = self
            .exec
            .run_ok(self.local("memory own commit", repo).args([
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                "-z",
                before.as_str(),
                commit.as_str(),
            ]))
            .is_ok_and(|names| {
                names
                    .split(|&byte| byte == 0)
                    .filter(|name| !name.is_empty())
                    .all(|name| name.starts_with(b".engram/"))
            });
        on_before && ours && only_engram
    }

    /// Take back `commit`, proven to be Publish's own on `parent`
    /// ([`Self::is_own_commit`]): move `HEAD` to `parent` only if it still
    /// points at `commit` (a compare and swap, so a commit someone made on
    /// top meanwhile is never dropped), then put the `.engram` index entries
    /// back to that `HEAD`. The files are untouched. Best effort, like
    /// [`Self::unstage_engram`]: if `HEAD` moved, the commit stays and only
    /// the refusal reports it.
    fn take_back(&self, repo: &Path, commit: &ObjectId, parent: &ObjectId) {
        let moved = self.exec.run(self.local("memory take back", repo).args([
            "update-ref",
            "-m",
            "omnifrons: take back an unconfirmed memory commit",
            "HEAD",
            parent.as_str(),
            commit.as_str(),
        ]));
        if moved.is_ok_and(|finished| finished.success()) {
            self.unstage_engram(repo);
        }
    }

    /// Best effort: restore the index entries for `.engram` to `HEAD`,
    /// leaving every file as it is. A failure here (for example a lock held
    /// by another process) cannot be reported better than the error that
    /// led here.
    fn unstage_engram(&self, repo: &Path) {
        let _ = self.exec.run(self.local("memory unstage", repo).args([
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
    ) -> Result<port::CommitOutcome, MemoryRepoError> {
        self.memory_top_level(repository)?;
        if !self.memory_identity_configured(repository)? {
            return Err(MemoryRepoError::NoIdentity);
        }
        // A commit that cannot be pushed must never land.
        if self.memory_upstream(repository)?.is_none() {
            return Err(MemoryRepoError::NoUpstream);
        }
        if self.memory_engram_ignored(repository)? {
            return Err(MemoryRepoError::EngramIgnored);
        }
        // Neither `add` nor `commit --only` may run a repository filter.
        let neutralizers = self
            .filter_neutralizers(repository)
            .map_err(|error| local_error(&error))?;
        let staged = self
            .exec
            .run(
                self.local("memory add", repository)
                    .args(&neutralizers)
                    .args(["--literal-pathspecs", "add", "--all", "--", ENGRAM_DIR]),
            )
            .map_err(|error| local_error(&error))?;
        if !staged.success() {
            // Neither the folder nor anything tracked under it exists.
            if staged.stderr.contains("did not match any files") {
                return if confirm(None) {
                    Ok(port::CommitOutcome::NothingToCommit)
                } else {
                    Err(MemoryRepoError::ManifestUnconfirmed)
                };
            }
            return Err(self.after_failed_step(repository, staged, false));
        }
        // What `commit` will record is the index: check it there, after
        // the working tree was read, so a later write cannot slip in. Only
        // the caller's refusal is `ManifestUnconfirmed`; a staged manifest
        // that cannot be read keeps its own error, which a retry does not
        // clear.
        let refusal = match self.staged_manifest(repository) {
            Ok(manifest) if confirm(manifest.as_deref()) => None,
            Ok(_) => Some(MemoryRepoError::ManifestUnconfirmed),
            Err(error) => Some(error),
        };
        if let Some(error) = refusal {
            self.unstage_engram(repository);
            return Err(error);
        }
        // `HEAD` right before Publish's own commit: a commit is only ever
        // taken back once it is proven to be that commit, made on it.
        let before = match self.resolve_commit(repository, "HEAD") {
            Ok(before) => before,
            Err(error) => {
                self.unstage_engram(repository);
                return Err(local_error(&error));
            }
        };
        let outcome = match self.memory_commit_staged(repository, &neutralizers) {
            Ok(outcome) => outcome,
            Err(error) => {
                // No half-done commit: `.engram` goes back to `HEAD` in the
                // index.
                self.unstage_engram(repository);
                return Err(error);
            }
        };
        // `commit --only` reads `.engram` from the working tree again, so a
        // write right after the check above can still be recorded: check
        // what `HEAD` holds now, and take a commit of something else back.
        let head = match &outcome {
            port::CommitOutcome::Committed(id) => {
                ObjectId::parse(id).ok_or(MemoryRepoError::Unreadable)?
            }
            // Nothing new was committed: what a push would carry is `HEAD`
            // as it stands now. The index matches it for `.engram`.
            port::CommitOutcome::NothingToCommit => match self
                .resolve_commit(repository, "HEAD")
                .map_err(|error| local_error(&error))?
            {
                Some(head) => head,
                None if confirm(None) => return Ok(outcome),
                None => return Err(MemoryRepoError::ManifestUnconfirmed),
            },
        };
        let refusal = match self.manifest_in(repository, &head) {
            Ok(manifest) if confirm(manifest.as_deref()) => return Ok(outcome),
            Ok(_) => MemoryRepoError::ManifestUnconfirmed,
            Err(error) => error,
        };
        if matches!(outcome, port::CommitOutcome::Committed(_))
            && let Some(parent) = before.as_ref()
            && self.is_own_commit(repository, &head, parent)
        {
            self.take_back(repository, &head, parent);
        }
        Err(refusal)
    }

    fn push_current(&self, repository: &Path) -> Result<port::PushOutcome, MemoryRepoError> {
        let Some(upstream) = self.memory_upstream(repository)? else {
            return Ok(port::PushOutcome::NoUpstream);
        };
        let push_urls = self
            .remote_urls(repository, &upstream.remote)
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
                upstream.remote.as_str(),
                &format!("{}:{}", upstream.branch_ref, upstream.remote_ref),
            ]))
            .map_err(|error| network_error(&error))?;
        let statuses = every_push_status("memory push", finished, &upstream.remote_ref, push_urls)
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
    /// `.engram/manifest.json` as staged in the index, at most
    /// [`MANIFEST_LIMIT_BYTES`] bytes; `None` when it is not staged. An
    /// entry that is not a regular file is unreadable, never followed.
    fn staged_manifest(&self, repository: &Path) -> Result<Option<Vec<u8>>, MemoryRepoError> {
        let listing = self
            .exec
            .run_ok(self.local("memory staged manifest", repository).args([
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
