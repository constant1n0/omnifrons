//! The Engram port for the Git Sync memory profile (RSP-001 Profile A).
//!
//! One adapter owns every Engram behavior (RSP-001 § Engram upstream
//! tracking): product code reaches Engram only through this port and never
//! reads Engram's store.

use std::path::Path;

use omnifrons_domain::memory_sync::{ChunkId, EngramVersion, ManifestState, SyncStatusCounts};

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

    /// Export the new memories of `project` into the memory repository at
    /// `repository` (`engram sync --project <project>`), the one write
    /// Publish makes through Engram. Nothing runs, and the error is
    /// [`MemorySyncError::Unavailable`] for a `repository` that is not a
    /// directory, or [`MemorySyncError::Unreadable`] for a conflicted
    /// manifest (RSP-001 D7) or an invalid `project`.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError`] when the call is refused up front, the
    /// binary cannot run, or Engram failed with nothing observable written.
    /// A failure after Engram may have written is not an error but
    /// [`ExportOutcome::Unconfirmed`].
    fn export(&self, repository: &Path, project: &str) -> Result<ExportOutcome, MemorySyncError>;

    /// Import every manifest chunk this device's Engram store has not
    /// imported yet, from the memory repository at `repository` (`engram
    /// sync --import --project <project>`), the one write Receive makes
    /// through Engram. Importing again skips what was imported, so a call
    /// cut short is completed by the next one. Nothing runs, and the error
    /// is [`MemorySyncError::Unavailable`] for a `repository` that is not a
    /// directory, or [`MemorySyncError::Unreadable`] for a conflicted
    /// manifest (RSP-001 D7) or an invalid `project`.
    ///
    /// Engram answers "nothing new" also for a chunk file it cannot find,
    /// so the caller reads the status afterwards: chunks still pending
    /// import mean the import did not complete.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError`] when the call is refused up front, the
    /// binary cannot run or outlives its deadline (`Unavailable`), or Engram
    /// failed or answered something undocumented (`Unreadable`). Chunks
    /// imported before a failure stay imported.
    fn import(&self, repository: &Path, project: &str) -> Result<ImportOutcome, MemorySyncError>;

    /// The chunk ids of the local manifest at `repository`, in file order;
    /// none for an absent manifest. Engram does not run. Product code
    /// reads no Engram format itself, so a manifest's chunk ids always come
    /// through here or through [`Self::chunk_ids_in`].
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError::Unavailable`] for a `repository` that is
    /// not a directory, or [`MemorySyncError::Unreadable`] for a manifest
    /// that is conflicted, too large or not the documented shape.
    fn chunk_ids(&self, repository: &Path) -> Result<Vec<ChunkId>, MemorySyncError>;

    /// The chunk ids of manifest `bytes` (for example the manifest read at
    /// the upstream head), in order.
    ///
    /// # Errors
    ///
    /// Returns [`MemorySyncError::Unreadable`] for bytes that are
    /// conflicted or not the documented shape.
    fn chunk_ids_in(&self, bytes: &[u8]) -> Result<Vec<ChunkId>, MemorySyncError>;
}

/// What one export did to the memory repository's manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportOutcome {
    /// Engram wrote a chunk: the id is the one that the manifest gained,
    /// and the only change to it.
    Created(ChunkId),
    /// Everything was already exported; `latest` is the manifest's last
    /// chunk, absent when the manifest has none.
    NothingNew {
        /// The last chunk of the manifest.
        latest: Option<ChunkId>,
    },
    /// Engram ran, but what it did cannot be confirmed: it exited non-zero
    /// after answering or after the manifest changed, its answer was not
    /// one of the two documented, the manifest does not say what the answer
    /// says, or the manifest could not be read afterwards. Engram may have
    /// written a chunk. The caller records what the manifest holds now (the
    /// R12 ledger) and publishes nothing as proven.
    Unconfirmed {
        /// The manifest's last chunk read after the call; `None` when it has
        /// no chunk or could not be read.
        latest: Option<ChunkId>,
    },
    /// Engram answered as documented and exited 0, but the manifest changed
    /// in a way its answer does not explain: a chunk it did not report
    /// appeared, or a chunk that was there is gone. Something else wrote the
    /// manifest meanwhile, most likely another export of the same repository
    /// (Engram takes no lock on `.engram`). Nothing is proven, as for
    /// [`Self::Unconfirmed`].
    Concurrent {
        /// The manifest's last chunk read after the call.
        latest: Option<ChunkId>,
    },
}

/// What one import did to this device's Engram store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    /// Engram exited 0 and imported this many new chunks.
    Imported {
        /// The new chunks imported.
        chunks: u64,
    },
    /// Engram exited 0 with no new chunk to import.
    NothingToImport,
}

/// How a recorded export ended: RSP-001-R12's outcome, recorded in place
/// of the raw exit status it is decided from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerOutcome {
    /// Engram exited 0 and created a chunk, which the manifest confirms.
    Created,
    /// Engram exited 0 with nothing new to export, and the manifest did not
    /// change.
    NothingNew,
    /// Anything else: a non-zero exit, a command that could not run or
    /// outlived its deadline, or an answer the manifest does not confirm.
    Failed,
    /// A receive: Engram exited 0 and imported new chunks.
    Imported,
    /// A receive: Engram exited 0 with no new chunk to import.
    NothingToImport,
}

impl LedgerOutcome {
    /// The outcome's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::NothingNew => "nothing-new",
            Self::Failed => "failed",
            Self::Imported => "imported",
            Self::NothingToImport => "nothing-to-import",
        }
    }

    /// The outcome of `token`, or `None` for an unknown token.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "created" => Some(Self::Created),
            "nothing-new" => Some(Self::NothingNew),
            "failed" => Some(Self::Failed),
            "imported" => Some(Self::Imported),
            "nothing-to-import" => Some(Self::NothingToImport),
            _ => None,
        }
    }

    /// Whether an entry with this outcome is publish evidence: an export
    /// that created a chunk or had nothing new. A receive never is, and
    /// neither is a failure.
    #[must_use]
    pub const fn proves_publish(self) -> bool {
        matches!(self, Self::Created | Self::NothingNew)
    }
}

/// What a ledger entry's publication is about: the Engram project and a
/// fingerprint of the memory repository (never its path, R12). The ledger is
/// device-wide, so evidence of one target is never evidence of another: a
/// reading counts only the entries of the target it is configured for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LedgerTarget {
    /// The Engram project the export was for.
    pub project: String,
    /// A SHA-256 hex digest of the memory repository's canonical path.
    pub repository: String,
}

/// One line of the device-local memory ledger (RSP-001-R12): what a publish
/// ran, how it ended, and the watermark on either side. Never memory
/// content, a path or a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    /// The target the call was for. `None` only for a line that records none
    /// (it matches no target); appending `None` is refused.
    pub target: Option<LedgerTarget>,
    /// The command's argv without any path, for example
    /// `["engram", "sync", "--project", "omnifrons"]`.
    pub command: Vec<String>,
    /// How the call ended.
    pub outcome: LedgerOutcome,
    /// The manifest's last chunk before the call.
    pub watermark_before: Option<ChunkId>,
    /// The manifest's last chunk after the call.
    pub watermark_after: Option<ChunkId>,
    /// When the call ended, in UTC seconds since the Unix epoch.
    pub at_unix_secs: u64,
}

/// Why the ledger could not be read or written. Closed: never a raw
/// `io::Error`, whose text can carry a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LedgerError {
    /// The entry could not be made durable.
    #[error("the memory ledger could not be written")]
    WriteFailed,
    /// The ledger could not be read.
    #[error("the memory ledger could not be read")]
    Unreadable,
    /// A line of the ledger is not an entry of this version.
    #[error("the memory ledger is corrupt")]
    Corrupt,
}

/// The device-local, append-only record of what Publish ran (RSP-001-R12).
/// It never roams and never carries memory content.
pub trait MemoryLedger {
    /// Record `entry`; it is durable when this returns.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError::WriteFailed`] when the entry could not be
    /// made durable.
    fn append(&mut self, entry: &LedgerEntry) -> Result<(), LedgerError>;

    /// The newest entry of `target` that proves a publish
    /// ([`LedgerOutcome::proves_publish`]): the last export that proves a
    /// watermark for it. A receive never does. An entry of another target,
    /// or one that records none, is never returned. `None` for a ledger
    /// without one.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError::Unreadable`] when the ledger cannot be read,
    /// or [`LedgerError::Corrupt`] when a line of it is not an entry.
    fn last_publish(&self, target: &LedgerTarget) -> Result<Option<LedgerEntry>, LedgerError>;
}
