//! Remote operations (S5, S7, S8): push the exact refspec without force,
//! fetch the exact ref, list and delete (with a lease) remote handoff
//! refs, add a detached worktree, and check a submodule pointer's
//! reachability (S4).

use std::cmp::Reverse;
use std::fmt::Write as _;
use std::path::Path;

use super::error::GitError;
use super::exec::{Finished, REMOTE_LISTING_STDOUT_LIMIT};
use super::types::{GitPath, ObjectId};
use super::{GitCli, checked_ref, not_an_option};

/// stderr fragments (lowercased, C locale) that mean the credentials were
/// refused or could not be obtained without a prompt.
const AUTH_FAILURES: [&str; 10] = [
    "authentication failed",
    "permission denied (publickey",
    "permission denied, please try again",
    "could not read username",
    "could not read password",
    "terminal prompts disabled",
    "invalid username or password",
    "access denied",
    "requested url returned error: 401",
    "requested url returned error: 403",
];

/// stderr fragments that mean the remote could not be reached or does not
/// exist.
const UNAVAILABLE: [&str; 9] = [
    "repository not found",
    "does not appear to be a git repository",
    "could not resolve host",
    "connection refused",
    "connection timed out",
    "unable to access",
    "could not read from remote repository",
    "no route to host",
    "network is unreachable",
];

/// A failed remote call as a typed error.
pub(super) fn remote_failure(finished: Finished) -> GitError {
    let lower = finished.stderr.to_ascii_lowercase();
    if AUTH_FAILURES.iter().any(|needle| lower.contains(needle)) {
        GitError::AuthenticationFailed {
            operation: finished.operation,
            stderr: finished.stderr,
        }
    } else if UNAVAILABLE.iter().any(|needle| lower.contains(needle)) {
        GitError::RemoteUnavailable {
            operation: finished.operation,
            stderr: finished.stderr,
        }
    } else {
        finished.into_failure()
    }
}

/// The rejection a porcelain summary (`[rejected] (non-fast-forward)`)
/// or a fetch's stderr line names.
pub(super) fn rejection(summary: &str) -> Rejection {
    let scrubbed = omnifrons_domain::redaction::scrub_secrets(summary.trim());
    if summary.contains("[remote rejected]") {
        let reason = scrubbed
            .split_once('(')
            .map_or(scrubbed.as_str(), |(_, reason)| {
                reason.trim_end_matches(')')
            });
        Rejection::RemoteRejected(reason.to_owned())
    } else if summary.contains("stale info") {
        Rejection::StaleLease
    } else if ["non-fast-forward", "fetch first", "already exists"]
        .iter()
        .any(|needle| summary.contains(needle))
    {
        Rejection::NonFastForward
    } else {
        Rejection::Other(scrubbed)
    }
}

/// The `(flag, summary)` of every `push --porcelain` line updating `dst`,
/// in Git's order. Git pushes to each push URL in turn and reports each in
/// its own block (`To <url>`, a line per ref, `Done`), so a push of one
/// refspec has one such line per push URL that reported.
fn porcelain_lines(stdout: &[u8], dst: &str) -> Vec<(char, String)> {
    let text = String::from_utf8_lossy(stdout);
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let flag = parts.next()?.chars().next()?;
            let (_, to) = parts.next()?.rsplit_once(':')?;
            let summary = parts.next().unwrap_or_default();
            (to == dst).then(|| (flag, summary.to_owned()))
        })
        .collect()
}

/// The `(flag, summary)` of `dst` from each of the `push_urls` push URLs a
/// `push --porcelain` went to, in Git's order. None at all is the push's
/// failure, as is fewer than `push_urls` from a failed push: Git stops at
/// a URL it cannot reach, which gives no status (nor do the URLs after
/// it), and a URL whose state is unknown must not read as updated.
pub(super) fn every_push_status(
    operation: &'static str,
    finished: Finished,
    dst: &str,
    push_urls: usize,
) -> Result<Vec<(char, String)>, GitError> {
    let statuses = porcelain_lines(&finished.stdout, dst);
    if !statuses.is_empty() && statuses.len() == push_urls {
        return Ok(statuses);
    }
    if statuses.is_empty() || (statuses.len() < push_urls && !finished.success()) {
        return Err(remote_failure(finished));
    }
    Err(GitError::malformed(
        operation,
        format!("a status from {} of {push_urls} push URLs", statuses.len()),
    ))
}

/// How far a rejection leaves a push URL from the update: the ref is
/// elsewhere (`0`: a stale lease, a non-fast-forward), or the remote
/// refused (`1`). A refusal ranks higher because callers settle a step on
/// the ref being elsewhere (they leave it alone, or record `uncertain`)
/// but retry a refusal with nothing recorded, and a URL that refused still
/// holds what it held: a settled step would leave it there for good.
fn rejection_rank(rejection: &Rejection) -> u8 {
    match rejection {
        Rejection::NonFastForward | Rejection::StaleLease => 0,
        Rejection::RemoteRejected(_) | Rejection::Other(_) => 1,
    }
}

/// A push outcome's rank among a push's URLs; the highest stands for the
/// push. A fast-forward ranks above a creation because a create-only push
/// never expects one (the caller reads it as the ref elsewhere).
fn push_rank(outcome: &PushOutcome) -> u8 {
    match outcome {
        PushOutcome::UpToDate => 0,
        PushOutcome::Created => 1,
        PushOutcome::FastForwarded => 2,
        PushOutcome::Rejected(rejection) => 3 + rejection_rank(rejection),
    }
}

/// A delete outcome's rank among a push's URLs; the highest stands for the
/// delete.
fn delete_rank(outcome: &DeleteOutcome) -> u8 {
    match outcome {
        DeleteOutcome::Deleted => 0,
        DeleteOutcome::Rejected(rejection) => 1 + rejection_rank(rejection),
    }
}

/// Why a remote refused a ref update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// The remote ref exists at a commit the update does not descend from
    /// (`non-fast-forward`, `fetch first`). For a fetch: the local
    /// destination exists at a commit the fetched one does not descend
    /// from.
    NonFastForward,
    /// A lease did not hold: the remote ref is absent or not at the
    /// expected commit (`stale info`).
    StaleLease,
    /// The remote refused it (a hook, a protected namespace); the reason
    /// as the remote gave it, scrubbed.
    RemoteRejected(String),
    /// Any other rejection, Git's summary scrubbed.
    Other(String),
}

/// The outcome of pushing one commit to one remote ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// The remote ref did not exist and now points at the commit.
    Created,
    /// The remote ref advanced to the commit.
    FastForwarded,
    /// The remote ref already pointed at the commit.
    UpToDate,
    Rejected(Rejection),
}

/// The outcome of fetching one remote ref into one local ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The local ref now points at this commit.
    Fetched(ObjectId),
    /// The remote has no such ref.
    NotFound,
    Rejected(Rejection),
}

/// The outcome of deleting a remote ref under a lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    Rejected(Rejection),
}

/// One ref a remote advertised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRef {
    pub name: String,
    pub oid: ObjectId,
}

/// Whether a submodule pointer is verified reachable from the submodule's
/// own remote (`origin`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmoduleReachability {
    /// The remote advertises a ref at the pointer itself.
    AdvertisedTip,
    /// The pointer is an ancestor of a ref the remote advertises (checked
    /// in the submodule's local object store).
    AncestorOfAdvertisedTip,
    /// Not proven: the submodule is not checked out, the pointer is not in
    /// its object store, or no advertised ref reaches it.
    Unproven,
}

impl GitCli {
    /// Push `commit` to `dst_ref` on `remote`, create-only: the exact
    /// refspec `<commit>:<dst_ref>`, never `+`, never `--force`, under
    /// `--force-with-lease=<dst_ref>:` (an empty expected value: the ref
    /// must not exist), so a ref that already exists, even at an ancestor
    /// a plain push would fast-forward, is refused as
    /// [`Rejection::StaleLease`] and left where it is. A ref already at
    /// `commit` is [`PushOutcome::UpToDate`] (a retried push). No tags
    /// (`--no-follow-tags`), no submodules, no signing, no `pre-push` hook.
    ///
    /// `git push <remote>` goes to every push URL of `remote` (its
    /// `pushurl`s, or else its `url`s), so the outcome is a success only
    /// when every URL took the update: otherwise the worst URL's outcome
    /// stands, a refusal above the ref elsewhere (see `rejection_rank`),
    /// the first URL's on a tie.
    ///
    /// # Errors
    /// A refused argument, [`GitError::TimedOut`],
    /// [`GitError::AuthenticationFailed`], [`GitError::RemoteUnavailable`],
    /// or another failure, also when a push URL gave no status (Git stops
    /// at a URL it cannot reach).
    pub fn push_commit(
        &self,
        repo: &Path,
        remote: &str,
        commit: &ObjectId,
        dst_ref: &str,
    ) -> Result<PushOutcome, GitError> {
        not_an_option("push", "remote", remote)?;
        checked_ref("push", dst_ref)?;
        let push_urls = self.remote_urls(repo, remote)?.push.len();
        let finished = self.exec.run(self.network("push", repo).args([
            "push",
            "--porcelain",
            "--no-verify",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--no-signed",
            &format!("--force-with-lease={dst_ref}:"),
            remote,
            &format!("{commit}:{dst_ref}"),
        ]))?;
        let outcomes = every_push_status("push", finished, dst_ref, push_urls)?
            .into_iter()
            .map(|(flag, summary)| match flag {
                '*' => Ok(PushOutcome::Created),
                ' ' => Ok(PushOutcome::FastForwarded),
                '=' => Ok(PushOutcome::UpToDate),
                '!' => Ok(PushOutcome::Rejected(rejection(&summary))),
                flag => Err(GitError::malformed("push", format!("{flag:?} {summary}"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        outcomes
            .into_iter()
            .min_by_key(|outcome| Reverse(push_rank(outcome)))
            .ok_or_else(|| GitError::malformed("push", "no status"))
    }

    /// Fetch exactly `src_ref` from `remote` into the local `dst_ref`,
    /// without `+`: no tags, no submodules, no `FETCH_HEAD`, no configured
    /// refspecs (`--refmap=`), no pruning. Every object received is
    /// checked as it arrives (`fetch.fsckObjects` and
    /// `transfer.fsckObjects` set for the call, so the repository's
    /// configuration cannot turn the check off; TM-001 GIT-9): an object
    /// Git's checks refuse fails the fetch, and the local ref is not
    /// created.
    ///
    /// # Errors
    /// As for [`GitCli::push_commit`].
    pub fn fetch_ref(
        &self,
        repo: &Path,
        remote: &str,
        src_ref: &str,
        dst_ref: &str,
    ) -> Result<FetchOutcome, GitError> {
        not_an_option("fetch", "remote", remote)?;
        checked_ref("fetch", src_ref)?;
        checked_ref("fetch", dst_ref)?;
        let finished = self.exec.run(self.network("fetch", repo).args([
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
            remote,
            &format!("{src_ref}:{dst_ref}"),
        ]))?;
        if finished.success() {
            return match self.resolve_commit(repo, dst_ref)? {
                Some(oid) => Ok(FetchOutcome::Fetched(oid)),
                None => Err(GitError::malformed(
                    "fetch",
                    "the fetched ref does not resolve",
                )),
            };
        }
        if finished.stderr.contains("couldn't find remote ref") {
            return Ok(FetchOutcome::NotFound);
        }
        if let Some(line) = finished
            .stderr
            .lines()
            .find(|line| line.contains("[rejected]"))
        {
            return Ok(FetchOutcome::Rejected(rejection(line)));
        }
        Err(remote_failure(finished))
    }

    /// The refs `remote` advertises that match `patterns`
    /// (`refs/omnifrons/handoffs/*`, say; all refs when empty), peeled
    /// tags left out (`ls-remote --refs`).
    ///
    /// # Errors
    /// As for [`GitCli::push_commit`].
    pub fn list_remote_refs(
        &self,
        repo: &Path,
        remote: &str,
        patterns: &[&str],
    ) -> Result<Vec<RemoteRef>, GitError> {
        not_an_option("ls-remote", "remote", remote)?;
        for pattern in patterns {
            not_an_option("ls-remote", "pattern", pattern)?;
        }
        let finished = self.exec.run(
            self.network("ls-remote", repo)
                .args(["ls-remote", "--refs", remote])
                .args(patterns.iter().copied())
                .stdout_limit(REMOTE_LISTING_STDOUT_LIMIT),
        )?;
        if !finished.success() {
            return Err(remote_failure(finished));
        }
        String::from_utf8_lossy(&finished.stdout)
            .lines()
            .map(|line| {
                let parsed = line.split_once('\t').and_then(|(oid, name)| {
                    Some(RemoteRef {
                        name: name.to_owned(),
                        oid: ObjectId::parse(oid)?,
                    })
                });
                parsed.ok_or_else(|| GitError::malformed("ls-remote", line.to_owned()))
            })
            .collect()
    }

    /// Delete `refname` on `remote` only while it points at `expected`
    /// (`push --force-with-lease=<ref>:<expected> <remote> :<ref>`; the
    /// lease is the only force, and it guards a deletion, never an update).
    /// No signing and no `pre-push` hook, as for [`GitCli::push_commit`].
    /// [`DeleteOutcome::Deleted`] only when every push URL deleted the
    /// ref; otherwise the worst URL's rejection stands, as for
    /// [`GitCli::push_commit`]. A URL that no longer has the ref (a
    /// retried delete) reports a stale lease.
    ///
    /// # Errors
    /// As for [`GitCli::push_commit`].
    pub fn delete_remote_ref(
        &self,
        repo: &Path,
        remote: &str,
        refname: &str,
        expected: &ObjectId,
    ) -> Result<DeleteOutcome, GitError> {
        not_an_option("push delete", "remote", remote)?;
        checked_ref("push delete", refname)?;
        let push_urls = self.remote_urls(repo, remote)?.push.len();
        let finished = self.exec.run(self.network("push delete", repo).args([
            "push",
            "--porcelain",
            "--no-verify",
            "--no-signed",
            &format!("--force-with-lease={refname}:{expected}"),
            remote,
            &format!(":{refname}"),
        ]))?;
        let outcomes = every_push_status("push delete", finished, refname, push_urls)?
            .into_iter()
            .map(|(flag, summary)| match flag {
                '-' => Ok(DeleteOutcome::Deleted),
                '!' => Ok(DeleteOutcome::Rejected(rejection(&summary))),
                flag => Err(GitError::malformed(
                    "push delete",
                    format!("{flag:?} {summary}"),
                )),
            })
            .collect::<Result<Vec<_>, _>>()?;
        outcomes
            .into_iter()
            .min_by_key(|outcome| Reverse(delete_rank(outcome)))
            .ok_or_else(|| GitError::malformed("push delete", "no status"))
    }

    /// Add a worktree at the absolute `path`, detached at `commit`, hooks
    /// disabled and filter drivers neutralized. The source checkout's
    /// `HEAD`, branch, and index are untouched.
    ///
    /// # Errors
    /// A relative path, or a failed Git call.
    pub fn add_detached_worktree(
        &self,
        repo: &Path,
        path: &Path,
        commit: &ObjectId,
    ) -> Result<(), GitError> {
        if !path.is_absolute() {
            return Err(GitError::invalid(
                "worktree add",
                "a relative worktree path",
            ));
        }
        let neutralizers = self.filter_neutralizers(repo)?;
        self.exec.run_ok(
            self.local("worktree add", repo)
                .args(neutralizers)
                .args(["worktree", "add", "--detach", "--"])
                .arg(path)
                .arg(commit.as_str()),
        )?;
        Ok(())
    }

    /// Whether the submodule at `submodule` (repository-relative) can reach
    /// `pointer` from its own `origin`: a ref `origin` advertises is the
    /// pointer, or (in the submodule's local object store) descends from
    /// it. A submodule that is not checked out, has no `origin`, or lacks
    /// the commit proves nothing; the superproject's remote is never asked
    /// in its place.
    ///
    /// # Errors
    /// A refused path, or as for [`GitCli::push_commit`].
    pub fn submodule_reachability(
        &self,
        repo: &Path,
        submodule: &GitPath,
        pointer: &ObjectId,
    ) -> Result<SubmoduleReachability, GitError> {
        let operation = "submodule reachability";
        let dir = submodule
            .is_safe_relative()
            .then(|| submodule.under(repo))
            .flatten()
            .ok_or_else(|| GitError::invalid(operation, format!("submodule path {submodule}")))?;
        if !dir.join(".git").exists() || !self.is_own_top_level(&dir)? {
            return Ok(SubmoduleReachability::Unproven);
        }
        let origin = self.exec.run(
            self.local(operation, &dir)
                .args(["remote", "get-url", "origin"]),
        )?;
        if !origin.success() {
            return Ok(SubmoduleReachability::Unproven);
        }
        let tips = self.list_remote_refs(&dir, "origin", &[])?;
        if tips.iter().any(|tip| &tip.oid == pointer) {
            return Ok(SubmoduleReachability::AdvertisedTip);
        }
        let present = self.exec.run(self.local(operation, &dir).args([
            "cat-file",
            "-e",
            &format!("{pointer}^{{commit}}"),
        ]))?;
        if !present.success() {
            return Ok(SubmoduleReachability::Unproven);
        }
        // Empty output: every commit reachable from the pointer is
        // reachable from an advertised tip present locally.
        let mut stdin = format!("{pointer}\n");
        for tip in &tips {
            let _ = writeln!(stdin, "^{}", tip.oid);
        }
        let unreached = self.exec.run_ok(
            self.local(operation, &dir)
                .args(["rev-list", "--ignore-missing", "--max-count=1", "--stdin"])
                .stdin(stdin.into_bytes()),
        )?;
        Ok(if unreached.iter().all(u8::is_ascii_whitespace) {
            SubmoduleReachability::AncestorOfAdvertisedTip
        } else {
            SubmoduleReachability::Unproven
        })
    }

    /// Whether `dir` is the top level of its own worktree (and not a plain
    /// directory inside an enclosing one).
    fn is_own_top_level(&self, dir: &Path) -> Result<bool, GitError> {
        let finished = self.exec.run(
            self.local("rev-parse", dir)
                .args(["rev-parse", "--show-toplevel"]),
        )?;
        if !finished.success() {
            return Ok(false);
        }
        let top = std::path::PathBuf::from(finished.stdout_text());
        Ok(match (top.canonicalize(), dir.canonicalize()) {
            (Ok(top), Ok(dir)) => top == dir,
            _ => false,
        })
    }
}
