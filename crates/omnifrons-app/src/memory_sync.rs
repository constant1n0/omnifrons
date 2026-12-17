//! The Engram port for the Git Sync memory profile (RSP-001 Profile A).
//!
//! One adapter owns every Engram behavior (RSP-001 § Engram upstream
//! tracking): product code reaches Engram only through this port and never
//! reads Engram's store.

use std::path::Path;

use omnifrons_domain::memory_sync::{EngramVersion, ManifestState, SyncStatusCounts};

/// Why an Engram reading failed. Closed: never a raw `io::Error` whose text
/// can carry a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MemorySyncError {
    /// The Engram binary is absent, could not start, or ran past its
    /// deadline.
    #[error("the Engram binary is unavailable")]
    Unavailable,
    /// The Engram binary no longer matches the digest the user approved:
    /// nothing ran, and nothing will until the user re-approves it.
    #[error("the Engram binary no longer matches its approval; re-approve it")]
    Unapproved,
    /// Engram ran but its answer could not be read: a non-zero exit, or
    /// output this adapter does not recognize.
    #[error("the Engram status could not be read")]
    Unreadable,
}

/// A port for reading one device's Engram Git Sync state.
pub trait MemorySyncPort {
    /// The version of the approved Engram binary.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError`] when the binary cannot run or its answer
    /// cannot be read.
    fn version(&self) -> Result<EngramVersion, MemorySyncError>;

    /// The chunk counts `engram sync --status` reports for the memory
    /// repository at `repository`, for the Engram project `project`.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError`] when the binary cannot run or its answer
    /// cannot be read.
    fn status(&self, repository: &Path, project: &str)
    -> Result<SyncStatusCounts, MemorySyncError>;

    /// The shape of the memory repository's manifest file.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError::Unreadable`] when the manifest exists but
    /// cannot be read.
    fn manifest(&self, repository: &Path) -> Result<ManifestState, MemorySyncError>;
}
