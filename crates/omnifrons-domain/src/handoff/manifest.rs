//! The handoff manifest (target architecture § Preconditions and preview,
//! step 4): the canonical per-file list of what the candidate tree changes
//! relative to the base commit, and the bytes the application hashes.
//!
//! The manifest names every changed path relative to the base: tracked
//! additions, modifications, type changes and deletions, and the
//! untracked files the user selected. Unchanged paths are covered by the
//! tree id. It holds no absolute path and no file content (HTP-001-R18):
//! every path is a [`RepoPath`], every content an object id and a size.
//!
//! # Canonical bytes
//!
//! The record framing of the switch checkpoint, `key=<byte length>:
//! <value>\n`: first `schema=omnifrons.handoff-manifest/<major>.<minor>`,
//! then `base`, `tree`, then one `entry` per path in ascending byte order
//! of the path:
//!
//! ```text
//! <kind> <origin> <mode> <object id> <size> <text|binary> <path>
//! deleted tracked <path>
//! ```
//!
//! The path is last, so it may hold spaces. A decoder rejects an unknown
//! major and keeps the fields it does not know, in order, after the
//! entries (versioning-and-compatibility.md: "Reject unknown major;
//! preserve unknown optional minor fields"), at most
//! [`Manifest::MAX_EXTRA_FIELDS`] of them. It reads at most
//! [`Manifest::MAX_RECORDS`] records and refuses a text holding more
//! before the excess is materialized, since the bytes may come from a
//! remote.

use std::fmt;

use crate::publication::is_bidi_control;
use crate::switch_checkpoint::{PathError, RootRelativePath};

use super::ids::GitObjectId;
use super::records::{self, FramingError};

/// A path in the repository: `/`-separated, relative to the worktree root,
/// normalized (no `.`, `..` or empty component, no backslash, no drive
/// prefix), with nothing a preview could render misleadingly (no control,
/// bidirectional or line-separator character) and no `.git` component in
/// any case, which Git itself never stores in a tree.
///
/// A file whose name cannot be one (not UTF-8, a backslash in a name
/// on Linux) is reported as
/// [`super::candidate::RepositoryBlock::UnrepresentablePaths`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepoPath(String);

/// Why a text is not a [`RepoPath`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RepoPathError {
    /// The root-relative shape is wrong.
    #[error("{0}")]
    Path(PathError),
    /// A bidirectional control or line separator would misrender.
    #[error("the path holds a bidirectional control or line separator")]
    Unsafe,
    /// A component is `.git`, in any case.
    #[error("the path has a .git component")]
    GitDirectory,
    /// The path exceeds [`RepoPath::MAX_BYTES`] bytes.
    #[error("the path exceeds 4096 bytes")]
    TooLong,
}

impl RepoPath {
    /// The longest path accepted, in bytes (Linux's `PATH_MAX`).
    pub const MAX_BYTES: usize = 4096;

    /// Validate `text` as a repository path.
    ///
    /// # Errors
    ///
    /// The [`RepoPathError`] naming the rule `text` breaks.
    pub fn new(text: impl Into<String>) -> Result<Self, RepoPathError> {
        let text = text.into();
        if text.len() > Self::MAX_BYTES {
            return Err(RepoPathError::TooLong);
        }
        let text = RootRelativePath::new(text)
            .map_err(RepoPathError::Path)?
            .as_str()
            .to_string();
        if text
            .chars()
            .any(|c| is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(RepoPathError::Unsafe);
        }
        if text
            .split('/')
            .any(|component| component.eq_ignore_ascii_case(".git"))
        {
            return Err(RepoPathError::GitDirectory);
        }
        Ok(Self(text))
    }

    /// The path text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where an entry's path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Tracked in the base commit or the index.
    Tracked,
    /// Untracked, and opted in by the user (S3).
    SelectedUntracked,
}

impl Origin {
    /// The token the manifest writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tracked => "tracked",
            Self::SelectedUntracked => "untracked",
        }
    }

    /// The origin `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        [Self::Tracked, Self::SelectedUntracked]
            .into_iter()
            .find(|origin| origin.as_str() == token)
    }
}

/// A tree entry's Git mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileMode {
    /// `100644`.
    Regular,
    /// `100755`.
    Executable,
    /// `120000`: the object holds the link target.
    Symlink,
    /// `160000`: a submodule pointer; the object is a commit.
    Gitlink,
}

impl FileMode {
    const ALL: [Self; 4] = [
        Self::Regular,
        Self::Executable,
        Self::Symlink,
        Self::Gitlink,
    ];

    /// The octal mode Git writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "100644",
            Self::Executable => "100755",
            Self::Symlink => "120000",
            Self::Gitlink => "160000",
        }
    }

    /// The mode `token` names, or `None` (a tree, `040000`, is no entry).
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == token)
    }
}

/// How a path differs between the base and the candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// Absent from the base.
    Added,
    /// Same type, other content or mode.
    Modified,
    /// Absent from the candidate.
    Deleted,
    /// Another type (a file became a link, for example).
    TypeChange,
}

impl ChangeKind {
    const ALL: [Self; 4] = [Self::Added, Self::Modified, Self::Deleted, Self::TypeChange];

    /// The token the manifest writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::TypeChange => "type-change",
        }
    }

    /// The kind `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == token)
    }
}

/// What the candidate holds at a path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Content {
    /// The entry's mode.
    pub mode: FileMode,
    /// The blob (or, for a [`FileMode::Gitlink`], the commit).
    pub object: GitObjectId,
    /// The blob's size in bytes.
    pub size: u64,
    /// Whether the content is binary (see [`super::credential_scan::scan_content`]).
    pub binary: bool,
}

/// A path's change, with the candidate's content unless it is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Change {
    /// Absent from the base.
    Added(Content),
    /// Same type, other content or mode.
    Modified(Content),
    /// Another type.
    TypeChange(Content),
    /// Absent from the candidate.
    Deleted,
}

impl Change {
    /// The change's kind.
    #[must_use]
    pub const fn kind(&self) -> ChangeKind {
        match self {
            Self::Added(_) => ChangeKind::Added,
            Self::Modified(_) => ChangeKind::Modified,
            Self::TypeChange(_) => ChangeKind::TypeChange,
            Self::Deleted => ChangeKind::Deleted,
        }
    }

    /// The candidate's content, `None` for a deletion.
    #[must_use]
    pub const fn content(&self) -> Option<&Content> {
        match self {
            Self::Added(content) | Self::Modified(content) | Self::TypeChange(content) => {
                Some(content)
            }
            Self::Deleted => None,
        }
    }
}

/// One manifest line: a path, where it came from, and its change.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestEntry {
    path: RepoPath,
    origin: Origin,
    change: Change,
}

impl ManifestEntry {
    /// An entry.
    ///
    /// # Errors
    ///
    /// [`ManifestError::UntrackedNotAdded`] when a selected untracked path
    /// is anything but an addition.
    pub fn new(path: RepoPath, origin: Origin, change: Change) -> Result<Self, ManifestError> {
        if origin == Origin::SelectedUntracked && change.kind() != ChangeKind::Added {
            return Err(ManifestError::UntrackedNotAdded);
        }
        Ok(Self {
            path,
            origin,
            change,
        })
    }

    /// The path.
    #[must_use]
    pub const fn path(&self) -> &RepoPath {
        &self.path
    }

    /// Where the path came from.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// The change.
    #[must_use]
    pub const fn change(&self) -> &Change {
        &self.change
    }

    /// The change's kind.
    #[must_use]
    pub const fn kind(&self) -> ChangeKind {
        self.change.kind()
    }

    /// The candidate's content, `None` for a deletion.
    #[must_use]
    pub const fn content(&self) -> Option<&Content> {
        self.change.content()
    }
}

/// Why entries do not make a manifest, or bytes do not decode to one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// A selected untracked path is not an addition.
    #[error("a selected untracked path can only be an addition")]
    UntrackedNotAdded,
    /// Two entries name the same path.
    #[error("the manifest names `{0}` twice")]
    DuplicatePath(RepoPath),
    /// The ids mix SHA-1 and SHA-256.
    #[error("the manifest mixes SHA-1 and SHA-256 object ids")]
    MixedObjectFormats,
    /// More than [`Manifest::MAX_ENTRIES`] entries.
    #[error("the manifest has more than 100000 entries")]
    TooManyEntries,
    /// More than [`Manifest::MAX_EXTRA_FIELDS`] records of a newer minor.
    #[error("the manifest has more than 64 fields of a newer minor")]
    TooManyExtraFields,
    /// The bytes are not UTF-8.
    #[error("the manifest is not UTF-8")]
    NotUtf8,
    /// The records are malformed.
    #[error("the manifest's framing is malformed: {0}")]
    Framing(FramingError),
    /// A required record is missing (`schema` must come first).
    #[error("the manifest lacks its `{0}` record")]
    MissingField(&'static str),
    /// A single-valued record appears twice.
    #[error("the manifest has two `{0}` records")]
    DuplicateField(&'static str),
    /// A record's value is malformed.
    #[error("the manifest's `{0}` record is malformed")]
    InvalidValue(&'static str),
    /// The entries are not in strictly ascending path order.
    #[error("the manifest's entries are not in ascending path order")]
    Unsorted,
    /// The records are not in canonical order (`schema`, `base`, `tree`,
    /// the entries, then a newer minor's records), so re-encoding them
    /// would not give the bytes that were hashed.
    #[error("the manifest's records are not in canonical order")]
    OutOfOrder,
    /// The schema's major version is not [`Manifest::MAJOR`].
    #[error("the manifest's schema major {0} is not supported")]
    UnsupportedMajor(u32),
    /// Validating the changes would read more than a receiver does: over
    /// [`Manifest::MAX_VALIDATED_FILES`] files or
    /// [`Manifest::MAX_VALIDATED_BYTES`] bytes ([`ValidationBudget`]).
    #[error("the handoff's changes exceed what a receiver validates (10000 files or 256 MiB)")]
    OverValidationBudget,
}

/// What a receiver may still read to validate a handoff's changes: every
/// added, modified or retyped file (not a deletion, not a submodule
/// pointer) is one blob read, at most [`Manifest::MAX_VALIDATED_FILES`] of
/// them and [`Manifest::MAX_VALIDATED_BYTES`] bytes in all, whatever the
/// remote sent, so one preview cannot be made to read without bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationBudget {
    files: usize,
    bytes: u64,
}

impl Default for ValidationBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl ValidationBudget {
    /// The whole budget.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            files: Manifest::MAX_VALIDATED_FILES,
            bytes: Manifest::MAX_VALIDATED_BYTES,
        }
    }

    /// Spend one file of `size` bytes, before reading it.
    ///
    /// # Errors
    ///
    /// [`ManifestError::OverValidationBudget`] once the files or the bytes
    /// run out; nothing is spent then.
    pub fn spend(&mut self, size: u64) -> Result<(), ManifestError> {
        if self.files == 0 || size > self.bytes {
            return Err(ManifestError::OverValidationBudget);
        }
        self.files -= 1;
        self.bytes -= size;
        Ok(())
    }

    /// The bytes left, the most the next read may return.
    #[must_use]
    pub const fn bytes_left(&self) -> u64 {
        self.bytes
    }
}

/// A candidate's manifest: the base commit, the candidate tree, and every
/// changed path, sorted by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    base: GitObjectId,
    tree: GitObjectId,
    entries: Vec<ManifestEntry>,
    minor: u32,
    extra: Vec<(String, String)>,
}

impl Manifest {
    /// The schema name in the first record.
    pub const SCHEMA_NAME: &'static str = "omnifrons.handoff-manifest";
    /// The schema major this build reads and writes.
    pub const MAJOR: u32 = 1;
    /// The schema minor this build writes.
    pub const MINOR: u32 = 0;
    /// The most entries a manifest holds.
    pub const MAX_ENTRIES: usize = 100_000;
    /// The most records of a newer minor a decoder keeps
    /// ([`Self::extra_fields`]).
    pub const MAX_EXTRA_FIELDS: usize = 64;
    /// The most records a decoder reads: `schema`, `base`, `tree`, the
    /// entries and a newer minor's records, each at its bound. A text
    /// holding more is refused before the excess is materialized.
    pub const MAX_RECORDS: usize = 3 + Self::MAX_ENTRIES + Self::MAX_EXTRA_FIELDS;
    /// The most files a receiver reads to validate one handoff
    /// ([`ValidationBudget`]).
    pub const MAX_VALIDATED_FILES: usize = 10_000;
    /// The most bytes those reads total: 256 MiB.
    pub const MAX_VALIDATED_BYTES: u64 = 256 * 1024 * 1024;

    /// Refuse a manifest whose changes a receiver would not validate: more
    /// files with content, or more bytes, than a [`ValidationBudget`].
    ///
    /// # Errors
    ///
    /// [`ManifestError::OverValidationBudget`].
    pub fn check_validation_budget(&self) -> Result<(), ManifestError> {
        let mut budget = ValidationBudget::new();
        for content in self.entries.iter().filter_map(ManifestEntry::content) {
            if content.mode != FileMode::Gitlink {
                budget.spend(content.size)?;
            }
        }
        Ok(())
    }

    /// The manifest of `entries`, in any order, at [`Self::MINOR`].
    ///
    /// # Errors
    ///
    /// [`ManifestError::TooManyEntries`], [`ManifestError::MixedObjectFormats`]
    /// when the tree or an entry's object is not in the base's format, or
    /// [`ManifestError::DuplicatePath`].
    pub fn new(
        base: GitObjectId,
        tree: GitObjectId,
        mut entries: Vec<ManifestEntry>,
    ) -> Result<Self, ManifestError> {
        if entries.len() > Self::MAX_ENTRIES {
            return Err(ManifestError::TooManyEntries);
        }
        let format = base.format();
        let mixed = tree.format() != format
            || entries
                .iter()
                .filter_map(ManifestEntry::content)
                .any(|content| content.object.format() != format);
        if mixed {
            return Err(ManifestError::MixedObjectFormats);
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        if let Some(pair) = entries.windows(2).find(|pair| pair[0].path == pair[1].path) {
            return Err(ManifestError::DuplicatePath(pair[0].path.clone()));
        }
        Ok(Self {
            base,
            tree,
            entries,
            minor: Self::MINOR,
            extra: Vec::new(),
        })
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

    /// The entries, in ascending path order.
    #[must_use]
    pub fn entries(&self) -> &[ManifestEntry] {
        &self.entries
    }

    /// The schema minor this manifest was written at.
    #[must_use]
    pub const fn minor(&self) -> u32 {
        self.minor
    }

    /// The fields a newer minor wrote that this build does not know, in
    /// order.
    #[must_use]
    pub fn extra_fields(&self) -> &[(String, String)] {
        &self.extra
    }

    /// The canonical bytes, which the application hashes with SHA-256 into
    /// the [`super::ids::ManifestDigest`]. Deterministic: equal manifests
    /// give equal bytes, whatever order their entries were given in.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        let schema = format!("{}/{}.{}", Self::SCHEMA_NAME, Self::MAJOR, self.minor);
        records::push(&mut out, "schema", &schema);
        records::push(&mut out, "base", self.base.as_str());
        records::push(&mut out, "tree", self.tree.as_str());
        for entry in &self.entries {
            records::push(&mut out, "entry", &encode_entry(entry));
        }
        for (key, value) in &self.extra {
            records::push(&mut out, key, value);
        }
        out.into_bytes()
    }

    /// Decode canonical bytes strictly.
    ///
    /// # Errors
    ///
    /// A [`ManifestError`] naming the first rule the bytes break: framing
    /// (more than [`Self::MAX_RECORDS`] records is
    /// [`FramingError::TooManyRecords`]), `schema` not first, an unknown
    /// major, a missing or repeated `base` or `tree`, a malformed value,
    /// entries out of order, more than [`Self::MAX_EXTRA_FIELDS`] records
    /// of a newer minor, records out of canonical order, or what
    /// [`Self::new`] refuses.
    pub fn decode(bytes: &[u8]) -> Result<Self, ManifestError> {
        let text = std::str::from_utf8(bytes).map_err(|_| ManifestError::NotUtf8)?;
        // Bounded while parsing: a remote's message may hold millions of
        // tiny records, and none past the bound is materialized.
        let all = records::parse(text, Self::MAX_RECORDS).map_err(ManifestError::Framing)?;
        let (schema, rest) = all
            .split_first()
            .filter(|(first, _)| first.key == "schema")
            .ok_or(ManifestError::MissingField("schema"))?;
        let (major, minor) = records::parse_schema(schema.value, Self::SCHEMA_NAME)
            .ok_or(ManifestError::InvalidValue("schema"))?;
        if major != Self::MAJOR {
            return Err(ManifestError::UnsupportedMajor(major));
        }
        let (mut base, mut tree) = (None, None);
        let mut entries: Vec<ManifestEntry> = Vec::new();
        let mut extra = Vec::new();
        for record in rest {
            let (slot, name) = match record.key {
                "schema" => return Err(ManifestError::DuplicateField("schema")),
                "base" => (&mut base, "base"),
                "tree" => (&mut tree, "tree"),
                "entry" => {
                    let entry = decode_entry(record.value)?;
                    if entries.last().is_some_and(|last| last.path >= entry.path) {
                        return Err(ManifestError::Unsorted);
                    }
                    entries.push(entry);
                    continue;
                }
                key => {
                    if extra.len() == Self::MAX_EXTRA_FIELDS {
                        return Err(ManifestError::TooManyExtraFields);
                    }
                    extra.push((key.to_string(), record.value.to_string()));
                    continue;
                }
            };
            if slot.is_some() {
                return Err(ManifestError::DuplicateField(name));
            }
            *slot = Some(
                GitObjectId::parse(record.value).map_err(|_| ManifestError::InvalidValue(name))?,
            );
        }
        let base = base.ok_or(ManifestError::MissingField("base"))?;
        let tree = tree.ok_or(ManifestError::MissingField("tree"))?;
        // `canonical_bytes` writes base, tree, the entries, then the newer
        // minor's records: any other order would re-encode to other bytes
        // than the ones hashed into the digest.
        let canonical = {
            let mut keys = rest.iter().map(|record| record.key);
            let mut extras_started = false;
            keys.next() == Some("base")
                && keys.next() == Some("tree")
                && keys.all(|key| {
                    if key == "entry" {
                        !extras_started
                    } else {
                        extras_started = true;
                        true
                    }
                })
        };
        if !canonical {
            return Err(ManifestError::OutOfOrder);
        }
        let mut manifest = Self::new(base, tree, entries)?;
        manifest.minor = minor;
        manifest.extra = extra;
        Ok(manifest)
    }
}

fn encode_entry(entry: &ManifestEntry) -> String {
    let kind = entry.kind().as_str();
    let origin = entry.origin.as_str();
    match entry.content() {
        None => format!("{kind} {origin} {}", entry.path),
        Some(content) => format!(
            "{kind} {origin} {} {} {} {} {}",
            content.mode.as_str(),
            content.object,
            content.size,
            if content.binary { "binary" } else { "text" },
            entry.path
        ),
    }
}

fn decode_entry(value: &str) -> Result<ManifestEntry, ManifestError> {
    let invalid = || ManifestError::InvalidValue("entry");
    let (kind, rest) = value.split_once(' ').ok_or_else(invalid)?;
    let kind = ChangeKind::parse(kind).ok_or_else(invalid)?;
    let (origin, rest) = rest.split_once(' ').ok_or_else(invalid)?;
    let origin = Origin::parse(origin).ok_or_else(invalid)?;
    let (change, path) = if kind == ChangeKind::Deleted {
        (Change::Deleted, rest)
    } else {
        let mut fields = rest.splitn(5, ' ');
        let mut next = || fields.next().ok_or_else(invalid);
        let mode = FileMode::parse(next()?).ok_or_else(invalid)?;
        let object = GitObjectId::parse(next()?).map_err(|_| invalid())?;
        let size = records::canonical_u64(next()?).ok_or_else(invalid)?;
        let binary = match next()? {
            "text" => false,
            "binary" => true,
            _ => return Err(invalid()),
        };
        let path = next()?;
        let content = Content {
            mode,
            object,
            size,
            binary,
        };
        let change = match kind {
            ChangeKind::Added => Change::Added(content),
            ChangeKind::Modified => Change::Modified(content),
            // `Deleted` took the other branch.
            ChangeKind::TypeChange | ChangeKind::Deleted => Change::TypeChange(content),
        };
        (change, path)
    };
    let path = RepoPath::new(path).map_err(|_| invalid())?;
    ManifestEntry::new(path, origin, change)
}
