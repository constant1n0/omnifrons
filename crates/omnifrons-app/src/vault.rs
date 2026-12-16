//! The Markdown vault, application side (ADR-0003; roadmap.md pre-alpha
//! exit criterion): where the vault may live, the port that lists its
//! notes, and the use case that turns that listing into a diagnostic.
//!
//! **Where the vault may live (S2).** One vault per user, chosen like a
//! workspace. Its canonical path must not be, or lie under, any registered
//! workspace root or the product work area. Two further refusals follow
//! from the same boundary and are applied here:
//!
//! - the vault may not **contain** the product work area: HAP-001-R7 puts
//!   the work area "outside every registered workspace root and the vault",
//!   so a vault above it would put recovery entries and the publication
//!   journal inside the vault;
//! - the vault may not **contain** a workspace root: workspaces and the
//!   vault are disjoint locations, and a workspace inside the vault would
//!   make its files part of the vault's Markdown inventory and its
//!   diagnostics. This one is a judgment from the shape of R7, not a
//!   quoted rule, and is the easiest to relax.

use std::path::{Path, PathBuf};

use omnifrons_domain::vault::{Incomplete, MarkdownEntry, VaultDiagnostic, evaluate};

use crate::WorkspaceRoot;

/// Why a directory cannot be the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultRootError {
    /// The path could not be canonicalized or is not a directory.
    #[error("the vault location could not be used")]
    Unusable,
    /// The vault is, or lies inside, a registered workspace root.
    #[error("the vault lies inside a registered workspace")]
    InsideWorkspace,
    /// The vault is, or lies inside, the product work area.
    #[error("the vault lies inside the product work area")]
    InsideWorkArea,
    /// A registered workspace root lies inside the vault.
    #[error("a registered workspace lies inside the vault")]
    ContainsWorkspace,
    /// The product work area lies inside the vault (HAP-001-R7).
    #[error("the product work area lies inside the vault")]
    ContainsWorkArea,
}

/// The canonical, validated vault directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRoot {
    path: PathBuf,
}

impl VaultRoot {
    /// Canonicalize `chosen`, confirm it is a directory, and refuse it when
    /// it overlaps a registered workspace root or the product work area in
    /// either direction (see the module documentation).
    ///
    /// `work_area` is the work area's configured path, compared by its
    /// projected canonical form (its nearest existing ancestor
    /// canonicalized, the rest appended): checking where the vault may live
    /// never creates the work area (HAP-001-R7), so it may not exist yet.
    /// A work area path that cannot be projected at all is
    /// [`VaultRootError::Unusable`]; callers that must tell the two apart
    /// check it first with `WorkAreaRoot::check_configured`.
    ///
    /// # Errors
    ///
    /// The [`VaultRootError`] naming the first refusal.
    pub fn new(
        chosen: &Path,
        workspaces: &[&WorkspaceRoot],
        work_area: &Path,
    ) -> Result<Self, VaultRootError> {
        let path = std::fs::canonicalize(chosen).map_err(|_| VaultRootError::Unusable)?;
        if !path.is_dir() {
            return Err(VaultRootError::Unusable);
        }
        let work_area = projected_canonical(work_area).ok_or(VaultRootError::Unusable)?;
        if workspaces
            .iter()
            .any(|workspace| path.starts_with(workspace.path()))
        {
            return Err(VaultRootError::InsideWorkspace);
        }
        if path.starts_with(&work_area) {
            return Err(VaultRootError::InsideWorkArea);
        }
        if workspaces
            .iter()
            .any(|workspace| workspace.path().starts_with(&path))
        {
            return Err(VaultRootError::ContainsWorkspace);
        }
        if work_area.starts_with(&path) {
            return Err(VaultRootError::ContainsWorkArea);
        }
        Ok(Self { path })
    }

    /// The canonical vault path. Device configuration only: never a record,
    /// event, or IPC payload value (HAP-001-R5).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Where `path` would canonicalize, whether or not it exists: its nearest
/// existing ancestor canonicalized, joined with the remaining components.
/// Creates nothing. `None` when no ancestor can be canonicalized.
fn projected_canonical(path: &Path) -> Option<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        remainder.push(existing.file_name()?.to_os_string());
        if !existing.pop() {
            return None;
        }
    }
    let mut canonical = std::fs::canonicalize(&existing).ok()?;
    canonical.extend(remainder.into_iter().rev());
    Some(canonical)
}

/// What a port found when it listed the vault.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultListing {
    /// Every Markdown note the walk reached, with its state.
    pub entries: Vec<MarkdownEntry>,
    /// Set when the walk may have missed notes.
    pub incomplete: Option<Incomplete>,
}

/// Why a vault could not be listed at all. Closed and exhaustive, never a
/// raw `io::Error` whose text can carry a device path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultInventoryError {
    /// The vault root could not be opened or listed.
    #[error("the vault could not be listed")]
    RootUnreadable,
    /// The vault is a Git repository and its ignore rules could not be
    /// read, so which notes count cannot be decided.
    #[error("the vault's ignore rules could not be read")]
    IgnoreRulesUnavailable,
}

/// A port over the vault's Markdown files.
pub trait VaultInventoryPort {
    /// List `root`'s Markdown notes (`*.md` and `*.markdown`, any case)
    /// and classify each (S4, S5).
    ///
    /// An implementation MUST NOT follow a link, MUST skip `.git` and
    /// `.obsidian`, MUST skip what the vault's `.gitignore` ignores, MUST
    /// NOT read a note's content, and MUST bound the walk, reporting a bound
    /// it reached as [`VaultListing::incomplete`] rather than as a clean
    /// listing.
    ///
    /// # Errors
    ///
    /// [`VaultInventoryError`] when nothing can be said about the vault.
    fn list(&self, root: &VaultRoot) -> Result<VaultListing, VaultInventoryError>;
}

/// Diagnose the vault at `root`: list its notes through `port` and decide
/// whether any blocks.
///
/// # Errors
///
/// The [`VaultInventoryError`] the port returned.
pub fn diagnose(
    port: &dyn VaultInventoryPort,
    root: &VaultRoot,
) -> Result<VaultDiagnostic, VaultInventoryError> {
    let listing = port.list(root)?;
    Ok(evaluate(listing.entries, listing.incomplete))
}
