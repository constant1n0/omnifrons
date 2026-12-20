//! An in-memory Git model behind `HandoffGit`, a memory `HandoffStore`
//! with failure injection, and fixtures. A [`World`] holds what devices
//! share (objects and the remote's refs); each [`FakeGit`] is one
//! device's repository: its worktree, `HEAD`, refs and configuration.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use omnifrons_app::content_hasher::ContentHasher;
use omnifrons_app::contract::approval_store::FixedClock;
use omnifrons_app::contract::publication::FakeHasher;
use omnifrons_app::handoff::HandoffPorts;
use omnifrons_app::handoff::git_port::{
    BuiltCandidate, CandidateBuild, CommitFacts, ConfigFindingView, FetchResult, GitDirectory,
    GitFailure, GitPortError, HandoffGit, PortUrl, PushResult, RefCreated, RefDeleted, RefMoved,
    RemoteConfigFacts, RemoteDeleted, RemoteRejection, RemoteUrls, RepositoryFacts, StatusFacts,
    SubmoduleFacts, TreeFile, WorktreeEntry, WrittenPath,
};
use omnifrons_app::handoff::store::{ConsentKey, HandoffStore, HandoffStoreError, Role, Terminal};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::candidate::{DivergentState, FilterFinding};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId};
use omnifrons_domain::handoff::manifest::{ChangeKind, FileMode, RepoPath};

/// 2026-12-01T10:30:00Z.
pub const NOW: u64 = 1_796_121_000;
pub const DAY: u64 = 86_400;

pub fn path(text: &str) -> RepoPath {
    RepoPath::new(text).expect("repo path")
}

/// `unix`, an absolute path written Unix-style (`/work/repo`), as an
/// absolute path on this platform: unchanged where it already is one,
/// under `C:` on Windows, where a path without a drive is not absolute
/// and the coordinators would refuse the repository before anything ran.
pub fn absolute(unix: &str) -> PathBuf {
    let path = PathBuf::from(unix);
    if path.is_absolute() {
        path
    } else {
        PathBuf::from(format!("C:{unix}"))
    }
}

/// The test paths are absolute on every platform the CI runs.
#[test]
fn test_paths_are_absolute_on_every_platform() {
    for unix in [
        "/work/repo",
        "/work/receiver-handoffs/id",
        "/elsewhere/taken",
    ] {
        let path = absolute(unix);
        assert!(path.is_absolute(), "{}", path.display());
        assert!(
            path.ends_with(unix.trim_start_matches('/')),
            "{}",
            path.display()
        );
    }
}

/// An object id from `bytes`, typed by `kind`, SHA-1 shaped.
pub fn oid(kind: &str, bytes: &[u8]) -> GitObjectId {
    let mut preimage = kind.as_bytes().to_vec();
    preimage.push(0);
    preimage.extend_from_slice(bytes);
    let hex = FakeHasher.sha256(&preimage).to_hex();
    GitObjectId::parse(&hex[..40]).expect("oid")
}

/// What a worktree path holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    File(Vec<u8>),
    Executable(Vec<u8>),
    Link(String),
    Special,
}

/// When an injected failure strikes: before the call has any effect, or
/// after it took effect (a push that landed but whose answer was lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Before,
    After,
}

/// What devices share: every object, and the remote's refs.
#[derive(Default)]
pub struct World {
    pub blobs: RefCell<BTreeMap<GitObjectId, Vec<u8>>>,
    pub trees: RefCell<BTreeMap<GitObjectId, Vec<TreeFile>>>,
    pub commits: RefCell<BTreeMap<GitObjectId, CommitFacts>>,
    pub remote: RefCell<BTreeMap<String, GitObjectId>>,
    pub commits_made: Cell<u64>,
}

impl World {
    pub fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    pub fn blob(&self, bytes: &[u8]) -> GitObjectId {
        let id = oid("blob", bytes);
        self.blobs.borrow_mut().insert(id.clone(), bytes.to_vec());
        id
    }

    pub fn tree(&self, mut files: Vec<TreeFile>) -> GitObjectId {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut listing = String::new();
        for f in &files {
            let _ = writeln!(listing, "{} {} {}", f.mode.as_str(), f.object, f.path);
        }
        let id = oid("tree", listing.as_bytes());
        self.trees.borrow_mut().insert(id.clone(), files);
        id
    }

    /// Whether `ancestor` is `commit` or one of its ancestors: the test a
    /// fetch makes before it moves a ref forward.
    pub fn descends_from(&self, commit: &GitObjectId, ancestor: &GitObjectId) -> bool {
        let commits = self.commits.borrow();
        let mut pending = vec![commit.clone()];
        while let Some(next) = pending.pop() {
            if next == *ancestor {
                return true;
            }
            if let Some(facts) = commits.get(&next) {
                pending.extend(facts.parents.iter().cloned());
            }
        }
        false
    }

    pub fn commit(
        &self,
        tree: &GitObjectId,
        parents: &[GitObjectId],
        message: &str,
    ) -> GitObjectId {
        let n = self.commits_made.get();
        self.commits_made.set(n + 1);
        let mut preimage = format!("{tree}\n{n}\n");
        for parent in parents {
            preimage.push_str(parent.as_str());
        }
        preimage.push_str(message);
        let id = oid("commit", preimage.as_bytes());
        self.commits.borrow_mut().insert(
            id.clone(),
            CommitFacts {
                tree: tree.clone(),
                parents: parents.to_vec(),
                message: message.to_owned(),
            },
        );
        id
    }

    /// The files of a tree, or of a commit's tree.
    pub fn files(&self, treeish: &GitObjectId) -> Option<Vec<TreeFile>> {
        let tree = self
            .commits
            .borrow()
            .get(treeish)
            .map_or_else(|| treeish.clone(), |c| c.tree.clone());
        self.trees.borrow().get(&tree).cloned()
    }

    pub fn roots(&self, commit: &GitObjectId) -> Vec<GitObjectId> {
        let mut roots = BTreeSet::new();
        let mut todo = vec![commit.clone()];
        while let Some(next) = todo.pop() {
            let parents = self.commits.borrow()[&next].parents.clone();
            if parents.is_empty() {
                roots.insert(next);
            }
            todo.extend(parents);
        }
        roots.into_iter().collect()
    }
}

/// One device's repository.
pub struct FakeGit {
    pub world: Rc<World>,
    pub top_level: PathBuf,
    pub head: RefCell<Option<GitObjectId>>,
    pub upstream: RefCell<Option<String>>,
    pub url: RefCell<String>,
    /// URLs after `url` in the remote's fetch and push lists.
    pub more_fetch_urls: RefCell<Vec<String>>,
    pub more_push_urls: RefCell<Vec<String>>,
    pub config: RefCell<String>,
    pub shallow: Cell<bool>,
    /// Where the Git directory lies (a `.git` file can redirect it).
    pub git_dir: Cell<GitDirectory>,
    pub divergent: RefCell<Vec<DivergentState>>,
    pub worktree: RefCell<BTreeMap<String, Node>>,
    pub ignored: RefCell<BTreeSet<String>>,
    /// Tracked paths removed from the index (`git rm --cached`): Git's
    /// status reports each as a deletion and, while the worktree still
    /// holds it, as untracked too.
    pub index_removed: RefCell<BTreeSet<String>>,
    pub nested: RefCell<Vec<String>>,
    pub submodules: RefCell<Vec<(String, bool)>>,
    pub filters: RefCell<BTreeMap<String, FilterFinding>>,
    /// Worktree changes made by the next candidate build just before it
    /// reads the worktree: a path that changes type between the status
    /// and the build.
    pub swap_on_build: RefCell<Vec<(String, Node)>>,
    /// Worktree changes made by the build after the next one, just before
    /// it reads the worktree: a path that changes between the first and
    /// the second build of one prepare.
    pub swap_on_second_build: RefCell<Vec<(String, Node)>>,
    pub refs: RefCell<BTreeMap<String, GitObjectId>>,
    /// The status a claimed worktree reports (clean when absent).
    pub worktree_status: RefCell<BTreeMap<PathBuf, StatusFacts>>,
    pub worktrees: RefCell<BTreeMap<PathBuf, GitObjectId>>,
    /// The repository's other registered worktrees, besides `top_level`
    /// and those `add_worktree` made: the main checkout when this one is
    /// a linked worktree.
    pub registered: RefCell<Vec<PathBuf>>,
    /// Checkouts `worktree_head` reads at a path `worktree_roots` does
    /// not list: another clone or an independent repository there, or a
    /// worktree of this one reached through a link (Git lists it by its
    /// canonical path, in `registered`).
    pub checkouts: RefCell<BTreeMap<PathBuf, GitObjectId>>,
    pub calls: RefCell<Vec<&'static str>>,
    pub failures: RefCell<Vec<(&'static str, When)>>,
    pub rejections: RefCell<BTreeMap<&'static str, RemoteRejection>>,
}

impl FakeGit {
    /// A repository at `top_level` whose `HEAD` is a root commit holding
    /// `files`, checked out, with `origin` as the upstream.
    pub fn new(world: &Rc<World>, top_level: &Path, files: &[(&str, &[u8])]) -> Self {
        let git = Self {
            world: Rc::clone(world),
            top_level: top_level.to_owned(),
            head: RefCell::new(None),
            upstream: RefCell::new(Some("origin".into())),
            url: RefCell::new("https://example.invalid/project.git".into()),
            more_fetch_urls: RefCell::new(Vec::new()),
            more_push_urls: RefCell::new(Vec::new()),
            config: RefCell::new("credential.helper=store".into()),
            shallow: Cell::new(false),
            git_dir: Cell::new(GitDirectory::Own),
            divergent: RefCell::new(Vec::new()),
            worktree: RefCell::new(BTreeMap::new()),
            ignored: RefCell::new(BTreeSet::new()),
            index_removed: RefCell::new(BTreeSet::new()),
            nested: RefCell::new(Vec::new()),
            submodules: RefCell::new(Vec::new()),
            filters: RefCell::new(BTreeMap::new()),
            swap_on_build: RefCell::new(Vec::new()),
            swap_on_second_build: RefCell::new(Vec::new()),
            refs: RefCell::new(BTreeMap::new()),
            worktree_status: RefCell::new(BTreeMap::new()),
            worktrees: RefCell::new(BTreeMap::new()),
            registered: RefCell::new(Vec::new()),
            checkouts: RefCell::new(BTreeMap::new()),
            calls: RefCell::new(Vec::new()),
            failures: RefCell::new(Vec::new()),
            rejections: RefCell::new(BTreeMap::new()),
        };
        for (name, bytes) in files {
            git.write(name, bytes);
        }
        git.commit_worktree(&[]);
        git
    }

    /// A clone of `other` at `top_level`: same `HEAD`, worktree checked out.
    pub fn clone_of(other: &Self, top_level: &Path) -> Self {
        let git = Self::new(&other.world, top_level, &[]);
        let head = other.head.borrow().clone();
        git.head.borrow_mut().clone_from(&head);
        let files = other
            .world
            .files(head.as_ref().expect("head"))
            .expect("tree");
        let mut worktree = git.worktree.borrow_mut();
        worktree.clear();
        for file in files {
            let bytes = other.world.blobs.borrow()[&file.object].clone();
            worktree.insert(file.path.to_string(), Node::File(bytes));
        }
        drop(worktree);
        git
    }

    pub fn write(&self, name: &str, bytes: &[u8]) {
        self.worktree
            .borrow_mut()
            .insert(name.into(), Node::File(bytes.to_vec()));
    }

    pub fn put(&self, name: &str, node: Node) {
        self.worktree.borrow_mut().insert(name.into(), node);
    }

    pub fn remove(&self, name: &str) {
        self.worktree.borrow_mut().remove(name);
    }

    /// Commit the whole worktree (but ignored paths) on `parents`.
    pub fn commit_worktree(&self, parents: &[GitObjectId]) -> GitObjectId {
        let ignored = self.ignored.borrow().clone();
        let files = self
            .worktree
            .borrow()
            .iter()
            .filter(|(name, _)| !ignored.contains(*name))
            .map(|(name, node)| self.tree_file(name, node))
            .collect();
        let tree = self.world.tree(files);
        let commit = self.world.commit(&tree, parents, "commit");
        *self.head.borrow_mut() = Some(commit.clone());
        commit
    }

    fn tree_file(&self, name: &str, node: &Node) -> TreeFile {
        let (mode, bytes) = match node {
            Node::File(bytes) => (FileMode::Regular, bytes.clone()),
            Node::Executable(bytes) => (FileMode::Executable, bytes.clone()),
            Node::Link(target) => (FileMode::Symlink, target.clone().into_bytes()),
            Node::Special => (FileMode::Regular, Vec::new()),
        };
        TreeFile {
            path: path(name),
            mode,
            object: self.world.blob(&bytes),
            size: bytes.len() as u64,
        }
    }

    /// Fail the next call to `operation`, once.
    pub fn fail_once(&self, operation: &'static str, when: When) {
        self.failures.borrow_mut().push((operation, when));
    }

    /// Answer the next remote update of `operation` with `rejection`.
    pub fn reject_once(&self, operation: &'static str, rejection: RemoteRejection) {
        self.rejections.borrow_mut().insert(operation, rejection);
    }

    fn strike(&self, operation: &'static str, when: When) -> Result<(), GitPortError> {
        let mut failures = self.failures.borrow_mut();
        match failures.iter().position(|f| *f == (operation, when)) {
            Some(at) => {
                failures.remove(at);
                Err(GitPortError::new(
                    GitFailure::TimedOut,
                    format!("{operation} injected"),
                ))
            }
            None => Ok(()),
        }
    }

    fn enter(&self, operation: &'static str) -> Result<(), GitPortError> {
        self.calls.borrow_mut().push(operation);
        self.strike(operation, When::Before)
    }

    pub fn count(&self, operation: &str) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|c| **c == operation)
            .count()
    }
}

fn failed(detail: &str) -> GitPortError {
    GitPortError::new(GitFailure::Failed, detail)
}

impl HandoffGit for FakeGit {
    fn repository(&self, _repo: &Path) -> Result<RepositoryFacts, GitPortError> {
        self.enter("repository")?;
        let head = self.head.borrow().clone();
        Ok(RepositoryFacts {
            top_level: self.top_level.clone(),
            git_dir: self.git_dir.get(),
            shallow: self.shallow.get(),
            root_commits: head
                .as_ref()
                .map(|h| self.world.roots(h))
                .unwrap_or_default(),
            head,
            upstream_remote: self.upstream.borrow().clone(),
            divergent: self.divergent.borrow().clone(),
        })
    }

    fn status(&self, repo: &Path) -> Result<StatusFacts, GitPortError> {
        self.enter("status")?;
        // A claimed worktree: clean unless a test set its status.
        if self.worktrees.borrow().contains_key(repo) {
            return Ok(self
                .worktree_status
                .borrow()
                .get(repo)
                .cloned()
                .unwrap_or_default());
        }
        let head = self.head.borrow().clone().expect("status needs a head");
        let base = self.world.files(&head).expect("head tree");
        let worktree = self.worktree.borrow();
        let ignored = self.ignored.borrow();
        let index_removed = self.index_removed.borrow();
        let mut status = StatusFacts::default();
        let mut known = BTreeSet::new();
        for file in &base {
            if index_removed.contains(file.path.as_str()) {
                status
                    .tracked
                    .push((file.path.clone(), ChangeKind::Deleted));
                if worktree.contains_key(file.path.as_str()) {
                    status.untracked.push(file.path.clone());
                }
                known.insert(file.path.to_string());
                continue;
            }
            known.insert(file.path.to_string());
            let kind = match worktree.get(file.path.as_str()) {
                None => ChangeKind::Deleted,
                Some(node) => {
                    let now = self.tree_file(file.path.as_str(), node);
                    if (now.mode, &now.object) == (file.mode, &file.object) {
                        continue;
                    }
                    if (now.mode == FileMode::Symlink) == (file.mode == FileMode::Symlink) {
                        ChangeKind::Modified
                    } else {
                        ChangeKind::TypeChange
                    }
                }
            };
            status.tracked.push((file.path.clone(), kind));
        }
        for name in worktree.keys().filter(|name| !known.contains(*name)) {
            if ignored.contains(name) {
                status.ignored.push(path(name));
            } else {
                status.untracked.push(path(name));
            }
        }
        status.nested_repositories = self.nested.borrow().iter().map(|n| path(n)).collect();
        status.submodules = self
            .submodules
            .borrow()
            .iter()
            .map(|(name, dirty)| SubmoduleFacts {
                path: path(name),
                dirty: *dirty,
            })
            .collect();
        Ok(status)
    }

    fn worktree_entry(&self, _repo: &Path, path: &RepoPath) -> Result<WorktreeEntry, GitPortError> {
        self.enter("worktree_entry")?;
        Ok(match self.worktree.borrow().get(path.as_str()) {
            Some(Node::File(bytes) | Node::Executable(bytes)) => WorktreeEntry::File {
                size: bytes.len() as u64,
                binary: bytes[..bytes.len().min(8000)].contains(&0),
            },
            Some(Node::Link(target)) => WorktreeEntry::Symlink {
                target: Some(target.clone()),
            },
            Some(Node::Special) => WorktreeEntry::Special,
            None => WorktreeEntry::Missing,
        })
    }

    fn filters(
        &self,
        _repo: &Path,
        paths: &[RepoPath],
    ) -> Result<Vec<Option<FilterFinding>>, GitPortError> {
        self.enter("filters")?;
        let filters = self.filters.borrow();
        Ok(paths
            .iter()
            .map(|p| filters.get(p.as_str()).copied())
            .collect())
    }

    fn build_candidate(
        &self,
        _repo: &Path,
        build: &CandidateBuild<'_>,
    ) -> Result<BuiltCandidate, GitPortError> {
        self.enter("build_candidate")?;
        for (name, node) in self.swap_on_build.borrow_mut().drain(..) {
            self.put(&name, node);
        }
        let later: Vec<(String, Node)> = self.swap_on_second_build.borrow_mut().drain(..).collect();
        self.swap_on_build.borrow_mut().extend(later);
        let mut files: BTreeMap<RepoPath, TreeFile> = self
            .world
            .files(build.base)
            .expect("base tree")
            .into_iter()
            .map(|f| (f.path.clone(), f))
            .collect();
        let mut written = Vec::new();
        for include in build.include {
            let node = self.worktree.borrow().get(include.as_str()).cloned();
            let node = node.ok_or_else(|| GitPortError::new(GitFailure::PathRefused, "missing"))?;
            let file = self.tree_file(include.as_str(), &node);
            if file.size > build.max_file_bytes {
                return Err(GitPortError::new(GitFailure::PathRefused, "too large"));
            }
            let bytes = self.world.blobs.borrow()[&file.object].clone();
            written.push(WrittenPath {
                path: include.clone(),
                mode: file.mode,
                object: file.object.clone(),
                lfs_pointer: bytes.starts_with(b"version https://git-lfs.github.com/spec/"),
            });
            files.insert(include.clone(), file);
        }
        for delete in build.delete {
            files.remove(delete);
        }
        let tree = self.world.tree(files.into_values().collect());
        Ok(BuiltCandidate { tree, written })
    }

    fn tree_files(
        &self,
        _repo: &Path,
        treeish: &GitObjectId,
    ) -> Result<Vec<TreeFile>, GitPortError> {
        self.enter("tree_files")?;
        self.world
            .files(treeish)
            .ok_or_else(|| failed("no such tree"))
    }

    fn read_blob(
        &self,
        _repo: &Path,
        object: &GitObjectId,
        max_bytes: u64,
    ) -> Result<Vec<u8>, GitPortError> {
        self.enter("read_blob")?;
        let bytes = self.world.blobs.borrow().get(object).cloned();
        let bytes = bytes.ok_or_else(|| failed("no such blob"))?;
        if bytes.len() as u64 > max_bytes {
            return Err(failed("blob over the limit"));
        }
        Ok(bytes)
    }

    fn commit(&self, _repo: &Path, commit: &GitObjectId) -> Result<CommitFacts, GitPortError> {
        self.enter("commit")?;
        let facts = self.world.commits.borrow().get(commit).cloned();
        facts.ok_or_else(|| failed("no such commit"))
    }

    fn root_commits(
        &self,
        _repo: &Path,
        commit: &GitObjectId,
    ) -> Result<Vec<GitObjectId>, GitPortError> {
        self.enter("root_commits")?;
        Ok(self.world.roots(commit))
    }

    fn create_commit(
        &self,
        _repo: &Path,
        tree: &GitObjectId,
        base: &GitObjectId,
        message: &str,
    ) -> Result<GitObjectId, GitPortError> {
        self.enter("create_commit")?;
        let commit = self.world.commit(tree, std::slice::from_ref(base), message);
        self.strike("create_commit", When::After)?;
        Ok(commit)
    }

    fn create_ref(
        &self,
        _repo: &Path,
        name: &str,
        commit: &GitObjectId,
    ) -> Result<RefCreated, GitPortError> {
        self.enter("create_ref")?;
        let mut refs = self.refs.borrow_mut();
        if let Some(current) = refs.get(name) {
            return Ok(RefCreated::Exists(Some(current.clone())));
        }
        refs.insert(name.to_owned(), commit.clone());
        drop(refs);
        self.strike("create_ref", When::After)?;
        Ok(RefCreated::Created)
    }

    fn delete_ref(
        &self,
        _repo: &Path,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RefDeleted, GitPortError> {
        self.enter("delete_ref")?;
        let mut refs = self.refs.borrow_mut();
        match refs.get(name) {
            Some(current) if current == expected => {
                refs.remove(name);
                Ok(RefDeleted::Deleted)
            }
            current => Ok(RefDeleted::NotAtExpected(current.cloned())),
        }
    }

    fn move_ref(
        &self,
        _repo: &Path,
        name: &str,
        new: &GitObjectId,
        expected: &GitObjectId,
    ) -> Result<RefMoved, GitPortError> {
        self.enter("move_ref")?;
        let mut refs = self.refs.borrow_mut();
        match refs.get(name) {
            Some(current) if current == expected => {
                refs.insert(name.to_owned(), new.clone());
                Ok(RefMoved::Moved)
            }
            current => Ok(RefMoved::NotAtExpected(current.cloned())),
        }
    }

    fn resolve_ref(&self, _repo: &Path, name: &str) -> Result<Option<GitObjectId>, GitPortError> {
        self.enter("resolve_ref")?;
        Ok(self.refs.borrow().get(name).cloned())
    }

    fn remote_urls(&self, _repo: &Path, _remote: &str) -> Result<RemoteUrls, GitPortError> {
        self.enter("remote_urls")?;
        let list = |more: &RefCell<Vec<String>>| {
            std::iter::once(self.url.borrow().clone())
                .chain(more.borrow().iter().cloned())
                .map(|url| PortUrl {
                    raw: url.clone(),
                    display: url,
                })
                .collect()
        };
        Ok(RemoteUrls {
            fetch: list(&self.more_fetch_urls),
            push: list(&self.more_push_urls),
        })
    }

    fn remote_config(&self, _repo: &Path, remote: &str) -> Result<RemoteConfigFacts, GitPortError> {
        self.enter("remote_config")?;
        let config = self.config.borrow().clone();
        Ok(RemoteConfigFacts {
            findings: vec![ConfigFindingView {
                scope: "local".into(),
                key: format!("remote.{remote}.url"),
                value: Some(self.url.borrow().clone()),
                execution_capable: true,
            }],
            digest_input: format!("{remote}\0{}\0{config}", self.url.borrow()).into_bytes(),
        })
    }

    fn push(
        &self,
        _repo: &Path,
        _remote: &str,
        commit: &GitObjectId,
        dst: &str,
    ) -> Result<PushResult, GitPortError> {
        self.enter("push")?;
        if let Some(rejection) = self.rejections.borrow_mut().remove("push") {
            return Ok(PushResult::Rejected(rejection));
        }
        let mut remote = self.world.remote.borrow_mut();
        // Create-only, as `GitCli` pushes under an empty lease: a ref
        // that already exists at another commit refuses as a stale lease.
        let result = match remote.get(dst) {
            Some(current) if current != commit => PushResult::Rejected(RemoteRejection::StaleLease),
            _ => {
                remote.insert(dst.to_owned(), commit.clone());
                PushResult::Pushed
            }
        };
        drop(remote);
        self.strike("push", When::After)?;
        Ok(result)
    }

    fn fetch(
        &self,
        _repo: &Path,
        _remote: &str,
        src: &str,
        dst: &str,
    ) -> Result<FetchResult, GitPortError> {
        self.enter("fetch")?;
        let Some(commit) = self.world.remote.borrow().get(src).cloned() else {
            return Ok(FetchResult::NotFound);
        };
        let mut refs = self.refs.borrow_mut();
        if refs
            .get(dst)
            .is_some_and(|current| !self.world.descends_from(&commit, current))
        {
            return Ok(FetchResult::Rejected(RemoteRejection::NonFastForward));
        }
        refs.insert(dst.to_owned(), commit.clone());
        Ok(FetchResult::Fetched(commit))
    }

    fn list_remote_refs(
        &self,
        _repo: &Path,
        _remote: &str,
        pattern: &str,
    ) -> Result<Vec<(String, GitObjectId)>, GitPortError> {
        self.enter("list_remote_refs")?;
        let prefix = pattern.trim_end_matches('*');
        let remote = self.world.remote.borrow();
        let exact = !pattern.ends_with('*');
        Ok(remote
            .iter()
            .filter(|(name, _)| {
                if exact {
                    *name == pattern
                } else {
                    name.starts_with(prefix)
                }
            })
            .map(|(name, oid)| (name.clone(), oid.clone()))
            .collect())
    }

    fn delete_remote_ref(
        &self,
        _repo: &Path,
        _remote: &str,
        name: &str,
        expected: &GitObjectId,
    ) -> Result<RemoteDeleted, GitPortError> {
        self.enter("delete_remote_ref")?;
        if let Some(rejection) = self.rejections.borrow_mut().remove("delete_remote_ref") {
            return Ok(RemoteDeleted::Rejected(rejection));
        }
        let mut remote = self.world.remote.borrow_mut();
        let result = if remote.get(name) == Some(expected) {
            remote.remove(name);
            RemoteDeleted::Deleted
        } else {
            RemoteDeleted::Rejected(RemoteRejection::StaleLease)
        };
        drop(remote);
        self.strike("delete_remote_ref", When::After)?;
        Ok(result)
    }

    fn add_worktree(
        &self,
        _repo: &Path,
        path: &Path,
        commit: &GitObjectId,
    ) -> Result<(), GitPortError> {
        self.enter("add_worktree")?;
        let mut worktrees = self.worktrees.borrow_mut();
        if worktrees.contains_key(path) {
            return Err(failed("already exists"));
        }
        worktrees.insert(path.to_owned(), commit.clone());
        drop(worktrees);
        self.strike("add_worktree", When::After)
    }

    fn worktree_head(&self, path: &Path) -> Result<Option<GitObjectId>, GitPortError> {
        self.enter("worktree_head")?;
        let added = self.worktrees.borrow().get(path).cloned();
        Ok(added.or_else(|| self.checkouts.borrow().get(path).cloned()))
    }

    fn worktree_roots(&self, _repo: &Path) -> Result<Vec<PathBuf>, GitPortError> {
        self.enter("worktree_roots")?;
        let mut roots = vec![self.top_level.clone()];
        roots.extend(self.registered.borrow().iter().cloned());
        roots.extend(self.worktrees.borrow().keys().cloned());
        Ok(roots)
    }
}

/// Records by role and id, terminal states first-wins, and consent; a
/// save can be made to fail once at its nth call.
#[derive(Default)]
pub struct MemoryStore {
    pub records: RefCell<BTreeMap<(&'static str, HandoffId), String>>,
    pub terminals: RefCell<BTreeMap<(&'static str, HandoffId), Terminal>>,
    pub consents: RefCell<BTreeMap<String, Sha256Digest>>,
    /// What `discard` set aside, in order: the key, record and marker.
    #[allow(clippy::type_complexity)]
    pub discarded: RefCell<Vec<((&'static str, HandoffId), Option<String>, Option<Terminal>)>>,
    pub saves: Cell<usize>,
    pub fail_save_at: Cell<Option<usize>>,
    /// Ids whose `load` answers this error instead of the record.
    pub load_failures: RefCell<BTreeMap<HandoffId, HandoffStoreError>>,
    /// Ids whose `terminal` answers this error instead of the marker.
    pub terminal_failures: RefCell<BTreeMap<HandoffId, HandoffStoreError>>,
}

impl HandoffStore for MemoryStore {
    fn save(&self, role: Role, id: &HandoffId, record: &str) -> Result<(), HandoffStoreError> {
        let n = self.saves.get() + 1;
        self.saves.set(n);
        if self.fail_save_at.get() == Some(n) {
            self.fail_save_at.set(None);
            return Err(HandoffStoreError::Unavailable);
        }
        self.records
            .borrow_mut()
            .insert((role.as_str(), id.clone()), record.to_owned());
        Ok(())
    }

    fn load(&self, role: Role, id: &HandoffId) -> Result<String, HandoffStoreError> {
        if let Some(error) = self.load_failures.borrow().get(id) {
            return Err(*error);
        }
        let records = self.records.borrow();
        let record = records.get(&(role.as_str(), id.clone()));
        record.cloned().ok_or(HandoffStoreError::NotFound)
    }

    fn list(&self, role: Role) -> Result<Vec<HandoffId>, HandoffStoreError> {
        let records = self.records.borrow();
        let keys = records.keys().filter(|(r, _)| *r == role.as_str());
        Ok(keys.map(|(_, id)| id.clone()).collect())
    }

    fn terminal(&self, role: Role, id: &HandoffId) -> Result<Option<Terminal>, HandoffStoreError> {
        if let Some(error) = self.terminal_failures.borrow().get(id) {
            return Err(*error);
        }
        // Checked directly rather than through `load`, so a failure
        // injected into `load_failures` fails `load` alone, as a record file
        // that cannot be read leaves its marker readable on disk.
        if !self
            .records
            .borrow()
            .contains_key(&(role.as_str(), id.clone()))
        {
            return Err(HandoffStoreError::NotFound);
        }
        Ok(self
            .terminals
            .borrow()
            .get(&(role.as_str(), id.clone()))
            .copied())
    }

    fn record_terminal(
        &self,
        role: Role,
        id: &HandoffId,
        terminal: Terminal,
    ) -> Result<(), HandoffStoreError> {
        match self.terminal(role, id)? {
            None => {
                let key = (role.as_str(), id.clone());
                self.terminals.borrow_mut().insert(key, terminal);
                Ok(())
            }
            Some(existing) if existing == terminal => Ok(()),
            Some(existing) => Err(HandoffStoreError::Concluded(existing)),
        }
    }

    fn discard(&self, role: Role, id: &HandoffId) -> Result<(), HandoffStoreError> {
        let key = (role.as_str(), id.clone());
        let record = self.records.borrow_mut().remove(&key);
        let terminal = self.terminals.borrow_mut().remove(&key);
        if record.is_some() || terminal.is_some() {
            self.discarded.borrow_mut().push((key, record, terminal));
        }
        Ok(())
    }

    fn consent(&self, key: &ConsentKey) -> Result<Option<Sha256Digest>, HandoffStoreError> {
        Ok(self.consents.borrow().get(key.as_str()).copied())
    }

    fn save_consent(
        &self,
        key: &ConsentKey,
        digest: &Sha256Digest,
    ) -> Result<(), HandoffStoreError> {
        self.consents
            .borrow_mut()
            .insert(key.as_str().to_owned(), *digest);
        Ok(())
    }
}

/// One device: its repository, store and clock, and the ports over them.
pub struct Device {
    pub git: FakeGit,
    pub store: MemoryStore,
    pub clock: FixedClock,
}

impl Device {
    pub fn new(git: FakeGit) -> Self {
        Self::at(git, NOW)
    }

    pub fn at(git: FakeGit, unix_seconds: u64) -> Self {
        Self {
            git,
            store: MemoryStore::default(),
            clock: FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(unix_seconds)),
        }
    }

    pub fn ports(&self) -> HandoffPorts<'_> {
        HandoffPorts {
            git: &self.git,
            store: &self.store,
            hasher: &FakeHasher,
            clock: &self.clock,
        }
    }

    pub fn repo(&self) -> &Path {
        &self.git.top_level
    }
}

pub use omnifrons_app::handoff::{
    ConsentCheck, HarnessRun, PrepareRequest, Prepared, approve, check_consent,
    confirm_public_remote, grant_consent, prepare,
};
use omnifrons_domain::handoff::ids::LogicalAgentId;
use omnifrons_domain::outbox::OutboxPath;

pub fn agent() -> LogicalAgentId {
    LogicalAgentId::new("agent-1").expect("agent")
}

pub fn stopped() -> HarnessRun {
    HarnessRun {
        run: None,
        terminal: None,
        adapter: None,
    }
}

pub fn request(device: &Device, selected: &[&str]) -> PrepareRequest {
    PrepareRequest {
        repo: device.repo().to_owned(),
        agent: agent(),
        harness: stopped(),
        outbox: OutboxPath::default_path(),
        selected: selected.iter().map(|s| path(s)).collect(),
        memory: omnifrons_domain::handoff::vector::MemoryPlane::NotObserved,
    }
}

pub fn prepared(device: &Device, selected: &[&str]) -> Prepared {
    prepare(&device.ports(), request(device, selected)).expect("prepare")
}

/// Grant consent for the upstream as shown.
pub fn consent(device: &Device) {
    match check_consent(&device.ports(), device.repo()).expect("check consent") {
        ConsentCheck::Needed(request) => grant_consent(
            &device.ports(),
            device.repo(),
            &request.remote,
            &request.digest,
        )
        .expect("grant"),
        ConsentCheck::Granted { .. } => {}
    }
}

/// Prepare, approve, consent and confirm: ready to publish.
pub fn ready(device: &Device, selected: &[&str]) -> HandoffId {
    let id = prepared(device, selected).preview.handoff().clone();
    approve(&device.ports(), device.repo(), &id).expect("approve");
    consent(device);
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    id
}

/// The sender's record of `id`, decoded.
pub fn sent(device: &Device, id: &HandoffId) -> omnifrons_app::handoff::record::SentRecord {
    let text = device.store.load(Role::Sender, id).expect("record");
    omnifrons_app::handoff::record::SentRecord::decode(&text).expect("decode")
}
