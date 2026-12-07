//! [`GitCli`] as the handoff coordinators' Git port
//! (`omnifrons_app::handoff::git_port::HandoffGit`): the adapter's raw
//! facts mapped to domain types, and the two reads the port needs that
//! the adapter did not have (a commit's message, the roots reachable from
//! a commit).
//!
//! The top level is canonicalized, as the shell's `WorkspaceRoot` is, and
//! the Git directory classified against it, resolved: the checkout's own,
//! a linked worktree registered back to it, or any other redirection. A
//! path that is not a domain `RepoPath` (not UTF-8, a backslash...) is
//! counted in a status and refused in a tree listing; an object id the
//! domain refuses (the null id) is a malformed answer. Every error keeps
//! the adapter's scrubbed text.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use omnifrons_app::handoff::git_port::{
    BuiltCandidate, CandidateBuild, CommitFacts, ConfigFindingView, FetchResult, GitDirectory,
    GitFailure, GitPortError, HandoffGit, PortUrl, PushResult, RefCreated, RefDeleted, RefMoved,
    RemoteConfigFacts, RemoteDeleted, RemoteRejection, RemoteUrls as PortUrls,
    RepositoryFacts as PortFacts, StatusFacts, SubmoduleFacts, TreeFile, WorktreeEntry,
    WrittenPath,
};
use omnifrons_domain::handoff::candidate::{self, FilterFinding};
use omnifrons_domain::handoff::ids::GitObjectId;
use omnifrons_domain::handoff::manifest::{self, RepoPath};

use super::{
    AttrValue, CandidateAction, CandidateRequest, CandidateSelection, ChangeKind, ConfigClass,
    DeleteOutcome, DivergentState, FetchOutcome, FileMode, GitCli, GitError, GitPath, ObjectId,
    PushOutcome, RefCreation, RefDeletion, RefMovement, Rejection,
};

impl GitCli {
    /// The message of `commit`, exactly as stored (`cat-file commit`, the
    /// text after the header's blank line).
    ///
    /// # Errors
    /// A failed Git call (no such commit included).
    pub fn commit_message(&self, repo: &Path, commit: &ObjectId) -> Result<String, GitError> {
        let raw = self.exec.run_ok(
            self.local("commit message", repo)
                .args(["cat-file", "commit", commit.as_str()])
                .stdout_limit(super::exec::COMMIT_STDOUT_LIMIT),
        )?;
        let text = String::from_utf8_lossy(&raw);
        let (_, message) = text
            .split_once("\n\n")
            .ok_or_else(|| GitError::malformed("commit message", "no header end"))?;
        Ok(message.to_owned())
    }

    /// Every parentless commit reachable from `commit`, sorted.
    ///
    /// # Errors
    /// A failed Git call.
    pub fn root_commits_of(
        &self,
        repo: &Path,
        commit: &ObjectId,
    ) -> Result<Vec<ObjectId>, GitError> {
        let stdout = self.exec.run_ok(self.local("rev-list", repo).args([
            "rev-list",
            "--max-parents=0",
            commit.as_str(),
        ]))?;
        let mut roots = String::from_utf8_lossy(&stdout)
            .lines()
            .map(|line| {
                ObjectId::parse(line.trim())
                    .ok_or_else(|| GitError::malformed("rev-list", line.to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        roots.sort();
        Ok(roots)
    }
}

/// A [`GitError`] as the port's error, its scrubbed text kept.
fn port(error: &GitError) -> GitPortError {
    let kind = match error {
        GitError::AuthenticationFailed { .. } => GitFailure::Authentication,
        GitError::RemoteUnavailable { .. } => GitFailure::RemoteUnavailable,
        GitError::TimedOut { .. } => GitFailure::TimedOut,
        GitError::UnsupportedPath { .. } => GitFailure::PathRefused,
        GitError::UnsupportedFilterDriver { .. } => GitFailure::UnsupportedFilterDriver,
        _ => GitFailure::Failed,
    };
    GitPortError::new(kind, error.to_string())
}

fn malformed(detail: impl Into<String>) -> GitPortError {
    GitPortError::new(GitFailure::Failed, detail)
}

fn domain_oid(oid: &ObjectId) -> Result<GitObjectId, GitPortError> {
    GitObjectId::parse(oid.as_str()).map_err(|_| malformed(format!("object id {oid}")))
}

fn adapter_oid(oid: &GitObjectId) -> ObjectId {
    // A domain id is 40 or 64 lowercase hex digits: always an adapter one.
    ObjectId::parse(oid.as_str()).unwrap_or_else(|| unreachable!("a valid object id"))
}

fn repo_path(path: &GitPath) -> Option<RepoPath> {
    path.to_str().and_then(|text| RepoPath::new(text).ok())
}

fn git_path(path: &RepoPath) -> GitPath {
    GitPath::from(path.as_str())
}

fn mode(mode: FileMode) -> Option<manifest::FileMode> {
    match mode {
        FileMode::REGULAR => Some(manifest::FileMode::Regular),
        FileMode::EXECUTABLE => Some(manifest::FileMode::Executable),
        FileMode::SYMLINK => Some(manifest::FileMode::Symlink),
        FileMode::GITLINK => Some(manifest::FileMode::Gitlink),
        _ => None,
    }
}

fn divergent(state: DivergentState) -> candidate::DivergentState {
    match state {
        DivergentState::Merge => candidate::DivergentState::Merge,
        DivergentState::Rebase => candidate::DivergentState::Rebase,
        DivergentState::CherryPick => candidate::DivergentState::CherryPick,
        DivergentState::Revert => candidate::DivergentState::Revert,
        DivergentState::Bisect => candidate::DivergentState::Bisect,
        DivergentState::ConflictedIndex => candidate::DivergentState::ConflictedIndex,
    }
}

fn rejection(rejection: Rejection) -> RemoteRejection {
    match rejection {
        Rejection::NonFastForward => RemoteRejection::NonFastForward,
        Rejection::StaleLease => RemoteRejection::StaleLease,
        Rejection::RemoteRejected(reason) | Rejection::Other(reason) => {
            RemoteRejection::Refused(reason)
        }
    }
}

fn port_url(url: &super::RemoteUrl) -> PortUrl {
    PortUrl {
        raw: url.as_str().to_owned(),
        display: url.redacted(),
    }
}

/// How many leading bytes a worktree file is read for a NUL.
const BINARY_PROBE: usize = 8000;

/// The most bytes a linked worktree's `gitdir` registration is read for:
/// it holds one path.
const REGISTRATION_LIMIT: u64 = 64 * 1024;

/// Where `top_level`'s Git directory lies, every directory resolved, links
/// included; one that does not resolve counts as redirected (fail closed).
fn git_directory(top_level: &Path, git_dir: &Path, common_dir: &Path) -> GitDirectory {
    let (Ok(git_dir), Ok(common_dir)) = (
        std::fs::canonicalize(git_dir),
        std::fs::canonicalize(common_dir),
    ) else {
        return GitDirectory::Redirected;
    };
    if git_dir.starts_with(top_level) && common_dir.starts_with(top_level) {
        GitDirectory::Own
    } else if registered_back(top_level, &git_dir, &common_dir) {
        GitDirectory::Linked
    } else {
        GitDirectory::Redirected
    }
}

/// Whether `git_dir` is a linked worktree's registration,
/// `<common_dir>/worktrees/<name>`, whose `gitdir` file names
/// `<top_level>/.git`, a regular file, back: as `git worktree add` writes
/// it, an absolute path or (`worktree.useRelativePaths`) one relative to
/// the registration. Both sides are compared resolved; anything else,
/// such as a `gitdir` that is not a regular file, is not.
fn registered_back(top_level: &Path, git_dir: &Path, common_dir: &Path) -> bool {
    let dot_git = top_level.join(".git");
    let regular = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file());
    let registration = git_dir.join("gitdir");
    if git_dir.parent() != Some(common_dir.join("worktrees").as_path())
        || !regular(&dot_git)
        || !regular(&registration)
    {
        return false;
    }
    let mut named = String::new();
    let read = std::fs::File::open(&registration)
        .and_then(|file| file.take(REGISTRATION_LIMIT).read_to_string(&mut named));
    if read.is_err() {
        return false;
    }
    let named = git_dir.join(named.trim_end_matches(['\r', '\n']));
    match (
        std::fs::canonicalize(named),
        std::fs::canonicalize(&dot_git),
    ) {
        (Ok(named), Ok(own)) => named == own,
        _ => false,
    }
}

impl HandoffGit for GitCli {
    fn repository(&self, repo: &Path) -> Result<PortFacts, GitPortError> {
        let facts = self.repository_facts(repo).map_err(|error| port(&error))?;
        // Canonical, as the shell's `WorkspaceRoot` is, so the two compare
        // (Git prints `C:/...` on Windows, symlinks resolved elsewhere).
        let top_level = std::fs::canonicalize(&facts.top_level).unwrap_or(facts.top_level);
        let git_dir = git_directory(&top_level, &facts.git_dir, &facts.common_dir);
        Ok(PortFacts {
            git_dir,
            top_level,
            shallow: facts.shallow,
            head: facts.head.as_ref().map(domain_oid).transpose()?,
            upstream_remote: facts.upstream_remote,
            root_commits: facts
                .root_commits
                .iter()
                .map(domain_oid)
                .collect::<Result<_, _>>()?,
            divergent: facts.divergent.into_iter().map(divergent).collect(),
        })
    }

    fn status(&self, repo: &Path) -> Result<StatusFacts, GitPortError> {
        let status = GitCli::status(self, repo).map_err(|error| port(&error))?;
        let mut out = StatusFacts::default();
        let paths = |list: &[GitPath], unrepresentable: &mut usize| -> Vec<RepoPath> {
            let mut kept = Vec::new();
            for path in list {
                let trimmed = path
                    .as_bytes()
                    .strip_suffix(b"/")
                    .unwrap_or(path.as_bytes());
                match repo_path(&GitPath::from_bytes(trimmed)) {
                    Some(path) => kept.push(path),
                    None => *unrepresentable += 1,
                }
            }
            kept
        };
        let mut unrepresentable = 0;
        out.untracked = paths(&status.untracked, &mut unrepresentable);
        out.nested_repositories = paths(&status.nested_repositories, &mut unrepresentable);
        out.ignored = paths(&status.ignored, &mut unrepresentable);
        for change in &status.tracked {
            let kind = match change.kind {
                ChangeKind::Added => manifest::ChangeKind::Added,
                ChangeKind::Modified => manifest::ChangeKind::Modified,
                ChangeKind::Deleted => manifest::ChangeKind::Deleted,
                ChangeKind::TypeChanged => manifest::ChangeKind::TypeChange,
                ChangeKind::Unchanged => continue,
            };
            match repo_path(&change.path) {
                Some(path) => out.tracked.push((path, kind)),
                None => unrepresentable += 1,
            }
        }
        for submodule in &status.submodules {
            match repo_path(&submodule.path) {
                Some(path) => out.submodules.push(SubmoduleFacts {
                    path,
                    dirty: submodule.tracked_changes || submodule.untracked_changes,
                }),
                None => unrepresentable += 1,
            }
        }
        out.unrepresentable = unrepresentable;
        Ok(out)
    }

    fn worktree_entry(&self, repo: &Path, path: &RepoPath) -> Result<WorktreeEntry, GitPortError> {
        let full = repo.join(path.as_str());
        let io = |error: &std::io::Error| {
            let text = omnifrons_domain::redaction::scrub_secrets(&error.to_string());
            malformed(format!("worktree entry: {text}"))
        };
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(WorktreeEntry::Missing);
            }
            Err(error) => return Err(io(&error)),
        };
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&full).map_err(|error| io(&error))?;
            let target = target.to_str().map(|text| text.replace('\\', "/"));
            return Ok(WorktreeEntry::Symlink { target });
        }
        if meta.is_dir() {
            return Ok(WorktreeEntry::Directory);
        }
        if !meta.is_file() {
            return Ok(WorktreeEntry::Special);
        }
        let mut head = Vec::with_capacity(BINARY_PROBE);
        std::fs::File::open(&full)
            .and_then(|file| file.take(BINARY_PROBE as u64).read_to_end(&mut head))
            .map_err(|error| io(&error))?;
        Ok(WorktreeEntry::File {
            size: meta.len(),
            binary: head.contains(&0),
        })
    }

    fn filters(
        &self,
        repo: &Path,
        paths: &[RepoPath],
    ) -> Result<Vec<Option<FilterFinding>>, GitPortError> {
        let git_paths: Vec<GitPath> = paths.iter().map(git_path).collect();
        let attributes = self
            .check_attributes(repo, &["filter"], &git_paths)
            .map_err(|error| port(&error))?;
        Ok(attributes
            .into_iter()
            .map(|path| match path.values.first().map(|(_, value)| value) {
                Some(AttrValue::Value(driver)) if driver == "lfs" => {
                    Some(FilterFinding::LfsPointer)
                }
                Some(AttrValue::Value(_) | AttrValue::Set) => Some(FilterFinding::Filter),
                Some(AttrValue::Unset | AttrValue::Unspecified) | None => None,
            })
            .collect())
    }

    fn build_candidate(
        &self,
        repo: &Path,
        build: &CandidateBuild<'_>,
    ) -> Result<BuiltCandidate, GitPortError> {
        let include = build.include.iter().map(|path| CandidateSelection {
            path: git_path(path),
            action: CandidateAction::Include,
        });
        let delete = build.delete.iter().map(|path| CandidateSelection {
            path: git_path(path),
            action: CandidateAction::Delete,
        });
        let selections: Vec<CandidateSelection> = include.chain(delete).collect();
        let base = adapter_oid(build.base);
        let tree = self
            .build_candidate_tree(
                repo,
                &CandidateRequest {
                    base: &base,
                    selections: &selections,
                    max_file_bytes: build.max_file_bytes,
                },
            )
            .map_err(|error| port(&error))?;
        let written = tree
            .written
            .iter()
            .map(|entry| {
                Ok(WrittenPath {
                    path: repo_path(&entry.path).ok_or_else(|| malformed("written path"))?,
                    mode: mode(entry.mode)
                        .ok_or_else(|| malformed(format!("written mode {}", entry.mode)))?,
                    object: domain_oid(&entry.oid)?,
                    lfs_pointer: entry.lfs_pointer,
                })
            })
            .collect::<Result<_, GitPortError>>()?;
        Ok(BuiltCandidate {
            tree: domain_oid(&tree.tree)?,
            written,
        })
    }

    fn tree_files(
        &self,
        repo: &Path,
        treeish: &GitObjectId,
    ) -> Result<Vec<TreeFile>, GitPortError> {
        let entries = self
            .tree_entries(repo, &adapter_oid(treeish))
            .map_err(|error| port(&error))?;
        entries
            .iter()
            .map(|entry| {
                Ok(TreeFile {
                    path: repo_path(&entry.path)
                        .ok_or_else(|| malformed(format!("tree path {}", entry.path)))?,
                    mode: mode(entry.mode)
                        .ok_or_else(|| malformed(format!("tree mode {}", entry.mode)))?,
                    object: domain_oid(&entry.oid)?,
                    size: entry.size.unwrap_or(0),
                })
            })
            .collect()
    }

    fn read_blob(
        &self,
        repo: &Path,
        object: &GitObjectId,
        max_bytes: u64,
    ) -> Result<Vec<u8>, GitPortError> {
        GitCli::read_blob(self, repo, &adapter_oid(object), max_bytes).map_err(|error| port(&error))
    }

    fn commit(&self, repo: &Path, commit: &GitObjectId) -> Result<CommitFacts, GitPortError> {
        let oid = adapter_oid(commit);
        let info = self.commit_info(repo, &oid).map_err(|error| port(&error))?;
        Ok(CommitFacts {
            tree: domain_oid(&info.tree)?,
            parents: info
                .parents
                .iter()
                .map(domain_oid)
                .collect::<Result<_, _>>()?,
            message: self
                .commit_message(repo, &oid)
                .map_err(|error| port(&error))?,
        })
    }

    fn root_commits(
        &self,
        repo: &Path,
        commit: &GitObjectId,
    ) -> Result<Vec<GitObjectId>, GitPortError> {
        let roots = self
            .root_commits_of(repo, &adapter_oid(commit))
            .map_err(|error| port(&error))?;
        roots.iter().map(domain_oid).collect()
    }

    fn create_commit(
        &self,
        repo: &Path,
        tree: &GitObjectId,
        base: &GitObjectId,
        message: &str,
    ) -> Result<GitObjectId, GitPortError> {
        let made =
            GitCli::create_commit(self, repo, &adapter_oid(tree), &adapter_oid(base), message)
                .map_err(|error| port(&error))?;
        domain_oid(&made.commit)
    }

    fn create_ref(
        &self,
        repo: &Path,
        name: &str,
        commit: &GitObjectId,
    ) -> Result<RefCreated, GitPortError> {
        match GitCli::create_ref(self, repo, name, &adapter_oid(commit))
            .map_err(|error| port(&error))?
        {
            RefCreation::Created => Ok(RefCreated::Created),
            RefCreation::AlreadyExists { current } => Ok(RefCreated::Exists(
                current.as_ref().map(domain_oid).transpose()?,
            )),
        }
    }

    fn delete_ref(
        &self,
        repo: &Path,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RefDeleted, GitPortError> {
        match GitCli::delete_ref(self, repo, name, &adapter_oid(expected))
            .map_err(|error| port(&error))?
        {
            RefDeletion::Deleted => Ok(RefDeleted::Deleted),
            RefDeletion::NotAtExpected { current } => Ok(RefDeleted::NotAtExpected(
                current.as_ref().map(domain_oid).transpose()?,
            )),
        }
    }

    fn move_ref(
        &self,
        repo: &Path,
        name: &str,
        new: &GitObjectId,
        expected: &GitObjectId,
    ) -> Result<RefMoved, GitPortError> {
        match GitCli::move_ref(self, repo, name, &adapter_oid(new), &adapter_oid(expected))
            .map_err(|error| port(&error))?
        {
            RefMovement::Moved => Ok(RefMoved::Moved),
            RefMovement::NotAtExpected { current } => Ok(RefMoved::NotAtExpected(
                current.as_ref().map(domain_oid).transpose()?,
            )),
        }
    }

    fn resolve_ref(&self, repo: &Path, name: &str) -> Result<Option<GitObjectId>, GitPortError> {
        self.resolve_commit(repo, name)
            .map_err(|error| port(&error))?
            .as_ref()
            .map(domain_oid)
            .transpose()
    }

    fn remote_urls(&self, repo: &Path, remote: &str) -> Result<PortUrls, GitPortError> {
        let urls = GitCli::remote_urls(self, repo, remote).map_err(|error| port(&error))?;
        Ok(PortUrls {
            fetch: urls.fetch.iter().map(port_url).collect(),
            push: urls.push.iter().map(port_url).collect(),
        })
    }

    fn remote_config(&self, repo: &Path, remote: &str) -> Result<RemoteConfigFacts, GitPortError> {
        let config = self
            .classify_config(repo, remote)
            .map_err(|error| port(&error))?;
        Ok(RemoteConfigFacts {
            findings: config
                .findings
                .iter()
                .map(|finding| ConfigFindingView {
                    scope: format!("{:?}", finding.scope).to_ascii_lowercase(),
                    key: finding.key.clone(),
                    value: finding.value.clone(),
                    execution_capable: finding.class == ConfigClass::ExecutionCapable,
                })
                .collect(),
            digest_input: config.digest_input(),
        })
    }

    fn push(
        &self,
        repo: &Path,
        remote: &str,
        commit: &GitObjectId,
        dst: &str,
    ) -> Result<PushResult, GitPortError> {
        match self
            .push_commit(repo, remote, &adapter_oid(commit), dst)
            .map_err(|error| port(&error))?
        {
            PushOutcome::Created | PushOutcome::UpToDate => Ok(PushResult::Pushed),
            // The push is create-only, so Git never reports this; were it
            // reported, a ref that was not this handoff's existed and moved.
            PushOutcome::FastForwarded => Ok(PushResult::Rejected(RemoteRejection::StaleLease)),
            PushOutcome::Rejected(refused) => Ok(PushResult::Rejected(rejection(refused))),
        }
    }

    fn fetch(
        &self,
        repo: &Path,
        remote: &str,
        src: &str,
        dst: &str,
    ) -> Result<FetchResult, GitPortError> {
        match self
            .fetch_ref(repo, remote, src, dst)
            .map_err(|error| port(&error))?
        {
            FetchOutcome::Fetched(commit) => Ok(FetchResult::Fetched(domain_oid(&commit)?)),
            FetchOutcome::NotFound => Ok(FetchResult::NotFound),
            FetchOutcome::Rejected(refused) => Ok(FetchResult::Rejected(rejection(refused))),
        }
    }

    fn list_remote_refs(
        &self,
        repo: &Path,
        remote: &str,
        pattern: &str,
    ) -> Result<Vec<(String, GitObjectId)>, GitPortError> {
        let refs = GitCli::list_remote_refs(self, repo, remote, &[pattern])
            .map_err(|error| port(&error))?;
        refs.iter()
            .map(|advertised| Ok((advertised.name.clone(), domain_oid(&advertised.oid)?)))
            .collect()
    }

    fn delete_remote_ref(
        &self,
        repo: &Path,
        remote: &str,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RemoteDeleted, GitPortError> {
        match GitCli::delete_remote_ref(self, repo, remote, name, &adapter_oid(expected))
            .map_err(|error| port(&error))?
        {
            DeleteOutcome::Deleted => Ok(RemoteDeleted::Deleted),
            DeleteOutcome::Rejected(refused) => Ok(RemoteDeleted::Rejected(rejection(refused))),
        }
    }

    fn add_worktree(
        &self,
        repo: &Path,
        path: &Path,
        commit: &GitObjectId,
    ) -> Result<(), GitPortError> {
        self.add_detached_worktree(repo, path, &adapter_oid(commit))
            .map_err(|error| port(&error))
    }

    fn worktree_head(&self, path: &Path) -> Result<Option<GitObjectId>, GitPortError> {
        // Only a checkout of its own: a plain or missing directory would
        // make Git search upward into an enclosing repository.
        if !path.join(".git").exists() {
            return Ok(None);
        }
        let head = self
            .resolve_commit(path, "HEAD")
            .map_err(|error| port(&error))?;
        head.as_ref().map(domain_oid).transpose()
    }

    fn worktree_roots(&self, repo: &Path) -> Result<Vec<PathBuf>, GitPortError> {
        let roots = GitCli::worktree_roots(self, repo).map_err(|error| port(&error))?;
        // Canonical, as `top_level` is, so a claim path compares with
        // each; a root whose directory is gone stays as Git printed it.
        Ok(roots
            .into_iter()
            .map(|root| std::fs::canonicalize(&root).unwrap_or(root))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use omnifrons_app::handoff::git_port::{GitDirectory, GitFailure, HandoffGit};

    use super::super::{GitCli, GitCliOptions, GitEnv};

    /// A repository under the system temporary directory with its own
    /// `HOME`, removed on drop: neither the test-side `git` nor the
    /// adapter reads the user's global configuration.
    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "omnifrons-handoff-port-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            for dir in ["home", "xdg", "scratch", "repo"] {
                std::fs::create_dir_all(root.join(dir)).expect("scratch dir");
            }
            Self { root }
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn git(&self, cwd: &Path, args: &[&str]) {
            let output = Command::new("git")
                .current_dir(cwd)
                .env("HOME", self.root.join("home"))
                .env("USERPROFILE", self.root.join("home"))
                .env("XDG_CONFIG_HOME", self.root.join("xdg"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(["-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .expect("spawn git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn cli(&self) -> GitCli {
            let mut env = GitEnv::from_process();
            assert!(env.set("HOME", self.root.join("home")));
            assert!(env.set("USERPROFILE", self.root.join("home")));
            assert!(env.set("XDG_CONFIG_HOME", self.root.join("xdg")));
            env.remove("HOMEDRIVE");
            env.remove("HOMEPATH");
            env.skip_system_config();
            GitCli::locate(GitCliOptions {
                env,
                scratch_root: self.root.join("scratch"),
                ..GitCliOptions::default()
            })
            .expect("git on PATH")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// `path` initialized with one empty commit.
    fn committed(scratch: &Scratch, path: &Path) {
        std::fs::create_dir_all(path).expect("repo dir");
        scratch.git(path, &["init", "-q"]);
        scratch.git(
            path,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "first",
            ],
        );
    }

    /// A linked worktree of `repo` at `path`, as `git worktree add` makes.
    fn linked_worktree(scratch: &Scratch, repo: &Path, path: &Path) {
        scratch.git(
            repo,
            &["worktree", "add", "-q", "--detach", path.to_str().unwrap()],
        );
    }

    /// A linked worktree's `.git` file redirects to `<repo>/.git/worktrees/
    /// <name>`, whose `gitdir` names this worktree back (an absolute path,
    /// or a relative one with `worktree.useRelativePaths`, which a Git
    /// older than 2.48 ignores): a legitimate redirection the coordinators
    /// accept, like the main checkout that holds its own Git directory.
    #[test]
    fn a_linked_worktree_registered_back_to_it_is_accepted() {
        let scratch = Scratch::new("gitdir-linked");
        let repo = scratch.repo();
        committed(&scratch, &repo);
        let linked = scratch.root.join("linked");
        linked_worktree(&scratch, &repo, &linked);
        let relative = scratch.root.join("relative");
        scratch.git(
            &repo,
            &[
                "-c",
                "worktree.useRelativePaths=true",
                "worktree",
                "add",
                "-q",
                "--detach",
                relative.to_str().unwrap(),
            ],
        );
        let cli = scratch.cli();

        let main = HandoffGit::repository(&cli, &repo).expect("main facts");
        assert_eq!(main.git_dir, GitDirectory::Own, "{main:?}");
        for dir in [&linked, &relative] {
            let facts = HandoffGit::repository(&cli, dir).expect("linked facts");
            assert_eq!(facts.git_dir, GitDirectory::Linked, "{dir:?}: {facts:?}");
        }
    }

    /// Every other `.git` redirection outside the worktree is refused: a
    /// hand-written `.git` file naming another repository's Git directory
    /// (even one holding a `gitdir` file that names this worktree: it is
    /// no `worktrees/<name>` registration), one naming another worktree's
    /// registration, and a registration whose `gitdir` was rewritten to
    /// name a different worktree (TM-001).
    #[test]
    fn any_other_redirection_outside_the_worktree_is_refused() {
        let scratch = Scratch::new("gitdir-redirected");
        let other = scratch.root.join("other");
        committed(&scratch, &other);
        let third = scratch.root.join("third");
        committed(&scratch, &third);
        let to_named_repository = scratch.root.join("to-named-repository");
        std::fs::write(
            third.join(".git").join("gitdir"),
            format!("{}\n", to_named_repository.join(".git").display()),
        )
        .expect("gitdir in a main Git directory");
        let elsewhere = scratch.root.join("elsewhere");
        linked_worktree(&scratch, &other, &elsewhere);
        let tampered = scratch.root.join("tampered");
        linked_worktree(&scratch, &other, &tampered);
        let registration = other.join(".git").join("worktrees").join("tampered");
        std::fs::write(
            registration.join("gitdir"),
            format!("{}\n", elsewhere.join(".git").display()),
        )
        .expect("rewrite gitdir");
        let to_repository = scratch.root.join("to-repository");
        let to_registration = scratch.root.join("to-registration");
        for (dir, target) in [
            (&to_repository, other.join(".git")),
            (
                &to_registration,
                other.join(".git").join("worktrees").join("elsewhere"),
            ),
            (&to_named_repository, third.join(".git")),
        ] {
            std::fs::create_dir_all(dir).expect("dir");
            std::fs::write(dir.join(".git"), format!("gitdir: {}\n", target.display()))
                .expect(".git file");
        }
        let cli = scratch.cli();

        for dir in [
            &to_repository,
            &to_registration,
            &to_named_repository,
            &tampered,
        ] {
            let facts = HandoffGit::repository(&cli, dir).expect("facts");
            assert_eq!(
                facts.top_level,
                std::fs::canonicalize(dir).expect("canonical"),
                "{dir:?}"
            );
            assert_eq!(
                facts.git_dir,
                GitDirectory::Redirected,
                "{dir:?}: {facts:?}"
            );
        }
    }

    /// L12: a filter driver no `-c` option can turn off (an `=` in its
    /// name) refuses the status the handoff's prepare runs, and the port
    /// names that refusal, so the shell can show S4's filter block rather
    /// than a generic Git failure. Nothing runs the driver: it is refused
    /// before Git starts, so its command needs no script.
    #[test]
    fn an_unsupported_filter_driver_reaches_the_port_as_its_own_kind() {
        let scratch = Scratch::new("filter");
        let repo = scratch.repo();
        scratch.git(&repo, &["init", "-q"]);
        scratch.git(&repo, &["config", "filter.a=b.clean", "cat"]);
        let cli = scratch.cli();

        let error = HandoffGit::status(&cli, &repo).expect_err("the status is refused");
        assert_eq!(error.kind, GitFailure::UnsupportedFilterDriver);
        assert_eq!(error.kind.as_str(), "unsupported-filter-driver");
        assert!(error.detail.contains("a=b"), "detail: {}", error.detail);
    }

    /// Resume re-reads the received ref the preview kept: a ref that
    /// exists resolves to its commit, one that does not to `None`; and the
    /// status of a claimed linked worktree sees its own changes only.
    #[test]
    fn resume_resolves_a_kept_ref_and_reads_a_claimed_worktrees_status() {
        let scratch = Scratch::new("resume");
        let repo = scratch.repo();
        committed(&scratch, &repo);
        let linked = scratch.root.join("claimed");
        linked_worktree(&scratch, &repo, &linked);
        scratch.git(
            &repo,
            &["update-ref", "refs/omnifrons/received/a/b", "HEAD"],
        );
        let cli = scratch.cli();

        let head = HandoffGit::worktree_head(&cli, &linked)
            .expect("head")
            .expect("a commit");
        assert_eq!(
            HandoffGit::resolve_ref(&cli, &repo, "refs/omnifrons/received/a/b").expect("resolve"),
            Some(head)
        );
        assert_eq!(
            HandoffGit::resolve_ref(&cli, &repo, "refs/omnifrons/received/a/none")
                .expect("resolve"),
            None
        );
        let clean = HandoffGit::status(&cli, &linked).expect("status");
        assert!(
            clean.tracked.is_empty() && clean.untracked.is_empty(),
            "{clean:?}"
        );
        std::fs::write(linked.join("new.txt"), "x").expect("write");
        let changed = HandoffGit::status(&cli, &linked).expect("status");
        assert_eq!(changed.untracked.len(), 1, "{changed:?}");
    }
}
