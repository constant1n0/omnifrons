//! The workspace inventory port for the same-device switch
//! (target-architecture.md § Model and harness switching, step 5: the new
//! harness "independently validates the referenced workspace state").
//!
//! A switch takes one [`Inventory`] after it stops the outgoing run and
//! another before the restart; `Inventory::compare` says whether the
//! workspace is still what the checkpoint recorded. This module holds the
//! port and the rules every implementation shares, so a fake and the real
//! filesystem walk cannot drift.
//!
//! # What is not workspace state
//!
//! Three subtrees are left out, each by the product's own rule and never
//! by an ignore file ([`is_excluded`]):
//!
//! - **`.omnifrons/` at the top level** ([`PRODUCT_DIR`]): Omnifrons's
//!   own project files -- the catalog, the asset policy, and the default
//!   outbox ([`omnifrons_domain::outbox::DEFAULT_OUTBOX_PATH`]). The
//!   VP-S29 plan names them as what "may change" across a run
//!   (desktop-stack-verification-plan.md, VP-S29: "`.omnifrons/` and the
//!   outbox may change"), and the switch's own post-run steps write there.
//! - **`.git` at the top level** ([`GIT_DIR`]): the Git plane, which a
//!   same-device switch does not transfer (handoff-transaction-protocol.md
//!   § Document authority: "the memory and Git planes are not
//!   transferred"). Git rewrites its own index on
//!   a mere `git status`, so including it would report a change no file of
//!   the workspace made. Only the top level: a `.git` below it is workspace
//!   content like any other.
//!
//! Both top-level names are excluded whatever the entry is, so a linked
//! worktree's `.git` file, Git's pointer to its metadata, is left out too.
//! - **The declared outbox** when the project declares one outside
//!   `.omnifrons/` (HAP-001-R8): the run's output, ingested by publication
//!   and referenced from the checkpoint as artifacts, not as workspace
//!   files. The subtree rule is `crate::wrong_root::is_excluded`'s, reused
//!   so the two walks agree on what the outbox is: a `./` in the
//!   declaration counts for nothing, and an outbox declared as the project
//!   root (`.`) holds the whole workspace, which then has no workspace
//!   state at all. Such an inventory is taken without a walk
//!   (`crate::wrong_root::holds_every_path`): it is complete and empty,
//!   whatever names the root holds.
//!
//! The product work area never needs a rule: HAP-001-R7 already keeps it
//! outside every registered workspace root (`crate::work_area`).
//!
//! # Incomplete, not an error
//!
//! Only a root that cannot be read at all is an error. Anything the walk
//! cannot see -- an unreadable file or directory, a name that is not UTF-8
//! or that [`RootRelativePath`] refuses, a bound reached -- makes the
//! inventory incomplete, and an incomplete inventory proves nothing:
//! `Inventory::compare` answers `Consistency::Unproven`, and the switch is
//! `uncertain`.
//!
//! An implementation that knows why reports the first gap it met
//! (`Inventory::incomplete`), so the switch can name the cause; the
//! checkpoint never stores it. A name that is not UTF-8 or that
//! [`RootRelativePath`] refuses is never carried in it: the gap names the
//! name's directory instead.
//!
//! [`RootRelativePath`]: omnifrons_domain::switch_checkpoint::RootRelativePath

use std::path::{Component, Path};

use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_domain::switch_checkpoint::{INVENTORY_MAX_ENTRIES, Inventory, InventoryError};

use crate::content_hasher::ContentHasher;
use crate::harness_adapter::WorkspaceRoot;

use crate::wrong_root::GIT_DIR;

/// Omnifrons's own directory at the top of a project.
pub const PRODUCT_DIR: &str = ".omnifrons";

/// The most bytes one inventory hashes, across every file: 512 MiB.
pub const INVENTORY_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// The most names one inventory examines, of any kind: directories,
/// excluded names and skipped special files as much as recorded entries.
/// [`INVENTORY_MAX_ENTRIES`] counts entries only, so without this bound a
/// tree of empty directories, or a directory of FIFOs, would walk without
/// limit while the entry cap never fired.
pub const INVENTORY_MAX_EXAMINED: usize = 4 * INVENTORY_MAX_ENTRIES;

/// What a symlink entry's digest hashes before the link's target bytes: a
/// link is recorded, never followed, and its digest changes exactly when
/// its target text does.
pub const LINK_DIGEST_PREFIX: &[u8] = b"symlink:";

/// The three bounds one walk keeps. Reaching any of them stops the walk
/// and marks the inventory incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryBounds {
    /// The most entries recorded. Values above [`INVENTORY_MAX_ENTRIES`]
    /// act as that cap, which `Inventory::new` enforces.
    pub max_entries: usize,
    /// The most bytes hashed, across every file.
    pub max_bytes: u64,
    /// The most names examined, of any kind.
    pub max_examined: usize,
}

impl InventoryBounds {
    /// The product's bounds: [`INVENTORY_MAX_ENTRIES`],
    /// [`INVENTORY_MAX_BYTES`] and [`INVENTORY_MAX_EXAMINED`].
    pub const DEFAULT: Self = Self {
        max_entries: INVENTORY_MAX_ENTRIES,
        max_bytes: INVENTORY_MAX_BYTES,
        max_examined: INVENTORY_MAX_EXAMINED,
    };

    /// The entry cap a walk applies: [`Self::max_entries`], never above
    /// [`INVENTORY_MAX_ENTRIES`].
    #[must_use]
    pub fn entry_cap(&self) -> usize {
        self.max_entries.min(INVENTORY_MAX_ENTRIES)
    }
}

impl Default for InventoryBounds {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Why no inventory could be taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceInventoryError {
    /// The workspace root itself could not be listed.
    #[error("the workspace root could not be read")]
    RootUnreadable,
    /// The walk's entries did not form an inventory.
    #[error("the inventory was refused: {0}")]
    Invalid(InventoryError),
}

/// A bounded inventory of a workspace's files.
pub trait WorkspaceInventory {
    /// Every file and link below `root`, minus the excluded subtrees,
    /// within the bounds the implementation keeps.
    ///
    /// # Errors
    ///
    /// [`WorkspaceInventoryError::RootUnreadable`] when the root cannot be
    /// listed. A file or directory below it that cannot be read is not an
    /// error: it makes the inventory incomplete.
    fn take(&self, root: &WorkspaceRoot) -> Result<Inventory, WorkspaceInventoryError>;
}

/// Whether the root-relative `relative` lies in a subtree that is not
/// workspace state: below the top-level [`PRODUCT_DIR`] or [`GIT_DIR`], or
/// below the declared `outbox`. See this module's documentation for why.
#[must_use]
pub fn is_excluded(relative: &Path, outbox: &OutboxPath) -> bool {
    let top = match relative.components().next() {
        Some(Component::Normal(name)) => Some(name),
        _ => None,
    };
    top.is_some_and(|name| name == PRODUCT_DIR || name == GIT_DIR)
        || crate::wrong_root::is_excluded(relative, outbox)
}

/// The digest a link entry records for a link whose target is `target`:
/// `sha256(LINK_DIGEST_PREFIX ‖ target)`.
#[must_use]
pub fn link_entry_digest(hasher: &dyn ContentHasher, target: &[u8]) -> Sha256Digest {
    let mut preimage = LINK_DIGEST_PREFIX.to_vec();
    preimage.extend_from_slice(target);
    hasher.sha256(&preimage)
}
