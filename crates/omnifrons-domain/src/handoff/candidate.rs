//! What becomes of each path in a handoff candidate, the preview the user
//! approves, and the approval binding (S2-S4; target architecture §
//! Preconditions and preview, § Initial exclusions and blocks).
//!
//! The application gathers each path's facts through its Git and file
//! ports ([`PathFacts`]) and [`classify`] decides, in this order:
//!
//! 1. under the declared outbox (every path, when the declaration is the
//!    project root `.`): excluded ([`ExclusionClass::Outbox`]); under the
//!    top-level [`PRODUCT_DIRECTORY`]: excluded; ignored:
//!    excluded, and no selection opts it in;
//! 2. a tracked deletion: included, whatever the file was;
//! 3. a special file (device, socket, FIFO): excluded;
//! 4. untracked and not selected: excluded (S3: opt-in per file, nothing
//!    selected by default); binary and not selected: excluded, the same
//!    opt-in (S3 assumption);
//! 5. every block that applies, all reported in a fixed order: a nested
//!    repository; a dirty submodule; a submodule pointer not verified
//!    reachable; a link escaping the root, or an internal link whose
//!    target does not travel with it; an LFS pointer or a filter
//!    (no verification exists yet); a credential path; unscanned or
//!    secret-shaped content; a file over the size limit (5 MiB by default,
//!    an assumption).
//!
//! Exclusions come before blocks: what does not travel cannot block, so
//! an unselected untracked secret is merely excluded, while a tracked one
//! blocks until the user removes it (S4).

use std::collections::BTreeSet;
use std::path::{Component, Path};

use crate::outbox::OutboxPath;

use super::credential_scan::{ContentScan, CredentialPathRule, credential_path_rule};
use super::ids::{GitObjectId, HandoffId, ManifestDigest};
use super::manifest::{ChangeKind, Manifest, ManifestEntry, Origin, RepoPath};

/// Omnifrons's own top-level project directory, never handed off
/// (`omnifrons_app::workspace_inventory::PRODUCT_DIR`).
pub const PRODUCT_DIRECTORY: &str = ".omnifrons";

/// The default size limit: a changed or selected file over 5 MiB blocks
/// (feature-document assumption).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// The project's rules for a candidate: its declared outbox and the file
/// size limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidatePolicy {
    outbox: OutboxPath,
    max_file_bytes: u64,
}

impl CandidatePolicy {
    /// The policy for a project whose declared outbox is `outbox`, with
    /// [`DEFAULT_MAX_FILE_BYTES`].
    #[must_use]
    pub const fn new(outbox: OutboxPath) -> Self {
        Self {
            outbox,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }

    /// The same policy with another size limit.
    #[must_use]
    pub const fn with_max_file_bytes(mut self, limit: u64) -> Self {
        self.max_file_bytes = limit;
        self
    }

    /// The declared outbox.
    #[must_use]
    pub const fn outbox(&self) -> &OutboxPath {
        &self.outbox
    }

    /// The size limit, in bytes; a file of exactly this size is allowed.
    #[must_use]
    pub const fn max_file_bytes(&self) -> u64 {
        self.max_file_bytes
    }
}

/// A path's status against the base commit and the ignore rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathStatus {
    /// Tracked, with its change against the base.
    Tracked(ChangeKind),
    /// Untracked and not ignored.
    Untracked,
    /// Ignored by the repository's ignore rules.
    Ignored,
}

/// What a path is in the worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathKind {
    /// A regular or executable file, with its content scan; `None` when
    /// the bytes were not read (an unreadable file blocks rather than
    /// travel unscanned).
    File {
        /// [`super::credential_scan::scan_content`] of the bytes.
        content: Option<ContentScan>,
    },
    /// A symbolic link.
    Symlink {
        /// Whether the target resolves outside the worktree root.
        escapes_root: bool,
        /// Whether what an internal target names ([`link_target`]) travels
        /// in the candidate, as a path or as a directory holding one: a
        /// link travels only with its target (target architecture §
        /// Initial exclusions and blocks: "an internal target must be
        /// independently tracked/selected"). Ignored when `escapes_root`.
        target_included: bool,
    },
    /// A submodule pointer (gitlink).
    Submodule {
        /// Whether the submodule's worktree has changes.
        dirty: bool,
        /// Whether the pointed-to commit was verified reachable on the
        /// remote (`git ls-remote`, feature-document assumption).
        pointer_verified_reachable: bool,
    },
    /// A directory holding its own repository, not a submodule.
    NestedRepository,
    /// A device, socket, FIFO or other special file.
    Special,
}

/// A Git attribute finding on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterFinding {
    /// An LFS pointer or `filter=lfs`.
    LfsPointer,
    /// Any other `filter` attribute.
    Filter,
}

/// One path's facts, as the application observed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathFacts {
    /// The path.
    pub path: RepoPath,
    /// Its status.
    pub status: PathStatus,
    /// What it is in the worktree (for a deletion, what it was).
    pub kind: PathKind,
    /// Its size in bytes in the worktree.
    pub size: u64,
    /// Its filter attribute finding, if any.
    pub filter: Option<FilterFinding>,
    /// Whether the user opted this path in (untracked or binary files).
    pub selected: bool,
}

/// Why a path is left out of the candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExclusionClass {
    /// Ignored; cannot be opted in.
    Ignored,
    /// Under the declared outbox (HAP-001: assets travel as artifacts).
    Outbox,
    /// Under the top-level [`PRODUCT_DIRECTORY`].
    ProductDirectory,
    /// Untracked and not selected.
    UntrackedNotSelected,
    /// Binary and not selected.
    BinaryNotSelected,
    /// A device, socket, FIFO or other special file.
    SpecialFile,
}

impl ExclusionClass {
    const ALL: [Self; 6] = [
        Self::Ignored,
        Self::Outbox,
        Self::ProductDirectory,
        Self::UntrackedNotSelected,
        Self::BinaryNotSelected,
        Self::SpecialFile,
    ];

    /// The class's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ignored => "ignored",
            Self::Outbox => "outbox",
            Self::ProductDirectory => "product-directory",
            Self::UntrackedNotSelected => "untracked-not-selected",
            Self::BinaryNotSelected => "binary-not-selected",
            Self::SpecialFile => "special-file",
        }
    }

    /// The class `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.as_str() == token)
    }
}

/// The rule a suspected secret matched (S4: the preview names it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretRule {
    /// The path matched a credential path rule.
    CredentialPath(CredentialPathRule),
    /// The content holds a secret-shaped value.
    SecretShapedContent,
}

impl SecretRule {
    /// The rule's stable token: the credential path rule's own, or
    /// `secret-shaped-content`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CredentialPath(rule) => rule.as_str(),
            Self::SecretShapedContent => "secret-shaped-content",
        }
    }
}

/// Why an included path blocks approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathBlockReason {
    /// A nested repository not independently checkpointed.
    NestedRepository,
    /// A submodule with changes in its worktree.
    DirtySubmodule,
    /// A submodule pointer not verified reachable.
    UnreachableSubmodulePointer,
    /// A link whose target escapes the worktree root.
    SymlinkEscapesRoot,
    /// A link whose internal target does not travel in the candidate
    /// (ignored, excluded, not selected, deleted or absent): the receiver
    /// would get a broken link.
    SymlinkTargetNotIncluded,
    /// LFS content, unverified.
    LfsPointer,
    /// A filter, unverified.
    Filter,
    /// Larger than the policy's limit.
    Oversized {
        /// The file's size.
        size: u64,
        /// The limit it exceeds.
        limit: u64,
    },
    /// A suspected secret, with the rule that matched.
    SuspectedSecret(SecretRule),
    /// The file's bytes were not scanned (unreadable).
    ContentNotScanned,
}

impl PathBlockReason {
    /// The reason's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NestedRepository => "nested-repository",
            Self::DirtySubmodule => "dirty-submodule",
            Self::UnreachableSubmodulePointer => "unreachable-submodule-pointer",
            Self::SymlinkEscapesRoot => "symlink-escapes-root",
            Self::SymlinkTargetNotIncluded => "symlink-target-not-included",
            Self::LfsPointer => "lfs",
            Self::Filter => "filter",
            Self::Oversized { .. } => "oversized",
            Self::SuspectedSecret(_) => "suspected-secret",
            Self::ContentNotScanned => "content-not-scanned",
        }
    }
}

/// What [`classify`] made of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    /// The path's change travels in the candidate.
    Include,
    /// The path is left out.
    Exclude(ExclusionClass),
    /// The path would travel but blocks approval, for every reason given
    /// (never empty).
    Block(Vec<PathBlockReason>),
}

/// Decide what becomes of one path (the order is this module's).
#[must_use]
pub fn classify(facts: &PathFacts, policy: &CandidatePolicy) -> Disposition {
    if let Some(class) = excluded_location(&facts.path, policy) {
        return Disposition::Exclude(class);
    }
    match facts.status {
        PathStatus::Ignored => return Disposition::Exclude(ExclusionClass::Ignored),
        PathStatus::Tracked(ChangeKind::Deleted) => return Disposition::Include,
        PathStatus::Tracked(_) | PathStatus::Untracked => {}
    }
    if facts.kind == PathKind::Special {
        return Disposition::Exclude(ExclusionClass::SpecialFile);
    }
    if !facts.selected {
        if facts.status == PathStatus::Untracked {
            return Disposition::Exclude(ExclusionClass::UntrackedNotSelected);
        }
        if let PathKind::File {
            content: Some(ContentScan::Binary),
        } = facts.kind
        {
            return Disposition::Exclude(ExclusionClass::BinaryNotSelected);
        }
    }
    let reasons = block_reasons(facts, policy);
    if reasons.is_empty() {
        Disposition::Include
    } else {
        Disposition::Block(reasons)
    }
}

/// The outbox, then the product directory.
fn excluded_location(path: &RepoPath, policy: &CandidatePolicy) -> Option<ExclusionClass> {
    if is_under(path, policy.outbox.as_path()) {
        return Some(ExclusionClass::Outbox);
    }
    let top = path.as_str().split('/').next();
    (top == Some(PRODUCT_DIRECTORY)).then_some(ExclusionClass::ProductDirectory)
}

/// Whether `path` is `dir` or below it, component by component (a `./`
/// in the declaration counts for nothing). A `dir` with no named
/// component (`.`, `./`) is the project root, as the application's
/// `validate_outbox_declaration` resolves it, and holds every path.
fn is_under(path: &RepoPath, dir: &Path) -> bool {
    let mut parts = path.as_str().split('/');
    for component in dir.components() {
        match component {
            Component::Normal(name) => {
                if parts.next().is_none_or(|part| name != part) {
                    return false;
                }
            }
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

fn block_reasons(facts: &PathFacts, policy: &CandidatePolicy) -> Vec<PathBlockReason> {
    let mut reasons = Vec::new();
    match facts.kind {
        PathKind::NestedRepository => reasons.push(PathBlockReason::NestedRepository),
        PathKind::Submodule {
            dirty,
            pointer_verified_reachable,
        } => {
            if dirty {
                reasons.push(PathBlockReason::DirtySubmodule);
            }
            if !pointer_verified_reachable {
                reasons.push(PathBlockReason::UnreachableSubmodulePointer);
            }
        }
        PathKind::Symlink {
            escapes_root: true, ..
        } => {
            reasons.push(PathBlockReason::SymlinkEscapesRoot);
        }
        PathKind::Symlink {
            escapes_root: false,
            target_included: false,
        } => {
            reasons.push(PathBlockReason::SymlinkTargetNotIncluded);
        }
        PathKind::File { .. } | PathKind::Symlink { .. } | PathKind::Special => {}
    }
    match facts.filter {
        Some(FilterFinding::LfsPointer) => reasons.push(PathBlockReason::LfsPointer),
        Some(FilterFinding::Filter) => reasons.push(PathBlockReason::Filter),
        None => {}
    }
    if let Some(rule) = credential_path_rule(&facts.path) {
        reasons.push(PathBlockReason::SuspectedSecret(
            SecretRule::CredentialPath(rule),
        ));
    }
    match facts.kind {
        PathKind::File { content: None } => reasons.push(PathBlockReason::ContentNotScanned),
        PathKind::File {
            content: Some(ContentScan::SecretShaped),
        } => reasons.push(PathBlockReason::SuspectedSecret(
            SecretRule::SecretShapedContent,
        )),
        _ => {}
    }
    if facts.size > policy.max_file_bytes {
        reasons.push(PathBlockReason::Oversized {
            size: facts.size,
            limit: policy.max_file_bytes,
        });
    }
    reasons
}

/// What a link's target text names, read lexically from the link's
/// directory (`.` and `..` resolved, nothing on disk consulted).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LinkTarget {
    /// Outside the worktree root: an empty or absolute target, a drive or
    /// a backslash, or more `..` than the link has parent directories.
    Escapes,
    /// The worktree root itself.
    Root,
    /// A path below the root (a file or a directory).
    Path(RepoPath),
}

/// What the link at `link` whose target text is `target` names, read
/// from the link's directory.
#[must_use]
pub fn link_target(link: &RepoPath, target: &str) -> LinkTarget {
    if target.is_empty() || target.starts_with('/') || target.contains(['\\', ':']) {
        return LinkTarget::Escapes;
    }
    let mut parts: Vec<&str> = link.as_str().split('/').collect();
    parts.pop();
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return LinkTarget::Escapes;
                }
            }
            name => parts.push(name),
        }
    }
    if parts.is_empty() {
        return LinkTarget::Root;
    }
    RepoPath::new(parts.join("/")).map_or(LinkTarget::Escapes, LinkTarget::Path)
}

/// An unsupported repository state (S2 preconditions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DivergentState {
    /// A merge in progress.
    Merge,
    /// A rebase in progress.
    Rebase,
    /// A cherry-pick in progress.
    CherryPick,
    /// A revert in progress (the sequencer state cherry-pick shares).
    Revert,
    /// A bisect in progress.
    Bisect,
    /// Unmerged index entries.
    ConflictedIndex,
}

impl DivergentState {
    const ALL: [Self; 6] = [
        Self::Merge,
        Self::Rebase,
        Self::CherryPick,
        Self::Revert,
        Self::Bisect,
        Self::ConflictedIndex,
    ];

    /// The state's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Bisect => "bisect",
            Self::ConflictedIndex => "conflicted-index",
        }
    }

    /// The state `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == token)
    }
}

/// A block on the whole repository, not one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepositoryBlock {
    /// `HEAD` does not resolve to a commit.
    NoHead,
    /// The current branch has no upstream, so there is no remote (S5).
    NoUpstream,
    /// A merge, rebase, cherry-pick, revert, bisect or conflicted index.
    Divergent(DivergentState),
    /// Paths that cannot be a [`RepoPath`] (not UTF-8, for example).
    UnrepresentablePaths {
        /// How many.
        count: usize,
    },
}

impl RepositoryBlock {
    /// The block's stable token; [`DivergentState::as_str`] details
    /// `divergent-state`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoHead => "no-head",
            Self::NoUpstream => "no-upstream",
            Self::Divergent(_) => "divergent-state",
            Self::UnrepresentablePaths { .. } => "unrepresentable-paths",
        }
    }
}

/// A path left out, with its class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclusion {
    /// The path.
    pub path: RepoPath,
    /// Why it is left out.
    pub class: ExclusionClass,
}

/// A path that blocks approval, with every reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathBlock {
    /// The path.
    pub path: RepoPath,
    /// Every reason, never empty.
    pub reasons: Vec<PathBlockReason>,
}

/// What a [`Preview`] is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewParts {
    /// The handoff being prepared.
    pub handoff: HandoffId,
    /// The candidate's manifest and the digest of its canonical bytes;
    /// `None` when no candidate could be built (no `HEAD`, for example).
    pub candidate: Option<(Manifest, ManifestDigest)>,
    /// Every path left out.
    pub exclusions: Vec<Exclusion>,
    /// Every path that blocks.
    pub path_blocks: Vec<PathBlock>,
    /// Every repository-wide block.
    pub repository_blocks: Vec<RepositoryBlock>,
}

/// Why parts do not make a preview.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreviewError {
    /// A path appears in more than one place (an entry, an exclusion or a
    /// block), or twice in one.
    #[error("the preview lists `{0}` more than once")]
    DuplicatePath(RepoPath),
    /// A path block has no reason.
    #[error("the preview blocks `{0}` without a reason")]
    NoReasons(RepoPath),
}

/// Why a preview cannot be approved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotApprovable {
    /// At least one block remains.
    #[error("{paths} path block(s) and {repository} repository block(s) remain")]
    Blocked {
        /// How many paths block.
        paths: usize,
        /// How many repository-wide blocks remain.
        repository: usize,
    },
    /// No candidate was built.
    #[error("no candidate was built")]
    NoCandidate,
}

/// The preview the user approves (S2): the candidate's manifest and
/// digest, every tracked change, deletion and selected untracked file,
/// and every exclusion and block, each path in exactly one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    handoff: HandoffId,
    candidate: Option<(Manifest, ManifestDigest)>,
    exclusions: Vec<Exclusion>,
    path_blocks: Vec<PathBlock>,
    repository_blocks: Vec<RepositoryBlock>,
}

impl Preview {
    /// The preview of `parts`; exclusions and path blocks are sorted by
    /// path.
    ///
    /// # Errors
    ///
    /// [`PreviewError::NoReasons`] or [`PreviewError::DuplicatePath`].
    pub fn new(mut parts: PreviewParts) -> Result<Self, PreviewError> {
        if let Some(block) = parts.path_blocks.iter().find(|b| b.reasons.is_empty()) {
            return Err(PreviewError::NoReasons(block.path.clone()));
        }
        let entries = parts
            .candidate
            .iter()
            .flat_map(|(manifest, _)| manifest.entries().iter().map(ManifestEntry::path));
        let excluded = parts.exclusions.iter().map(|exclusion| &exclusion.path);
        let blocked = parts.path_blocks.iter().map(|block| &block.path);
        let mut seen = BTreeSet::new();
        if let Some(path) = entries
            .chain(excluded)
            .chain(blocked)
            .find(|path| !seen.insert(*path))
        {
            return Err(PreviewError::DuplicatePath(path.clone()));
        }
        parts.exclusions.sort_by(|a, b| a.path.cmp(&b.path));
        parts.path_blocks.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            handoff: parts.handoff,
            candidate: parts.candidate,
            exclusions: parts.exclusions,
            path_blocks: parts.path_blocks,
            repository_blocks: parts.repository_blocks,
        })
    }

    /// The handoff being prepared.
    #[must_use]
    pub const fn handoff(&self) -> &HandoffId {
        &self.handoff
    }

    /// The candidate's manifest, if one was built.
    #[must_use]
    pub fn manifest(&self) -> Option<&Manifest> {
        self.candidate.as_ref().map(|(manifest, _)| manifest)
    }

    /// The manifest's digest, if a candidate was built.
    #[must_use]
    pub fn manifest_digest(&self) -> Option<&ManifestDigest> {
        self.candidate.as_ref().map(|(_, digest)| digest)
    }

    fn entries(&self) -> impl Iterator<Item = &ManifestEntry> {
        self.manifest().into_iter().flat_map(Manifest::entries)
    }

    /// Tracked additions, modifications and type changes, by path.
    pub fn tracked_changes(&self) -> impl Iterator<Item = &ManifestEntry> {
        self.entries().filter(|entry| {
            entry.origin() == Origin::Tracked && entry.kind() != ChangeKind::Deleted
        })
    }

    /// Tracked deletions, by path.
    pub fn deletions(&self) -> impl Iterator<Item = &ManifestEntry> {
        self.entries()
            .filter(|entry| entry.kind() == ChangeKind::Deleted)
    }

    /// The untracked files the user selected, by path.
    pub fn selected_untracked(&self) -> impl Iterator<Item = &ManifestEntry> {
        self.entries()
            .filter(|entry| entry.origin() == Origin::SelectedUntracked)
    }

    /// Every path left out, by path.
    #[must_use]
    pub fn exclusions(&self) -> &[Exclusion] {
        &self.exclusions
    }

    /// Every path that blocks, by path.
    #[must_use]
    pub fn path_blocks(&self) -> &[PathBlock] {
        &self.path_blocks
    }

    /// Every repository-wide block.
    #[must_use]
    pub fn repository_blocks(&self) -> &[RepositoryBlock] {
        &self.repository_blocks
    }

    /// Whether any block remains.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        !self.path_blocks.is_empty() || !self.repository_blocks.is_empty()
    }

    /// The binding this candidate would be approved under, blocked or not,
    /// so a rebuilt candidate can be checked for drift; `None` without a
    /// candidate.
    #[must_use]
    pub fn binding(&self) -> Option<ApprovalBinding> {
        self.candidate.as_ref().map(|(manifest, digest)| {
            ApprovalBinding::new(
                self.handoff.clone(),
                manifest.base().clone(),
                manifest.tree().clone(),
                *digest,
            )
        })
    }

    /// Approve the candidate: only with zero blocks (S4).
    ///
    /// # Errors
    ///
    /// [`NotApprovable::Blocked`] while any block remains, else
    /// [`NotApprovable::NoCandidate`] without a candidate.
    pub fn approve(&self) -> Result<ApprovalBinding, NotApprovable> {
        if self.is_blocked() {
            return Err(NotApprovable::Blocked {
                paths: self.path_blocks.len(),
                repository: self.repository_blocks.len(),
            });
        }
        self.binding().ok_or(NotApprovable::NoCandidate)
    }
}

/// What an approval binds (S2, target architecture § Preconditions and
/// preview, step 6): the handoff id, the base commit, the candidate tree
/// and the manifest digest. Publication commits exactly this tree; a
/// rebuilt candidate whose binding differs needs a new approval.
///
/// The binding is local: the envelope never carries approvals
/// (HTP-001-R18).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ApprovalBinding {
    handoff: HandoffId,
    base: GitObjectId,
    tree: GitObjectId,
    manifest: ManifestDigest,
}

/// One part of an [`ApprovalBinding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingPart {
    /// The handoff id.
    Handoff,
    /// The base commit.
    Base,
    /// The candidate tree.
    Tree,
    /// The manifest digest.
    Manifest,
}

/// The parts of a rebuilt candidate's binding that differ from the
/// approved one, in [`BindingPart`] order; never empty.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the candidate changed after approval; it needs a new preview and approval")]
pub struct Drift {
    changed: Vec<BindingPart>,
}

impl Drift {
    /// The parts that differ.
    #[must_use]
    pub fn changed(&self) -> &[BindingPart] {
        &self.changed
    }
}

impl ApprovalBinding {
    /// A binding.
    #[must_use]
    pub const fn new(
        handoff: HandoffId,
        base: GitObjectId,
        tree: GitObjectId,
        manifest: ManifestDigest,
    ) -> Self {
        Self {
            handoff,
            base,
            tree,
            manifest,
        }
    }

    /// The handoff id.
    #[must_use]
    pub const fn handoff(&self) -> &HandoffId {
        &self.handoff
    }

    /// The base commit.
    #[must_use]
    pub const fn base(&self) -> &GitObjectId {
        &self.base
    }

    /// The candidate tree.
    #[must_use]
    pub const fn tree(&self) -> &GitObjectId {
        &self.tree
    }

    /// The manifest digest.
    #[must_use]
    pub const fn manifest(&self) -> &ManifestDigest {
        &self.manifest
    }

    /// Check a rebuilt candidate's binding against this approved one.
    ///
    /// # Errors
    ///
    /// [`Drift`] naming every part that differs.
    pub fn check(&self, rebuilt: &Self) -> Result<(), Drift> {
        let changed: Vec<BindingPart> = [
            (BindingPart::Handoff, self.handoff != rebuilt.handoff),
            (BindingPart::Base, self.base != rebuilt.base),
            (BindingPart::Tree, self.tree != rebuilt.tree),
            (BindingPart::Manifest, self.manifest != rebuilt.manifest),
        ]
        .into_iter()
        .filter_map(|(part, differs)| differs.then_some(part))
        .collect();
        if changed.is_empty() {
            Ok(())
        } else {
            Err(Drift { changed })
        }
    }
}
