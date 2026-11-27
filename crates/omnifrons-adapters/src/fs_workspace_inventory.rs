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
//! **What is incomplete and what is an error.** The root's own listing
//! failing is `WorkspaceInventoryError::RootUnreadable`. Below it, an entry
//! the walk cannot list, classify, open or read, and a name that is not
//! UTF-8 or that `RootRelativePath` refuses (a backslash, a control
//! character), each make the inventory incomplete and the walk goes on
//! with the next name; a refused directory name skips its whole subtree,
//! since nothing below it could be named either.

use std::fs::{DirEntry, File, ReadDir};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::content_hasher::ContentHasher as _;
use omnifrons_app::workspace_inventory::{
    InventoryBounds, WorkspaceInventory, WorkspaceInventoryError, is_excluded, link_entry_digest,
};
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_domain::switch_checkpoint::{Inventory, InventoryEntry, RootRelativePath};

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
        let mut walk = Walk::new(self);
        let mut current = Some((listing, String::new()));
        'walk: while let Some((listing, relative)) = current.take() {
            for item in listing {
                if walk.visit(item, &relative) == Step::Stop {
                    break 'walk;
                }
            }
            current = walk.next_listing();
        }
        Inventory::new(walk.entries, walk.complete).map_err(WorkspaceInventoryError::Invalid)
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
    /// Directories still to list: their path and their root-relative text.
    pending: Vec<(PathBuf, String)>,
    examined: usize,
    hashed: u64,
    complete: bool,
}

impl<'a> Walk<'a> {
    const fn new(inventory: &'a FsWorkspaceInventory) -> Self {
        Self {
            inventory,
            entries: Vec::new(),
            pending: Vec::new(),
            examined: 0,
            hashed: 0,
            complete: true,
        }
    }

    /// Record a gap the walk goes on past.
    fn gap(&mut self) -> Step {
        self.complete = false;
        Step::Continue
    }

    /// Record a bound reached, which ends the walk.
    fn stop(&mut self) -> Step {
        self.complete = false;
        Step::Stop
    }

    /// The next pending directory's listing; one that cannot be listed is a
    /// gap, and the walk moves on to the one after it.
    fn next_listing(&mut self) -> Option<(ReadDir, String)> {
        while let Some((path, relative)) = self.pending.pop() {
            match std::fs::read_dir(&path) {
                Ok(listing) => return Some((listing, relative)),
                Err(_) => {
                    self.gap();
                }
            }
        }
        None
    }

    /// Examine one listed name below the directory named `parent`
    /// (`""` for the root).
    fn visit(&mut self, item: std::io::Result<DirEntry>, parent: &str) -> Step {
        self.examined = self.examined.saturating_add(1);
        if self.examined > self.inventory.bounds.max_examined {
            return self.stop();
        }
        let Ok(entry) = item else {
            return self.gap();
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return self.gap();
        };
        let relative = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        if is_excluded(Path::new(&relative), &self.inventory.outbox) {
            return Step::Continue;
        }
        let Ok(path) = RootRelativePath::new(relative.as_str()) else {
            return self.gap();
        };
        let Ok(file_type) = entry.file_type() else {
            return self.gap();
        };
        if file_type.is_symlink() {
            self.record_link(&entry.path(), path)
        } else if file_type.is_dir() {
            self.pending.push((entry.path(), relative));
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
            return self.stop();
        }
        let Ok(target) = std::fs::read_link(absolute) else {
            return self.gap();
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
            return self.stop();
        }
        let Ok((mut file, length)) = open_regular_no_follow(absolute) else {
            return self.gap();
        };
        let left = self.inventory.bounds.max_bytes.saturating_sub(self.hashed);
        if length > left {
            return self.stop();
        }
        let mut bounded = (&mut file).take(left.saturating_add(1));
        let Ok((digest, size)) = self.inventory.hasher.digest_reader(&mut bounded) else {
            return self.gap();
        };
        if size > left {
            return self.stop();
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
