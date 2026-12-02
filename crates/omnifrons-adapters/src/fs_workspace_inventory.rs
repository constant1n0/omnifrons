//! `FsWorkspaceInventory`: the real, filesystem-backed
//! `omnifrons_app::workspace_inventory::WorkspaceInventory` (checkpoint-
//! and-restart switching), the bounded walk a same-device switch takes
//! after it stops the outgoing run and again before the restart. See
//! `omnifrons_app::workspace_inventory` for the rules every
//! implementation keeps: what is excluded and why, and why a gap makes
//! the inventory incomplete rather than failing it.
//!
//! **Plain `std::fs`, like `crate::fs_definition_tree`.** The question is
//! the one that walk asks -- what does this tree say now -- asked twice
//! while no harness runs, because the switch proves quiescence and
//! shutdown before it trusts either inventory. So the walk lists and
//! classifies by path, never following a link at the final component
//! (`DirEntry::file_type` does not traverse one), rather than carrying
//! `crate::fs_wrong_root_scanner`'s handle-relative descent, which polices
//! a producer that may still be writing.
//!
//! **One hardening it does keep: the open.** A regular file is opened the
//! way `crate::fs_candidate_prober::open_entry` opens an outbox entry --
//! `O_NOFOLLOW | O_NONBLOCK` on unix, `FILE_FLAG_OPEN_REPARSE_POINT` on
//! Windows -- and the handle's own metadata must still say "regular file".
//! A name swapped for a link between the listing and the open is refused
//! instead of read through, and one swapped for a FIFO cannot block the
//! walk. Either makes the inventory incomplete.
//!
//! **Links are recorded, never followed.** A symbolic link (on Windows,
//! any name-surrogate reparse point, junctions included, which is what
//! `std` reports as a link there) is one entry: size 0, digest
//! `omnifrons_app::workspace_inventory::link_entry_digest` of its target's
//! bytes (`OsStr::as_encoded_bytes`: the raw bytes on unix). Nothing below
//! a link to a directory is listed, wherever it points. Every other
//! non-regular file -- a FIFO, a socket, a device -- is skipped without
//! being opened, and leaves the inventory complete.
//!
//! **Bounded three ways, and never by the call stack.** The walk is
//! iterative: pending directories wait on a list, so a deep tree cannot
//! exhaust the stack, and at most one directory listing and one file are
//! open at a time. It stops, incomplete, when one more entry would pass the
//! entry cap, when one more file would pass the byte budget, or when one
//! more name would pass the examined bound
//! (`omnifrons_app::workspace_inventory::InventoryBounds`). A file is read
//! through `Read::take` one byte past what the budget has left, so a file
//! that grows while it is hashed still cannot carry the total past it.
//!
//! **In name order, whatever order the platform lists in.** A directory's
//! listing is read before any of its names is visited, then visited in
//! name order: by the name's bytes, which for a UTF-8 name is the order
//! `Inventory` sorts its paths in. Its subdirectories are listed in name
//! order too, each walked whole before the next. So the entries a stopping
//! bound keeps, and the first gap, do not depend on `read_dir` order. Every
//! name read counts toward the examined bound, so a listing is read at most
//! one name past what the bound has left, and one with more names than
//! that stops the walk before any of them is visited: which of them the
//! platform listed first must not decide what is kept.
//!
//! **What is incomplete and what is an error.** The root's own listing
//! failing is `WorkspaceInventoryError::RootUnreadable`. Below it, an entry
//! the walk cannot list, classify, open or read, and a name that is not
//! UTF-8 or that `RootRelativePath` refuses (a backslash, a control
//! character), each make the inventory incomplete and the walk goes on
//! with the next name; a refused directory name skips its whole subtree,
//! since nothing below it could be named either.
//!
//! **The first gap is reported.** The inventory carries the first gap the
//! walk met as an `InventoryGap`: its kind, and the root-relative path of
//! the entry or directory concerned where it has one. A name that is not
//! UTF-8 or that `RootRelativePath` refuses is never carried: the gap names
//! its directory instead. The checkpoint never stores the gap.

use std::ffi::{OsStr, OsString};
use std::fs::{DirEntry, File, ReadDir};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::content_hasher::ContentHasher as _;
use omnifrons_app::workspace_inventory::{
    InventoryBounds, WorkspaceInventory, WorkspaceInventoryError, is_excluded, link_entry_digest,
};
use omnifrons_app::wrong_root::holds_every_path;
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_domain::switch_checkpoint::{
    Inventory, InventoryEntry, InventoryGap, InventoryGapKind, RootRelativePath,
};

use crate::sha2_hasher::Sha2Hasher;

/// The real, OS-backed [`WorkspaceInventory`].
///
/// Carries the project's declared outbox, whose subtree it excludes, and
/// the bounds it keeps. Stateless otherwise: every [`WorkspaceInventory::take`]
/// walks the tree afresh.
#[derive(Debug, Clone)]
pub struct FsWorkspaceInventory {
    outbox: OutboxPath,
    bounds: InventoryBounds,
    hasher: Sha2Hasher,
}

impl FsWorkspaceInventory {
    /// An inventory that excludes `outbox` -- the project's declared
    /// outbox, [`OutboxPath::default_path`] when it declares none -- and
    /// keeps [`InventoryBounds::DEFAULT`].
    #[must_use]
    pub fn new(outbox: OutboxPath) -> Self {
        Self::with_bounds(outbox, InventoryBounds::DEFAULT)
    }

    /// An inventory that excludes `outbox` and keeps `bounds`.
    #[must_use]
    pub fn with_bounds(outbox: OutboxPath, bounds: InventoryBounds) -> Self {
        Self {
            outbox,
            bounds,
            hasher: Sha2Hasher::new(),
        }
    }
}

impl WorkspaceInventory for FsWorkspaceInventory {
    fn take(&self, root: &WorkspaceRoot) -> Result<Inventory, WorkspaceInventoryError> {
        let listing =
            std::fs::read_dir(root.path()).map_err(|_| WorkspaceInventoryError::RootUnreadable)?;
        // The root is the outbox: there is no workspace state, and nothing
        // below it is read that could leave the inventory incomplete.
        if holds_every_path(&self.outbox) {
            return Inventory::new(Vec::new(), true).map_err(WorkspaceInventoryError::Invalid);
        }
        let mut walk = Walk::new(self);
        let mut current = Some((listing, None));
        while let Some((listing, directory)) = current.take() {
            if walk.visit_listing(listing, directory.as_ref()) == Step::Stop {
                break;
            }
            current = walk.next_listing();
        }
        match walk.gap {
            None => Inventory::new(walk.entries, true),
            Some(gap) => Inventory::incomplete(walk.entries, gap),
        }
        .map_err(WorkspaceInventoryError::Invalid)
    }
}

/// Whether the walk goes on after one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Continue,
    /// A bound was reached: the inventory is incomplete and nothing more
    /// is examined.
    Stop,
}

/// One walk's running state.
struct Walk<'a> {
    inventory: &'a FsWorkspaceInventory,
    entries: Vec<InventoryEntry>,
    /// Directories still to list: their path and their root-relative name.
    /// A stack, the next to list last.
    pending: Vec<(PathBuf, RootRelativePath)>,
    examined: usize,
    hashed: u64,
    /// The first gap met; the inventory is complete while there is none.
    gap: Option<InventoryGap>,
}

impl<'a> Walk<'a> {
    const fn new(inventory: &'a FsWorkspaceInventory) -> Self {
        Self {
            inventory,
            entries: Vec::new(),
            pending: Vec::new(),
            examined: 0,
            hashed: 0,
            gap: None,
        }
    }

    /// Record the first gap: the gap of `kind` at `path`, unless the walk
    /// already met one.
    fn note(&mut self, kind: InventoryGapKind, path: Option<&RootRelativePath>) {
        if self.gap.is_none() {
            self.gap = Some(InventoryGap {
                kind,
                path: path.cloned(),
            });
        }
    }

    /// Record a gap the walk goes on past.
    fn gap(&mut self, kind: InventoryGapKind, path: Option<&RootRelativePath>) -> Step {
        self.note(kind, path);
        Step::Continue
    }

    /// Record a bound reached, which ends the walk.
    fn stop(&mut self, kind: InventoryGapKind) -> Step {
        self.note(kind, None);
        Step::Stop
    }

    /// The next pending directory's listing; one that cannot be listed is a
    /// gap, and the walk moves on to the one after it.
    fn next_listing(&mut self) -> Option<(ReadDir, Option<RootRelativePath>)> {
        while let Some((path, relative)) = self.pending.pop() {
            match std::fs::read_dir(&path) {
                Ok(listing) => return Some((listing, Some(relative))),
                Err(_) => {
                    self.gap(InventoryGapKind::DirectoryUnreadable, Some(&relative));
                }
            }
        }
        None
    }

    /// Read `listing`, the names of `directory` (`None` for the root), and
    /// examine them in name order, then queue its subdirectories so they
    /// are listed in name order too.
    ///
    /// Each name read counts toward the examined bound before any is
    /// examined, so the listing is read at most one name past what the
    /// bound has left; that name stops the walk before any name of this
    /// listing is examined. A listing that fails partway is a gap of its
    /// directory, noted as the failure is read (so before a bound the same
    /// listing reaches, and before its names are examined), and the names
    /// it did give are still examined.
    fn visit_listing(&mut self, listing: ReadDir, directory: Option<&RootRelativePath>) -> Step {
        let entries = match self.read_listing(listing, directory) {
            Ok(entries) => entries,
            Err(stop) => return stop,
        };
        let mut names: Vec<(OsString, DirEntry)> = entries
            .into_iter()
            .map(|entry| (entry.file_name(), entry))
            .collect();
        // One directory never lists a name twice, so no two names tie.
        names.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        let queued = self.pending.len();
        for (name, entry) in &names {
            if self.visit(name, entry, directory) == Step::Stop {
                return Step::Stop;
            }
        }
        // Pushed in name order; the stack pops the last pushed first.
        self.pending[queued..].reverse();
        Step::Continue
    }

    /// Read `items`, the listing of `directory`, at most one item past
    /// what the examined bound has left, each counting toward the bound.
    /// An item that fails is a gap of `directory`. `Err` is the stop when
    /// the listing passes the bound; otherwise the entries read.
    fn read_listing<T>(
        &mut self,
        items: impl Iterator<Item = std::io::Result<T>>,
        directory: Option<&RootRelativePath>,
    ) -> Result<Vec<T>, Step> {
        let left = self
            .inventory
            .bounds
            .max_examined
            .saturating_sub(self.examined);
        let mut entries = Vec::new();
        for item in items.take(left.saturating_add(1)) {
            self.examined = self.examined.saturating_add(1);
            if self.examined > self.inventory.bounds.max_examined {
                return Err(self.stop(InventoryGapKind::ExaminedBoundReached));
            }
            match item {
                Ok(entry) => entries.push(entry),
                // Noted as it is read, so a bound the same listing reaches
                // later does not take its place as the first gap.
                Err(_) => self.note(InventoryGapKind::DirectoryUnreadable, directory),
            }
        }
        Ok(entries)
    }

    /// Examine one listed name below `directory` (`None` for the root).
    fn visit(
        &mut self,
        name: &OsStr,
        entry: &DirEntry,
        directory: Option<&RootRelativePath>,
    ) -> Step {
        let Some(name) = name.to_str() else {
            return self.gap(InventoryGapKind::NameNotUtf8, directory);
        };
        let relative = match directory {
            None => name.to_owned(),
            Some(parent) => format!("{parent}/{name}"),
        };
        if is_excluded(Path::new(&relative), &self.inventory.outbox) {
            return Step::Continue;
        }
        let Ok(path) = RootRelativePath::new(relative) else {
            return self.gap(InventoryGapKind::NameRefused, directory);
        };
        let Ok(file_type) = entry.file_type() else {
            return self.gap(InventoryGapKind::EntryUnreadable, Some(&path));
        };
        if file_type.is_symlink() {
            self.record_link(&entry.path(), path)
        } else if file_type.is_dir() {
            self.pending.push((entry.path(), path));
            Step::Continue
        } else if file_type.is_file() {
            self.record_file(&entry.path(), path)
        } else {
            // A FIFO, a socket, a device: not workspace content, and never
            // opened.
            Step::Continue
        }
    }

    /// Record the link at `absolute` by its target's bytes.
    fn record_link(&mut self, absolute: &Path, path: RootRelativePath) -> Step {
        if self.entries.len() >= self.inventory.bounds.entry_cap() {
            return self.stop(InventoryGapKind::EntryCapReached);
        }
        let Ok(target) = std::fs::read_link(absolute) else {
            return self.gap(InventoryGapKind::EntryUnreadable, Some(&path));
        };
        let digest = link_entry_digest(
            &self.inventory.hasher,
            target.as_os_str().as_encoded_bytes(),
        );
        self.entries.push(InventoryEntry {
            path,
            digest,
            size: 0,
        });
        Step::Continue
    }

    /// Record the regular file at `absolute` by its streamed SHA-256,
    /// within what the byte budget has left.
    fn record_file(&mut self, absolute: &Path, path: RootRelativePath) -> Step {
        if self.entries.len() >= self.inventory.bounds.entry_cap() {
            return self.stop(InventoryGapKind::EntryCapReached);
        }
        let Ok((mut file, length)) = open_regular_no_follow(absolute) else {
            return self.gap(InventoryGapKind::EntryUnreadable, Some(&path));
        };
        let left = self.inventory.bounds.max_bytes.saturating_sub(self.hashed);
        if length > left {
            return self.stop(InventoryGapKind::ByteBudgetReached);
        }
        let mut bounded = (&mut file).take(left.saturating_add(1));
        let Ok((digest, size)) = self.inventory.hasher.digest_reader(&mut bounded) else {
            return self.gap(InventoryGapKind::EntryUnreadable, Some(&path));
        };
        if size > left {
            return self.stop(InventoryGapKind::ByteBudgetReached);
        }
        self.hashed = self.hashed.saturating_add(size);
        self.entries.push(InventoryEntry { path, digest, size });
        Step::Continue
    }
}

/// Open the regular file at `path` without following a link at it and
/// without blocking, and confirm from the handle's own metadata that it is
/// still a regular file; return the handle and that metadata's length.
///
/// The flags are `crate::fs_candidate_prober::open_entry`'s, applied by
/// path: `O_NOFOLLOW | O_NONBLOCK` on unix (`std` adds `O_CLOEXEC`), and
/// `FILE_FLAG_OPEN_REPARSE_POINT` on Windows, which opens a reparse point
/// at the final component as itself so the metadata check refuses it.
fn open_regular_no_follow(path: &Path) -> std::io::Result<(File, u64)> {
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
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    Ok((file, metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing item that fails before the listing reaches the examined
    /// bound is the walk's first gap, as it was when items were examined
    /// as they were read: the bound's stop does not hide it.
    #[test]
    fn a_failed_item_before_the_examined_bound_is_the_first_gap() {
        let inventory = FsWorkspaceInventory::with_bounds(
            OutboxPath::default_path(),
            InventoryBounds {
                max_examined: 2,
                ..InventoryBounds::DEFAULT
            },
        );
        let mut walk = Walk::new(&inventory);
        let directory = RootRelativePath::new("sub").expect("a valid path");
        let items = vec![
            Err(std::io::Error::from(std::io::ErrorKind::Other)),
            Ok("a"),
            Ok("b"),
        ];
        let read = walk.read_listing(items.into_iter(), Some(&directory));
        assert_eq!(read, Err(Step::Stop), "the third item passes the bound");
        assert_eq!(
            walk.gap,
            Some(InventoryGap {
                kind: InventoryGapKind::DirectoryUnreadable,
                path: Some(directory),
            })
        );
    }

    /// A failed item within the bound is still a gap of its directory, and
    /// the entries it did give are read.
    #[test]
    fn a_failed_item_within_the_bound_is_a_gap_and_the_rest_is_read() {
        let inventory = FsWorkspaceInventory::new(OutboxPath::default_path());
        let mut walk = Walk::new(&inventory);
        let items = vec![
            Ok("a"),
            Err(std::io::Error::from(std::io::ErrorKind::Other)),
            Ok("b"),
        ];
        let read = walk.read_listing(items.into_iter(), None);
        assert_eq!(read, Ok(vec!["a", "b"]));
        assert_eq!(
            walk.gap,
            Some(InventoryGap {
                kind: InventoryGapKind::DirectoryUnreadable,
                path: None,
            })
        );
        assert_eq!(walk.examined, 3);
    }
}
