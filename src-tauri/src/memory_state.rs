//! Device state for the Engram Git Sync profile (RSP-001 Profile A, S4g):
//! which memory repository and Engram project this device observes, which
//! `engram` binary it approved, and the last reading taken.
//!
//! - **The configuration** (`memory.json`, beside `provider.json`):
//!   the memory repository's absolute path, the Engram project name, and
//!   the approved binary's approval id and absolute path. Owner-only,
//!   written atomically, bounded. It holds no credential: Engram's
//!   synchronization needs none under Git Sync. The approval itself is the
//!   shell's executable approval (`ExecutableState`'s gate), as for the
//!   Proton Drive provider: this file only says which approval is Engram's.
//!   The binary's path never leaves this module's callers except as the
//!   binary the adapter runs over; no IPC payload, error message or log
//!   line carries it, and nothing is looked up on `PATH`, ever.
//! - **The last reading** ([`MemorySetup::store_reading`]): the continuity
//!   derived by the latest observation and its UTC unix time, in memory
//!   only. The handoff wiring reuses it under
//!   `omnifrons_domain::memory_sync::reading_is_reusable`.
//!
//! Resolving the setup re-runs the gate's decision every time (it
//! re-probes the file), so an approval that was revoked, or a binary that
//! changed or moved since it was approved, is [`BinaryStanding::ApprovalStale`].

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use omnifrons_app::{ApprovalStoreError, GateDecision};
use omnifrons_domain::executable::{ExecutableIdentity, Sha256Digest};
use omnifrons_domain::memory_sync::{
    EngramVersion, FetchOutcome, MemoryContinuity, SyncStatusCounts, reading_is_reusable,
};
use serde::{Deserialize, Serialize};

use crate::executable_state::{CandidateId, ExecutableState};
use crate::provider_state::{DeviceFileError, parse_approval_id, read_bounded, write_atomic};

/// The configuration's file name under the application-data directory.
pub const MEMORY_CONFIG_FILE: &str = "memory.json";

/// The device-local publish ledger's file name (RSP-001-R12), beside
/// [`MEMORY_CONFIG_FILE`].
pub const MEMORY_LEDGER_FILE: &str = "memory-ledger.jsonl";

/// The configuration's schema token.
pub const MEMORY_CONFIG_SCHEMA: &str = "omnifrons.memory-config/1";

/// The most bytes the configuration file may hold.
const MAX_CONFIG_BYTES: u64 = 16 * 1024;

/// The longest repository path or project name the configuration keeps.
const MAX_TEXT_BYTES: usize = 4096;

/// What `memory.json` holds. Every part is optional: the repository and
/// project are set together by `configure`, the binary by `approve`.
#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StoredMemory {
    schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binary: Option<String>,
}

/// The memory repository and project this device observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryTarget {
    /// The repository's absolute path.
    pub repository: PathBuf,
    /// The Engram project name.
    pub project: String,
}

/// Where this device's Engram binary stands.
#[derive(Clone, PartialEq, Eq)]
pub enum BinaryStanding {
    /// No binary was ever approved.
    NotConfigured,
    /// A binary is configured but its approval no longer covers it
    /// (revoked, changed, moved or unreadable).
    ApprovalStale,
    /// The approved binary and the digest its approval recorded.
    Approved {
        /// The binary's absolute path.
        path: PathBuf,
        /// The SHA-256 the approval recorded: the adapter runs a sealed copy
        /// that must hash to it.
        digest: Sha256Digest,
    },
}

impl std::fmt::Debug for BinaryStanding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotConfigured => "NotConfigured",
            Self::ApprovalStale => "ApprovalStale",
            Self::Approved { .. } => "Approved { path: <redacted> }",
        })
    }
}

/// The configuration as resolved now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySetupView {
    /// The repository and project, when configured.
    pub target: Option<MemoryTarget>,
    /// The binary's standing.
    pub binary: BinaryStanding,
}

/// Why approving a probed binary failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApproveError {
    /// No probed candidate has that id.
    UnknownCandidate,
    /// The approval store could not be written.
    ApprovalStore,
    /// The configuration could not be written.
    Config(DeviceFileError),
}

/// One observation of the memory repository, kept for reuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredReading {
    /// The derived continuity.
    pub continuity: MemoryContinuity,
    /// The status counts, when `engram sync --status` answered.
    pub counts: Option<SyncStatusCounts>,
    /// The Engram version, when it could be read.
    pub version: Option<EngramVersion>,
    /// The UTC unix time of the reading, in seconds.
    pub read_at_unix_secs: u64,
}

/// When the latest agent run ended on this device (RSP-001 S5: the input
/// `last_agent_run_end_unix_secs` of the publication evidence), in UTC unix
/// seconds.
///
/// It lives in memory only. After an application restart nothing is known,
/// so a publish made before the restart stays `current` until the next run
/// end or the 24 hour limit (S5): a run that ended while the application
/// was closed is invisible to it.
#[derive(Debug, Default)]
pub struct RunEndClock(Mutex<Option<u64>>);

impl RunEndClock {
    /// Record that an agent run ended at `unix_secs`. An earlier time never
    /// replaces a later one.
    pub fn record(&self, unix_secs: u64) {
        let mut last = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *last = Some(last.map_or(unix_secs, |previous| previous.max(unix_secs)));
    }

    /// The latest run end recorded since this application started.
    #[must_use]
    pub fn last(&self) -> Option<u64> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// This shell's managed state for the memory configuration and the last
/// reading.
#[derive(Debug)]
pub struct MemorySetup {
    file: PathBuf,
    /// The R12 ledger of what Publish ran, beside the configuration.
    ledger: PathBuf,
    /// Serializes a read-modify-write of the file.
    write_lock: Mutex<()>,
    /// Serializes Publish: export's read-run-read of the manifest must not
    /// overlap another export (T5a).
    publish_lock: Mutex<()>,
    last: Mutex<LastReading>,
}

/// The last reading and the configuration generation it must belong to.
/// One lock holds both, so checking the generation and storing happen as
/// one step.
#[derive(Debug, Default)]
struct LastReading {
    /// Bumped, under the write lock, by every change of the configuration.
    generation: u64,
    reading: Option<StoredReading>,
    /// The latest fetch of the memory repository, for a status read that
    /// may reuse a recent one. Dropped with the reading.
    fetch: Option<CachedFetch>,
}

/// A fetch outcome and when it was made.
#[derive(Debug)]
struct CachedFetch {
    at_unix_secs: u64,
    outcome: FetchOutcome,
}

impl MemorySetup {
    /// The setup whose configuration is under `dir`; nothing is created
    /// until something is saved.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            file: dir.join(MEMORY_CONFIG_FILE),
            ledger: dir.join(MEMORY_LEDGER_FILE),
            write_lock: Mutex::new(()),
            publish_lock: Mutex::new(()),
            last: Mutex::new(LastReading::default()),
        }
    }

    /// Where the R12 ledger is (the file may not exist yet).
    #[must_use]
    pub fn ledger_path(&self) -> &Path {
        &self.ledger
    }

    /// Take the one Publish slot; a second publish waits here.
    pub fn publish_slot(&self) -> std::sync::MutexGuard<'_, ()> {
        self.publish_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn load(&self) -> Result<StoredMemory, DeviceFileError> {
        let Some(bytes) = read_bounded(&self.file, MAX_CONFIG_BYTES)? else {
            return Ok(StoredMemory {
                schema: MEMORY_CONFIG_SCHEMA.to_string(),
                ..StoredMemory::default()
            });
        };
        let stored: StoredMemory =
            serde_json::from_slice(&bytes).map_err(|_| DeviceFileError::Corrupt)?;
        if !is_well_formed(&stored) {
            return Err(DeviceFileError::Corrupt);
        }
        Ok(stored)
    }

    fn save(&self, stored: &StoredMemory) -> Result<(), DeviceFileError> {
        let text = serde_json::to_vec_pretty(stored).map_err(|_| DeviceFileError::WriteFailed)?;
        write_atomic(&self.file, &text)
    }

    /// Set the repository and project, keeping the approved binary. The
    /// last reading is dropped: it described another configuration.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError::NotStorable`] for a repository path that is not
    /// UTF-8, [`DeviceFileError::Corrupt`] or `Unreadable` when the stored
    /// file cannot be read, [`DeviceFileError::WriteFailed`] when it cannot
    /// be written (the earlier configuration is then untouched).
    pub fn configure(&self, target: &MemoryTarget) -> Result<(), DeviceFileError> {
        let repository = target
            .repository
            .to_str()
            .ok_or(DeviceFileError::NotStorable)?;
        if repository.len() > MAX_TEXT_BYTES || target.project.len() > MAX_TEXT_BYTES {
            return Err(DeviceFileError::NotStorable);
        }
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stored = self.load()?;
        stored.repository = Some(repository.to_string());
        stored.project = Some(target.project.clone());
        self.save(&stored)?;
        self.forget_reading();
        Ok(())
    }

    /// The configuration as it stands now, the binary re-verified through
    /// the executable gate. Blocking: it hashes the approved binary.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError`] when the configuration cannot be read.
    pub fn resolve(
        &self,
        executables: &ExecutableState,
    ) -> Result<MemorySetupView, DeviceFileError> {
        let stored = self.load()?;
        let target = match (stored.repository, stored.project) {
            (Some(repository), Some(project)) => Some(MemoryTarget {
                repository: PathBuf::from(repository),
                project,
            }),
            _ => None,
        };
        let binary = match (
            stored.approval_id.as_deref().and_then(parse_approval_id),
            stored.binary,
        ) {
            (Some(approval_id), Some(path)) => match executables.gate().decide(approval_id) {
                GateDecision::Allowed { executable, .. }
                    if executable.identity.canonical_path == Path::new(&path) =>
                {
                    BinaryStanding::Approved {
                        path: PathBuf::from(path),
                        digest: executable.identity.sha256,
                    }
                }
                _ => BinaryStanding::ApprovalStale,
            },
            _ => BinaryStanding::NotConfigured,
        };
        Ok(MemorySetupView { target, binary })
    }

    /// Approve the probed candidate as Engram's binary: the shell's
    /// executable approval records it, and the configuration names that
    /// approval and its canonical path. The last reading is dropped.
    ///
    /// # Errors
    ///
    /// [`ApproveError`]; nothing is configured on any of them (an approval
    /// recorded before a configuration write failed stays on the approvals
    /// list, where the user can revoke it).
    pub fn approve(
        &self,
        executables: &ExecutableState,
        candidate: CandidateId,
    ) -> Result<(), ApproveError> {
        let identity = candidate_identity(executables, candidate)?;
        let record = executables
            .gate()
            .approve_candidate(identity)
            .map_err(|_: ApprovalStoreError| ApproveError::ApprovalStore)?;
        let path = record
            .identity
            .canonical_path
            .to_str()
            .ok_or(ApproveError::Config(DeviceFileError::NotStorable))?
            .to_string();
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stored = self.load().map_err(ApproveError::Config)?;
        stored.approval_id = Some(format!("{:016x}", record.approval_id.0));
        stored.binary = Some(path);
        self.save(&stored).map_err(ApproveError::Config)?;
        self.forget_reading();
        Ok(())
    }

    /// The configuration generation now: capture it before an observation
    /// starts, and hand it to [`Self::store_reading`].
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.lock_last().generation
    }

    /// Keep `reading` as the last one, only if the configuration it was
    /// taken under (`generation`, captured when the observation started) is
    /// still current: a configure or approve that landed meanwhile makes it
    /// a description of another setup, and it is dropped.
    pub fn store_reading(&self, generation: u64, reading: StoredReading) {
        let mut last = self.lock_last();
        if last.generation == generation {
            last.reading = Some(reading);
        }
    }

    /// Keep `outcome`, a fetch made at `at_unix_secs`, for
    /// [`Self::recent_fetch`], only under the configuration it was made
    /// for.
    pub fn store_fetch(&self, generation: u64, at_unix_secs: u64, outcome: FetchOutcome) {
        let mut last = self.lock_last();
        if last.generation == generation {
            last.fetch = Some(CachedFetch {
                at_unix_secs,
                outcome,
            });
        }
    }

    /// The latest fetch, if it was made under this configuration
    /// `generation` and no more than `max_age_secs` before `now_unix_secs`.
    /// A fetch dated after `now_unix_secs` is never reused.
    #[must_use]
    pub fn recent_fetch(
        &self,
        generation: u64,
        now_unix_secs: u64,
        max_age_secs: u64,
    ) -> Option<FetchOutcome> {
        let last = self.lock_last();
        let fetch = last.fetch.as_ref()?;
        (last.generation == generation
            && fetch.at_unix_secs <= now_unix_secs
            && now_unix_secs - fetch.at_unix_secs <= max_age_secs)
            .then(|| fetch.outcome.clone())
    }

    /// Forget the kept fetch: the repository changed under it (a publish).
    pub fn forget_fetch(&self) {
        self.lock_last().fetch = None;
    }

    /// Take the Publish slot only if it is free: a status read that finds a
    /// publish running does not wait for it.
    pub fn try_publish_slot(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        match self.publish_lock.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    fn lock_last(&self) -> std::sync::MutexGuard<'_, LastReading> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The last reading, if it is still reusable at `now_unix_secs`
    /// (RSP-001 D1, S4f: a reading older than 24 hours is never reused).
    #[must_use]
    #[allow(dead_code)] // The handoff wiring (T4b) consumes it.
    pub fn reusable_reading(&self, now_unix_secs: u64) -> Option<StoredReading> {
        self.lock_last()
            .reading
            .clone()
            .filter(|reading| reading_is_reusable(reading.read_at_unix_secs, now_unix_secs))
    }

    /// Drop the reading and start a new generation. Callers hold the write
    /// lock, so a configuration change and its generation move together.
    fn forget_reading(&self) {
        let mut last = self.lock_last();
        last.generation += 1;
        last.reading = None;
        last.fetch = None;
    }
}

/// Whether a stored configuration is one this version reads: its schema,
/// the repository and project together, the approval id and binary path
/// together, absolute paths, a well-formed id, bounded and non-empty text.
fn is_well_formed(stored: &StoredMemory) -> bool {
    let absolute = |text: &Option<String>| {
        text.as_deref()
            .is_none_or(|t| Path::new(t).is_absolute() && t.len() <= MAX_TEXT_BYTES)
    };
    let project_ok = stored
        .project
        .as_deref()
        .is_none_or(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES);
    let id_ok = stored
        .approval_id
        .as_deref()
        .is_none_or(|t| parse_approval_id(t).is_some());
    stored.schema == MEMORY_CONFIG_SCHEMA
        && stored.repository.is_some() == stored.project.is_some()
        && stored.approval_id.is_some() == stored.binary.is_some()
        && absolute(&stored.repository)
        && absolute(&stored.binary)
        && project_ok
        && id_ok
}

/// The identity a probed candidate stands for.
///
/// # Errors
///
/// [`ApproveError::UnknownCandidate`] for an id this shell never probed.
pub fn candidate_identity(
    executables: &ExecutableState,
    candidate: CandidateId,
) -> Result<ExecutableIdentity, ApproveError> {
    executables
        .candidates()
        .get(candidate)
        .cloned()
        .ok_or(ApproveError::UnknownCandidate)
}
