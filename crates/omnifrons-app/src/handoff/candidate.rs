//! Building a candidate and its preview (S2-S4), and the base..candidate
//! diff the sender's manifest and the receiver's recomputation share.
//!
//! The build reads the repository's facts and status, asks the worktree
//! what each path is, classifies every path with the domain's
//! [`classify`], and builds the candidate tree in a temporary index
//! (never the user's). Content is scanned from the blobs the build wrote,
//! so what is scanned is exactly what would travel. A first build holds
//! every path that could travel; when classification leaves some out, a
//! second build holds only the included ones, and a path whose blob or
//! mode changed between the two means the worktree moved:
//! [`HandoffError::WorktreeChanged`] (a file that became a link holding
//! the same bytes keeps its blob, so the mode is compared too).
//!
//! A submodule pointer always blocks in this slice: the adapter cannot
//! stage a pointer change, so its reachability is never verified.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::Path;

use omnifrons_domain::handoff::candidate::{
    CandidatePolicy, Disposition, Exclusion, FilterFinding, LinkTarget, PathBlock, PathFacts,
    PathKind, PathStatus, Preview, PreviewParts, RepositoryBlock, classify, link_target,
};
use omnifrons_domain::handoff::credential_scan::{BINARY_SNIFF_BYTES, ContentScan, scan_content};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, ManifestDigest};
use omnifrons_domain::handoff::manifest::{
    Change, ChangeKind, Content, FileMode, Manifest, ManifestEntry, Origin, RepoPath,
};

use super::git_port::{BuiltCandidate, CandidateBuild, RepositoryFacts, TreeFile, WorktreeEntry};
use super::{HandoffError, HandoffPorts, repository};

/// A built preview and the facts it was built from.
pub(super) struct Built {
    pub preview: Preview,
    pub facts: RepositoryFacts,
}

/// One path the status named, before classification.
#[derive(Clone, Copy)]
struct Gathered {
    status: PathStatus,
    kind: PathKind,
    size: u64,
}

/// Build the candidate of `handoff` and its preview.
pub(super) fn build(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
    policy: &CandidatePolicy,
    selected: &[RepoPath],
) -> Result<Built, HandoffError> {
    let facts = repository(ports, repo)?;
    let mut repository_blocks = Vec::new();
    if facts.head.is_none() {
        repository_blocks.push(RepositoryBlock::NoHead);
    }
    if facts.upstream_remote.is_none() {
        repository_blocks.push(RepositoryBlock::NoUpstream);
    }
    repository_blocks.extend(
        facts
            .divergent
            .iter()
            .map(|d| RepositoryBlock::Divergent(*d)),
    );
    let mut preview_parts = PreviewParts {
        handoff: handoff.clone(),
        candidate: None,
        exclusions: Vec::new(),
        path_blocks: Vec::new(),
        repository_blocks,
    };
    if let Some(base) = facts.head.clone() {
        let status = ports.git.status(repo)?;
        if status.unrepresentable > 0 {
            preview_parts
                .repository_blocks
                .push(RepositoryBlock::UnrepresentablePaths {
                    count: status.unrepresentable,
                });
        }
        let context = Context {
            ports,
            repo,
            base: &base,
            policy,
            selected: selected.iter().collect(),
            gathered: gather(ports, repo, &status)?,
        };
        let (include, delete) = context.could_travel();
        let first = context.build_tree(&include, &delete)?;
        let classified = context.classify_all(&first, &include)?;
        let candidate = if classified.include == include && classified.delete == delete {
            first
        } else {
            let second = context.build_tree(&classified.include, &classified.delete)?;
            let moved = second.written.iter().any(|w| {
                let before = first.written.iter().find(|f| f.path == w.path);
                before.is_none_or(|before| before.object != w.object || before.mode != w.mode)
            });
            if moved {
                return Err(HandoffError::WorktreeChanged);
            }
            second
        };
        let manifest = context.sender_manifest(&candidate, &classified.scans)?;
        let digest = ManifestDigest::from_sha256(ports.hasher.sha256(&manifest.canonical_bytes()));
        preview_parts.candidate = Some((manifest, digest));
        preview_parts.exclusions = classified.exclusions;
        preview_parts.path_blocks = classified.path_blocks;
    }
    let preview = Preview::new(preview_parts).map_err(|_| HandoffError::WorktreeChanged)?;
    Ok(Built { preview, facts })
}

/// What one build classifies over.
struct Context<'a> {
    ports: &'a HandoffPorts<'a>,
    repo: &'a Path,
    base: &'a GitObjectId,
    policy: &'a CandidatePolicy,
    selected: BTreeSet<&'a RepoPath>,
    gathered: BTreeMap<RepoPath, Gathered>,
}

/// Every path's final disposition, and the scans behind them.
struct Classified {
    include: Vec<RepoPath>,
    delete: Vec<RepoPath>,
    exclusions: Vec<Exclusion>,
    path_blocks: Vec<PathBlock>,
    scans: BTreeMap<RepoPath, ContentScan>,
}

impl Context<'_> {
    fn facts(&self, path: &RepoPath, entry: &Gathered, filter: Option<FilterFinding>) -> PathFacts {
        PathFacts {
            path: path.clone(),
            status: entry.status,
            kind: entry.kind,
            size: entry.size,
            filter,
            selected: self.selected.contains(path),
        }
    }

    /// The paths a first build writes and deletes: every one not excluded.
    /// Exclusions never depend on text content, so a provisional pass with
    /// the content taken as clean says which paths could travel; a file
    /// over the limit or a link escaping the root cannot be built.
    fn could_travel(&self) -> (Vec<RepoPath>, Vec<RepoPath>) {
        let (mut include, mut delete) = (Vec::new(), Vec::new());
        for (path, entry) in &self.gathered {
            let provisional = with_content(entry, Some(ContentScan::Clean));
            if let Disposition::Exclude(_) =
                classify(&self.facts(path, &provisional, None), self.policy)
            {
                continue;
            }
            match (entry.status, entry.kind) {
                (PathStatus::Tracked(ChangeKind::Deleted), _) => delete.push(path.clone()),
                (_, PathKind::File { .. }) if entry.size <= self.policy.max_file_bytes() => {
                    include.push(path.clone());
                }
                (
                    _,
                    PathKind::Symlink {
                        escapes_root: false,
                        ..
                    },
                ) => include.push(path.clone()),
                _ => {}
            }
        }
        (include, delete)
    }

    fn build_tree(
        &self,
        include: &[RepoPath],
        delete: &[RepoPath],
    ) -> Result<BuiltCandidate, HandoffError> {
        Ok(self.ports.git.build_candidate(
            self.repo,
            &CandidateBuild {
                base: self.base,
                include,
                delete,
                max_file_bytes: self.policy.max_file_bytes(),
            },
        )?)
    }

    /// Classify every path. A path the first build wrote is classified as
    /// the build captured it, never as the status pass saw it: its type
    /// (file or link) is the written mode, its size the blob's, a file's
    /// scan is read from that blob (so what is scanned is what would
    /// travel) and a link's target from it. Then every internal link whose
    /// target does not travel with it blocks (a second pass: whether a
    /// target travels depends on every other path's disposition), to a
    /// fixed point ([`untravelled_links`]).
    fn classify_all(
        &self,
        first: &BuiltCandidate,
        built: &[RepoPath],
    ) -> Result<Classified, HandoffError> {
        let filters = self.ports.git.filters(self.repo, built)?;
        let filters: BTreeMap<&RepoPath, Option<FilterFinding>> =
            built.iter().zip(filters).collect();
        let mut scans = BTreeMap::new();
        let mut targets: BTreeMap<&RepoPath, LinkTarget> = BTreeMap::new();
        let mut facts: BTreeMap<&RepoPath, PathFacts> = BTreeMap::new();
        for (path, entry) in &self.gathered {
            let mut entry = *entry;
            let mut filter = filters.get(path).copied().flatten();
            if let Some(written) = first.written.iter().find(|w| &w.path == path) {
                let max = self.policy.max_file_bytes();
                let bytes = self.ports.git.read_blob(self.repo, &written.object, max)?;
                entry.size = bytes.len() as u64;
                entry.kind = match written.mode {
                    FileMode::Regular | FileMode::Executable => {
                        let scan = scan_content(&bytes);
                        scans.insert(path.clone(), scan);
                        PathKind::File {
                            content: Some(scan),
                        }
                    }
                    FileMode::Symlink => {
                        let target = String::from_utf8(bytes)
                            .map_or(LinkTarget::Escapes, |text| link_target(path, &text));
                        let escapes_root = target == LinkTarget::Escapes;
                        targets.insert(path, target);
                        PathKind::Symlink {
                            escapes_root,
                            target_included: true,
                        }
                    }
                    // A build writes worktree bytes, never a pointer.
                    FileMode::Gitlink => return Err(HandoffError::WorktreeChanged),
                };
                if written.lfs_pointer {
                    filter = Some(FilterFinding::LfsPointer);
                }
            }
            facts.insert(path, self.facts(path, &entry, filter));
        }
        let mut dispositions: BTreeMap<&RepoPath, Disposition> = facts
            .iter()
            .map(|(path, facts)| (*path, classify(facts, self.policy)))
            .collect();
        let links: BTreeMap<&RepoPath, &RepoPath> = targets
            .iter()
            .filter_map(|(link, target)| match target {
                LinkTarget::Path(target) => Some((*link, target)),
                LinkTarget::Escapes | LinkTarget::Root => None,
            })
            .collect();
        if !links.is_empty() {
            let base = self.ports.git.tree_files(self.repo, self.base)?;
            let travelling = self.travelling(&base, &dispositions);
            for link in untravelled_links(&links, travelling) {
                let facts = facts.get_mut(link).unwrap_or_else(|| unreachable!());
                if let PathKind::Symlink {
                    ref mut target_included,
                    ..
                } = facts.kind
                {
                    *target_included = false;
                }
                dispositions.insert(link, classify(facts, self.policy));
            }
        }
        let mut out = Classified {
            include: Vec::new(),
            delete: Vec::new(),
            exclusions: Vec::new(),
            path_blocks: Vec::new(),
            scans,
        };
        for (path, disposition) in dispositions {
            match disposition {
                Disposition::Include
                    if facts[path].status == PathStatus::Tracked(ChangeKind::Deleted) =>
                {
                    out.delete.push(path.clone());
                }
                Disposition::Include => out.include.push(path.clone()),
                Disposition::Exclude(class) => out.exclusions.push(Exclusion {
                    path: path.clone(),
                    class,
                }),
                Disposition::Block(reasons) => out.path_blocks.push(PathBlock {
                    path: path.clone(),
                    reasons,
                }),
            }
        }
        Ok(out)
    }

    /// Every path that travels as the worktree has it, given the
    /// dispositions: the `base` tree's files not deleted, changed or left
    /// out, and every included path.
    fn travelling<'p>(
        &'p self,
        base: &'p [TreeFile],
        dispositions: &BTreeMap<&'p RepoPath, Disposition>,
    ) -> BTreeSet<&'p str> {
        let mut out: BTreeSet<&str> = base
            .iter()
            .map(|file| &file.path)
            .filter(|path| !dispositions.contains_key(path))
            .map(RepoPath::as_str)
            .collect();
        for (path, disposition) in dispositions {
            let deleted = self.gathered[*path].status == PathStatus::Tracked(ChangeKind::Deleted);
            if *disposition == Disposition::Include && !deleted {
                out.insert(path.as_str());
            }
        }
        out
    }

    /// The sender's manifest: the base..candidate diff, binary flags from
    /// the scans, and `untracked` origins for the selected untracked files.
    fn sender_manifest(
        &self,
        candidate: &BuiltCandidate,
        scans: &BTreeMap<RepoPath, ContentScan>,
    ) -> Result<Manifest, HandoffError> {
        let base_files = self.ports.git.tree_files(self.repo, self.base)?;
        let candidate_files = self.ports.git.tree_files(self.repo, &candidate.tree)?;
        let entries = manifest_entries(
            &base_files,
            &candidate_files,
            |file| Ok(scans.get(&file.path) == Some(&ContentScan::Binary)),
            |path| {
                let status = self.gathered.get(path).map(|g| g.status);
                if status == Some(PathStatus::Untracked) {
                    Origin::SelectedUntracked
                } else {
                    Origin::Tracked
                }
            },
        )?;
        Manifest::new(self.base.clone(), candidate.tree.clone(), entries)
            .map_err(|_| HandoffError::WorktreeChanged)
    }
}

/// The links of `links` (each with the path it names) that block because
/// what they name does not travel, to a fixed point. A blocked link stops
/// travelling, so every link naming it, or naming a directory above it, is
/// checked again: in `a -> b -> missing` both block, not only `b`. A link
/// on a cycle of links naming each other ([`cycles`]) never reaches a file
/// or a directory, and blocks too. Each link blocks at most once, so the
/// walk ends; blocking only ever shrinks what travels, so the outcome does
/// not depend on the order links are checked in.
fn untravelled_links<'a>(
    links: &BTreeMap<&'a RepoPath, &'a RepoPath>,
    mut travelling: BTreeSet<&str>,
) -> BTreeSet<&'a RepoPath> {
    let mut naming: BTreeMap<&str, Vec<&'a RepoPath>> = BTreeMap::new();
    for (link, target) in links {
        naming.entry(target.as_str()).or_default().push(link);
    }
    let cyclic = cycles(links);
    let mut blocked = BTreeSet::new();
    let mut pending: Vec<&RepoPath> = links.keys().copied().collect();
    while let Some(link) = pending.pop() {
        if blocked.contains(link) || (!cyclic.contains(link) && travels(&travelling, links[link])) {
            continue;
        }
        blocked.insert(link);
        travelling.remove(link.as_str());
        for named in ancestors(link.as_str()) {
            pending.extend(naming.get(named).into_iter().flatten());
        }
    }
    blocked
}

/// The links of `links` on a cycle of links naming each other (`c -> d`,
/// `d -> c`, or `self -> self`): following one never reaches a file or a
/// directory. Each link names one path, so one walk from every link not
/// yet seen finds every cycle.
fn cycles<'a>(links: &BTreeMap<&'a RepoPath, &'a RepoPath>) -> BTreeSet<&'a RepoPath> {
    let mut seen: BTreeSet<&RepoPath> = BTreeSet::new();
    let mut out = BTreeSet::new();
    for &start in links.keys() {
        let mut walk: Vec<&RepoPath> = Vec::new();
        let mut at: BTreeMap<&RepoPath, usize> = BTreeMap::new();
        let mut link = start;
        while !seen.contains(link) {
            if let Some(&first) = at.get(link) {
                out.extend(&walk[first..]);
                break;
            }
            at.insert(link, walk.len());
            walk.push(link);
            match links.get_key_value(links[link]) {
                Some((&next, _)) => link = next,
                None => break,
            }
        }
        seen.extend(walk);
    }
    out
}

/// `path` and every directory above it: `a/b/c`, `a/b`, `a`.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |path| path.rfind('/').map(|at| &path[..at]))
}

/// Whether `target` travels: as a path, or as a directory holding one
/// (the paths below it sort together, from `target/` on).
fn travels(travelling: &BTreeSet<&str>, target: &RepoPath) -> bool {
    let target = target.as_str();
    if travelling.contains(target) {
        return true;
    }
    let prefix = format!("{target}/");
    travelling
        .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
        .next()
        .is_some_and(|path| path.starts_with(&prefix))
}

/// `entry` with `content` for a file, kept binary when it already is.
fn with_content(entry: &Gathered, content: Option<ContentScan>) -> Gathered {
    let kind = match entry.kind {
        PathKind::File {
            content: Some(ContentScan::Binary),
        } => entry.kind,
        PathKind::File { .. } => PathKind::File { content },
        other => other,
    };
    Gathered { kind, ..*entry }
}

/// Every path the status names, with what the worktree holds there; a
/// path both tracked and untracked counts as tracked. A tracked deletion
/// the status also lists as untracked was removed from the index only
/// (`git rm --cached`): the worktree still holds it, and the worktree is
/// what travels, so it is the worktree's content changed against the
/// base, never a deletion.
fn gather(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    status: &super::git_port::StatusFacts,
) -> Result<BTreeMap<RepoPath, Gathered>, HandoffError> {
    let mut out: BTreeMap<RepoPath, Gathered> = BTreeMap::new();
    let unscanned = PathKind::File { content: None };
    let untracked: BTreeSet<&RepoPath> = status.untracked.iter().collect();
    for (path, kind) in &status.tracked {
        let kind = if *kind == ChangeKind::Deleted && untracked.contains(path) {
            ChangeKind::Modified
        } else {
            *kind
        };
        let status = PathStatus::Tracked(kind);
        let (kind, size) = if kind == ChangeKind::Deleted {
            (unscanned, 0)
        } else {
            worktree_kind(ports, repo, path)?
        };
        out.insert(path.clone(), Gathered { status, kind, size });
    }
    for submodule in &status.submodules {
        let kind = PathKind::Submodule {
            dirty: submodule.dirty,
            pointer_verified_reachable: false,
        };
        let status = PathStatus::Tracked(ChangeKind::Modified);
        out.entry(submodule.path.clone()).or_insert(Gathered {
            status,
            kind,
            size: 0,
        });
    }
    for path in &status.untracked {
        if !out.contains_key(path) {
            let (kind, size) = worktree_kind(ports, repo, path)?;
            let status = PathStatus::Untracked;
            out.insert(path.clone(), Gathered { status, kind, size });
        }
    }
    for path in &status.nested_repositories {
        let (status, kind) = (PathStatus::Untracked, PathKind::NestedRepository);
        out.entry(path.clone()).or_insert(Gathered {
            status,
            kind,
            size: 0,
        });
    }
    for path in &status.ignored {
        let (status, kind) = (PathStatus::Ignored, unscanned);
        out.entry(path.clone()).or_insert(Gathered {
            status,
            kind,
            size: 0,
        });
    }
    Ok(out)
}

/// What `path` is in the worktree, as a domain kind and a size.
fn worktree_kind(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    path: &RepoPath,
) -> Result<(PathKind, u64), HandoffError> {
    Ok(match ports.git.worktree_entry(repo, path)? {
        WorktreeEntry::File { size, binary } => {
            let content = binary.then_some(ContentScan::Binary);
            (PathKind::File { content }, size)
        }
        WorktreeEntry::Symlink { target } => {
            let size = target.as_ref().map_or(0, |t| t.len() as u64);
            let escapes_root = target.as_deref().is_none_or(|t| link_escapes(path, t));
            let kind = PathKind::Symlink {
                escapes_root,
                target_included: true,
            };
            (kind, size)
        }
        WorktreeEntry::Directory | WorktreeEntry::Special => (PathKind::Special, 0),
        WorktreeEntry::Missing => return Err(HandoffError::WorktreeChanged),
    })
}

/// Whether a link at `path` whose target is `target` resolves, lexically,
/// outside the worktree root ([`link_target`]): an absolute target, a
/// drive, a backslash, or more `..` than the link has parent directories.
#[must_use]
pub(super) fn link_escapes(path: &RepoPath, target: &str) -> bool {
    link_target(path, target) == LinkTarget::Escapes
}

/// Whether a blob's first bytes hold a NUL: the domain's binary test.
#[must_use]
pub(super) fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0)
}

/// The type a mode names: file, link or submodule pointer.
const fn mode_type(mode: FileMode) -> u8 {
    match mode {
        FileMode::Regular | FileMode::Executable => 0,
        FileMode::Symlink => 1,
        FileMode::Gitlink => 2,
    }
}

/// The manifest entries of the change from `base` to `candidate`: every
/// path absent on one side or differing in mode or object, ascending. An
/// addition takes its origin from `origin_of`; every other change is
/// tracked.
pub(super) fn manifest_entries(
    base: &[TreeFile],
    candidate: &[TreeFile],
    mut binary_of: impl FnMut(&TreeFile) -> Result<bool, HandoffError>,
    origin_of: impl Fn(&RepoPath) -> Origin,
) -> Result<Vec<ManifestEntry>, HandoffError> {
    let before: BTreeMap<&RepoPath, &TreeFile> = base.iter().map(|f| (&f.path, f)).collect();
    let after: BTreeMap<&RepoPath, &TreeFile> = candidate.iter().map(|f| (&f.path, f)).collect();
    let paths: BTreeSet<&RepoPath> = before.keys().chain(after.keys()).copied().collect();
    let mut entries = Vec::new();
    for path in paths {
        let (old, new) = (before.get(path), after.get(path));
        let change = match (old, new) {
            (Some(old), Some(new)) if old.mode == new.mode && old.object == new.object => continue,
            (None, None) => continue,
            (Some(_), None) => Change::Deleted,
            (old, Some(new)) => {
                let content = Content {
                    mode: new.mode,
                    object: new.object.clone(),
                    size: new.size,
                    binary: new.mode != FileMode::Gitlink && binary_of(new)?,
                };
                match old {
                    None => Change::Added(content),
                    Some(old) if mode_type(old.mode) == mode_type(new.mode) => {
                        Change::Modified(content)
                    }
                    Some(_) => Change::TypeChange(content),
                }
            }
        };
        let origin = if matches!(change, Change::Added(_)) {
            origin_of(path)
        } else {
            Origin::Tracked
        };
        let entry = ManifestEntry::new(path.clone(), origin, change)
            .map_err(|_| HandoffError::WorktreeChanged)?;
        entries.push(entry);
    }
    Ok(entries)
}
