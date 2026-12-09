//! `FsVaultInventory`: the real, filesystem-backed
//! `omnifrons_app::vault::VaultInventoryPort` (ADR-0003, S4, S5).
//!
//! **What it lists.** Files named `*.md` or `*.markdown` (the extension in
//! any case) below the vault root, and nothing else. `.git` (any case,
//! which is also what `RepoPath` refuses) and `.obsidian` are never
//! entered, at any depth.
//!
//! **Links.** A symbolic link is neither followed nor listed, whatever it
//! points at: a link to a note is not a note of this vault, and a link to a
//! directory is not descended. Each file is opened `O_NOFOLLOW |
//! O_NONBLOCK` on unix (`FILE_FLAG_OPEN_REPARSE_POINT` on Windows) and the
//! handle's own metadata must still say "regular file", so a name swapped
//! for a link or a FIFO between the listing and the open cannot redirect or
//! stall the walk. The walk lists each directory by path, not relative to a
//! held handle as `FsWrongRootScanner` does: a same-user process that swaps
//! a directory for a link mid-walk can make the walk list a directory
//! outside the vault, which can only add or hide diagnostics. That is the
//! same residual `FsWorkspaceInventory` discloses, and it is accepted here
//! for a read-only, content-free check.
//!
//! **Ignore rules (S5).** The vault's `.gitignore` is asked of Git, never
//! parsed here. When the vault root holds a `.git` entry, the adapter runs
//! the hardened `GitCli::ignored_untracked` (`git ls-files --others
//! --ignored --exclude-standard --directory`, hooks disabled) and skips
//! every path it reports as ignored: a wholly ignored directory is
//! not entered, an ignored file is not listed. That operation reads no
//! note's content and never writes the index, so asking for the rules
//! cannot hydrate a cloud-only note before it is classified (`git status`
//! hashes tracked files whose stat data changed). A tracked note is never
//! ignored, as in Git. If Git is not available or fails for a Git
//! repository, the listing fails with `IgnoreRulesUnavailable` rather than
//! guess which notes count. When the vault root holds no `.git` entry, no
//! ignore rule is applied, and a `.gitignore` there is not read.
//!
//! **Classification.** A note that cannot be opened for reading is
//! `Unreadable`. A note whose allocated bytes (`st_blocks * 512`, unix
//! only) are below its size, and whose size is above zero, is `CloudOnly`
//! (S4): the shape placeholder mounts (rclone, sync clients) give a file
//! they have not hydrated. An empty note is `Local`. The content is never
//! read; opening is the readability probe. Where the platform exposes no
//! allocated size (non-unix), a readable note is `Local`, so cloud-only
//! detection is unavailable there. On a filesystem that compresses data
//! transparently, `st_blocks` can sit below the size for a fully local
//! note; S4 accepts that rule as stated.
//!
//! **Bounded.** The walk examines at most [`MAX_VAULT_ENTRIES`] names
//! (directories as much as files), in name order, then stops and reports
//! `Incomplete::EntryCapReached`. A directory that cannot be listed
//! reports `Incomplete::DirectoryUnreadable`; a Markdown file or a
//! directory whose name `RepoPath` refuses (not UTF-8, a backslash)
//! reports `Incomplete::UnrepresentableName`. A partial listing is
//! never reported as clean.

use std::collections::{BinaryHeap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};

use omnifrons_app::vault::{VaultInventoryError, VaultInventoryPort, VaultListing, VaultRoot};
use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::vault::{Incomplete, MarkdownEntry, MarkdownState};

use crate::git_cli::GitCli;

/// How many names one listing examines before it stops and says so.
pub const MAX_VAULT_ENTRIES: usize = 100_000;

/// The real, OS-backed [`VaultInventoryPort`].
#[derive(Debug)]
pub struct FsVaultInventory {
    git: Option<GitCli>,
    max_entries: usize,
}

impl FsVaultInventory {
    /// An inventory that asks `git` for the vault's ignore rules when the
    /// vault is a Git repository (`None`: such a vault cannot be listed),
    /// bounded at [`MAX_VAULT_ENTRIES`].
    #[must_use]
    pub const fn new(git: Option<GitCli>) -> Self {
        Self::with_max_entries(git, MAX_VAULT_ENTRIES)
    }

    /// As [`Self::new`], bounded at `max_entries` examined names.
    #[must_use]
    pub const fn with_max_entries(git: Option<GitCli>, max_entries: usize) -> Self {
        Self { git, max_entries }
    }

    /// The paths Git ignores in the repository at `root`, as it reports
    /// them: `/`-separated, a wholly ignored directory once with a
    /// trailing `/`. Empty when `root` has no `.git` entry; a `.git` entry
    /// that cannot be examined leaves the ignore rules unknown, never
    /// assumed absent.
    fn ignored_paths(&self, root: &Path) -> Result<HashSet<String>, VaultInventoryError> {
        match std::fs::symlink_metadata(root.join(".git")) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(HashSet::new());
            }
            Err(_) => return Err(VaultInventoryError::IgnoreRulesUnavailable),
        }
        let git = self
            .git
            .as_ref()
            .ok_or(VaultInventoryError::IgnoreRulesUnavailable)?;
        let ignored = git
            .ignored_untracked(root)
            .map_err(|_| VaultInventoryError::IgnoreRulesUnavailable)?;
        Ok(ignored
            .iter()
            .filter_map(|path| path.to_str().map(str::to_owned))
            .collect())
    }
}

impl VaultInventoryPort for FsVaultInventory {
    fn list(&self, root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
        let ignored = self.ignored_paths(root.path())?;
        let mut walk = Walk {
            ignored,
            entries: Vec::new(),
            incomplete: None,
            examined: 0,
            max_entries: self.max_entries,
        };
        let root_names =
            names_of(root.path(), walk.readable()).ok_or(VaultInventoryError::RootUnreadable)?;
        // Directories still to walk hold only their path: a directory's
        // names are read when it is reached, so at most one directory's
        // (bounded) names are held at a time.
        let mut pending: Vec<(PathBuf, String)> = Vec::new();
        let mut next = Some((root.path().to_path_buf(), String::new(), root_names));
        while let Some((dir, relative, names)) = next.take() {
            let mut subdirectories = Vec::new();
            for name in names {
                if walk.examined >= walk.max_entries {
                    walk.note(Incomplete::EntryCapReached);
                    pending.clear();
                    subdirectories.clear();
                    break;
                }
                walk.examined += 1;
                if let Some(subdirectory) = walk.visit(&dir, &relative, &name) {
                    subdirectories.push(subdirectory);
                }
            }
            // Pushed in name order; the stack pops the last pushed first,
            // so reverse to walk subdirectories in name order too.
            pending.extend(subdirectories.into_iter().rev());
            while let Some((path, relative)) = pending.pop() {
                if let Some(names) = names_of(&path, walk.readable()) {
                    next = Some((path, relative, names));
                    break;
                }
                walk.note(Incomplete::DirectoryUnreadable);
            }
        }
        Ok(VaultListing {
            entries: walk.entries,
            incomplete: walk.incomplete,
        })
    }
}

/// The first `limit` names in `dir` in name order, sorted; `None` when it
/// cannot be listed or a name cannot be read. Only the `limit` smallest
/// names are kept while the directory is read, so a huge directory is never
/// held whole in memory, and the walk passes one more than it can still
/// examine, so a directory cut short here always reaches the walk's bound.
fn names_of(dir: &Path, limit: usize) -> Option<Vec<OsString>> {
    let mut smallest = BinaryHeap::new();
    for entry in std::fs::read_dir(dir).ok()? {
        smallest.push(entry.ok()?.file_name());
        if smallest.len() > limit {
            smallest.pop();
        }
    }
    Some(smallest.into_sorted_vec())
}

/// One listing's running state.
struct Walk {
    ignored: HashSet<String>,
    entries: Vec<MarkdownEntry>,
    incomplete: Option<Incomplete>,
    examined: usize,
    max_entries: usize,
}

impl Walk {
    /// How many names to read from the next directory: one more than the
    /// walk can still examine, so a longer directory reaches the bound.
    fn readable(&self) -> usize {
        self.max_entries
            .saturating_sub(self.examined)
            .saturating_add(1)
    }

    /// Record why the listing may be partial; the first reason stays.
    fn note(&mut self, reason: Incomplete) {
        if self.incomplete.is_none() {
            self.incomplete = Some(reason);
        }
    }

    /// Examine one name of `dir` (vault-relative `relative`, empty for the
    /// root). A note is classified and recorded; a directory to descend is
    /// returned with its own relative path.
    fn visit(&mut self, dir: &Path, relative: &str, name: &OsString) -> Option<(PathBuf, String)> {
        let path = dir.join(name);
        // `symlink_metadata` never follows: a link is neither a file nor a
        // directory here, and is skipped. A name that vanished since the
        // listing is skipped too; any other failure (a directory that lists
        // but is not searchable, an I/O error from a placeholder mount) may
        // hide a note, so the listing is marked incomplete, never clean.
        let kind = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata.file_type(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => {
                self.note(Incomplete::DirectoryUnreadable);
                return None;
            }
        };
        if !kind.is_dir() && !kind.is_file() {
            return None;
        }
        if kind.is_dir() && is_skipped_directory(name) {
            return None;
        }
        let is_note = kind.is_file() && is_markdown_name(name);
        if !kind.is_dir() && !is_note {
            return None;
        }
        let Some(text) = name.to_str() else {
            self.note(Incomplete::UnrepresentableName);
            return None;
        };
        let relative = if relative.is_empty() {
            text.to_owned()
        } else {
            format!("{relative}/{text}")
        };
        let Ok(repo_path) = RepoPath::new(relative.as_str()) else {
            self.note(Incomplete::UnrepresentableName);
            return None;
        };
        if kind.is_dir() {
            if self.ignored.contains(&format!("{relative}/")) {
                return None;
            }
            return Some((path, relative));
        }
        if self.ignored.contains(&relative) {
            return None;
        }
        let state = classify(&path)?;
        self.entries.push(MarkdownEntry {
            path: repo_path,
            state,
        });
        None
    }
}

/// Directories that are never part of the vault's notes.
fn is_skipped_directory(name: &OsString) -> bool {
    name.to_str()
        .is_some_and(|text| text.eq_ignore_ascii_case(".git") || text == ".obsidian")
}

/// Whether `name` has a Markdown extension, in any case.
fn is_markdown_name(name: &OsString) -> bool {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}

/// The state of the regular file at `path`; `None` when it vanished
/// between the listing and the open.
fn classify(path: &Path) -> Option<MarkdownState> {
    let file = match open_regular_no_follow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(MarkdownState::Unreadable),
    };
    let Ok(metadata) = file.metadata() else {
        return Some(MarkdownState::Unreadable);
    };
    if !metadata.is_file() {
        // Swapped for something else after the listing: not a note.
        return None;
    }
    Some(if is_sparse(&metadata) {
        MarkdownState::CloudOnly
    } else {
        MarkdownState::Local
    })
}

/// Allocated bytes below a non-zero size (S4).
#[cfg(unix)]
fn is_sparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    // `st_blocks` counts 512-byte units whatever the filesystem block size.
    metadata.len() > 0 && metadata.blocks().saturating_mul(512) < metadata.len()
}

/// No allocated size is exposed here: a readable note is local.
#[cfg(not(unix))]
const fn is_sparse(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Open the file at `path` for reading without following a link at it and
/// without blocking on a FIFO.
fn open_regular_no_follow(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use nix::fcntl::OFlag;
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options
            .custom_flags(crate::fs_run_outbox_preparer::win_flags::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}
