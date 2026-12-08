//! Vault diagnostics (ADR-0003, target-architecture.md § Local Markdown and
//! tiered heavy assets, roadmap.md pre-alpha exit criterion): the pure rule
//! that decides whether the Markdown vault may be used.
//!
//! Markdown is always local and non-evictable (invariant 11). Startup
//! diagnostics therefore block when a Markdown note is unreadable or only a
//! cloud placeholder. This module holds no IO: an adapter lists the notes
//! and classifies each as a [`MarkdownState`]; [`evaluate`] turns that
//! listing into one [`VaultDiagnostic`].

use crate::handoff::manifest::RepoPath;

/// What an adapter found out about one Markdown note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarkdownState {
    /// Readable and fully present on this device. An empty note is local.
    Local,
    /// The note could not be opened for reading.
    Unreadable,
    /// The note is a placeholder: fewer blocks are allocated on disk than
    /// its size says it holds.
    CloudOnly,
}

/// One Markdown note of the vault and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownEntry {
    /// The note's path relative to the vault root.
    pub path: RepoPath,
    /// What the adapter found.
    pub state: MarkdownState,
}

/// Why a note blocks the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockReason {
    /// See [`MarkdownState::Unreadable`].
    Unreadable,
    /// See [`MarkdownState::CloudOnly`].
    CloudOnly,
}

/// A note that blocks the vault, and why.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockingEntry {
    /// The note's path relative to the vault root.
    pub path: RepoPath,
    /// Why it blocks.
    pub reason: BlockReason,
}

/// Why the listing the diagnostic rests on may be missing notes. A
/// diagnostic over a partial listing cannot honestly say `Clear`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Incomplete {
    /// The walk stopped at its entry bound.
    EntryCapReached,
    /// A directory could not be listed, or one of its entries could not be
    /// examined, so notes there are unseen.
    DirectoryUnreadable,
    /// A Markdown file's name cannot be carried as a vault path.
    UnrepresentableName,
}

/// Whether the vault may be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultDiagnostic {
    /// Every note is local and readable, and the listing is complete.
    Clear,
    /// The vault is blocked.
    Blocked {
        /// The notes that block, sorted by path then reason.
        entries: Vec<BlockingEntry>,
        /// Set when the listing may be missing notes.
        incomplete: Option<Incomplete>,
    },
}

impl VaultDiagnostic {
    /// Whether the vault may be used.
    #[must_use]
    pub const fn is_clear(&self) -> bool {
        matches!(self, Self::Clear)
    }
}

/// Decide whether the vault may be used, from its Markdown listing.
///
/// A note that is [`MarkdownState::Unreadable`] or
/// [`MarkdownState::CloudOnly`] blocks; so does a listing that is
/// `incomplete`. The blocking entries are sorted and de-duplicated, so the
/// result does not depend on the order the adapter listed in.
#[must_use]
pub fn evaluate(
    entries: impl IntoIterator<Item = MarkdownEntry>,
    incomplete: Option<Incomplete>,
) -> VaultDiagnostic {
    let mut blocking: Vec<BlockingEntry> = entries
        .into_iter()
        .filter_map(|entry| {
            let reason = match entry.state {
                MarkdownState::Local => return None,
                MarkdownState::Unreadable => BlockReason::Unreadable,
                MarkdownState::CloudOnly => BlockReason::CloudOnly,
            };
            Some(BlockingEntry {
                path: entry.path,
                reason,
            })
        })
        .collect();
    blocking.sort();
    blocking.dedup();
    if blocking.is_empty() && incomplete.is_none() {
        VaultDiagnostic::Clear
    } else {
        VaultDiagnostic::Blocked {
            entries: blocking,
            incomplete,
        }
    }
}
