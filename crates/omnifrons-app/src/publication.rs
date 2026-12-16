//! The publication transaction (spike slice 5b, HAP-001 § Publication
//! transaction, steps 7 through 10 plus the approval validation and the
//! idempotency check), generic over the ports: the work area re-check
//! (HAP-001-R7), the journal replay that decides whether the request is a
//! duplicate or a resume (HAP-001-R23, R29), the identity facts re-taken
//! from the held handle (regular file, link count; HAP-001-R15, R20), the
//! path-still-names-the-handle check with the recovery entry on a
//! mismatch (HAP-001-R18), the copy streamed from the held handle with its
//! digest taken from the same bytes (HAP-001-R16, R17), the published copy
//! re-read and compared (HAP-001-R21), the record registered and the
//! reference issued only then (HAP-001-R24), the entry removed only after
//! both and only while the path still names the handle's file
//! (HAP-001-R28), one journal entry per step (HAP-001-R29), and one
//! `artifact.state` event per transition (HAP-001-R35).
//!
//! Every failure ends the transaction with nothing published (HAP-001-R13)
//! except the one HAP-001 makes recoverable: a registration failure after
//! a verified `published-local` is `registration-pending`, resumed by
//! [`recover`] from the record the journal carries.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use omnifrons_domain::outbox::{Attribution, ContentDigest};
use omnifrons_domain::publication::{
    ApprovalSource, ArtifactApproval, ArtifactState, CatalogId, CatalogRecord, JournalEntry,
    JournalStep, PortableReference, Producer, ProjectIdentity, Provenance, ProviderLocator,
    ProviderRecord, ProviderState, ProviderStateChange, PublicationIdentity, RECORD_VERSION,
    StepEntry, StepOutcome,
};

use crate::blob_store::{BlobStoreError, BlobStorePort};
use crate::catalog_store::{CatalogStore, CatalogStoreError};
use crate::clock::Clock;
use crate::content_hasher::ContentHasher;
use crate::harness_adapter::WorkspaceRoot;
use crate::outbox_entry_ops::{EntryIdentity, OutboxEntryOps};
use crate::publication_journal::{JournalError, PublicationJournal, ResumePoint, resume_point};
use crate::run_outbox::DirectoryHandle;
use crate::work_area::{WorkAreaError, WorkAreaRoot};

/// The reason token the local-directory adapter's `pending` carries; the
/// transaction records the adapter's own reason when `confirm` yields
/// nothing.
pub const NO_CONFIRMATION_REASON: &str = "no remote";

/// The fixed cleanup reason a publication of a recovery entry journals
/// (spike slice 5e, HAP-001-R18): the preserved bytes are kept, and this
/// says so rather than leaving a removal that never happened unexplained.
pub const RECOVERY_ENTRY_RETAINED: &str = "recovery-entry-retained";

/// The held handle and where its name lives: the one source of every
/// published byte, and the directory the identity check and the removal
/// run relative to.
#[derive(Debug)]
pub struct CandidateSource {
    /// The directory the entry sits in (the run subdirectory, or the
    /// outbox for a root entry), open.
    pub dir: DirectoryHandle,
    /// That directory's path, for the platforms with no relative open.
    pub dir_path: PathBuf,
    /// The entry's own name within `dir`.
    pub file_name: OsString,
    /// The handle held since validation (HAP-001-R17).
    pub handle: File,
}

/// The ports one transaction runs over.
pub struct PublishPorts<'a> {
    /// SHA-256 over bytes and streams.
    pub hasher: &'a dyn ContentHasher,
    /// The provider adapter for the destination asset root.
    pub provider: &'a dyn BlobStorePort,
    /// The project's Catalog.
    pub catalog: &'a mut dyn CatalogStore,
    /// The device's publication journal.
    pub journal: &'a mut dyn PublicationJournal,
    /// Identity checks and removal at the entry's name.
    pub entry_ops: &'a dyn OutboxEntryOps,
    /// The wall clock.
    pub clock: &'a dyn Clock,
    /// The product work area, re-checked at every use.
    pub work_area: &'a WorkAreaRoot,
    /// Every registered workspace root the work area is checked against.
    pub workspaces: &'a [&'a WorkspaceRoot],
}

/// One `artifact.state` transition (HAP-001-R35): the publication
/// identity, the state entered, and the record's provider state when a
/// record exists. Never a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateEvent {
    /// The publication.
    pub publication_id: PublicationIdentity,
    /// The state entered.
    pub state: ArtifactState,
    /// The record's `provider_state`, once a record exists.
    pub provider_state: Option<ProviderState>,
    /// The adapter's reason token for that state (`unprovisioned-secret`,
    /// `provider-unavailable`, ...), so a consumer can tell "sign in to the
    /// provider" from an ordinary pending upload without re-reading the
    /// Catalog. `None` before a record exists and for `synced`.
    pub provider_reason: Option<String>,
}

/// Why the published copy's digest did not match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityReason {
    /// The bytes read from the held handle no longer hash to the approved
    /// digest: the file was rewritten in place after approval.
    SourceDigestChanged,
    /// The committed copy, read back, hashes differently from the bytes
    /// written.
    PublishedCopyDiffers,
}

impl IntegrityReason {
    /// This reason's fixed journal token.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::SourceDigestChanged => "source-digest-changed",
            Self::PublishedCopyDiffers => "published-copy-digest-differs",
        }
    }
}

/// How the transaction ended without a registered artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishError {
    /// The work area resolves inside a registered workspace root
    /// (HAP-001-R7); nothing was journaled or published.
    WorkAreaInvalid,
    /// The path no longer names the handle's file, or the handle is not a
    /// regular file (HAP-001-R18, R15); the held bytes are the recovery
    /// entry named by `recovery` when one could be written.
    OutboxEscape {
        /// The recovery entry's digest (its name under `recovery/`).
        recovery: Option<ContentDigest>,
    },
    /// The handle's link count is greater than one (HAP-001-R20).
    OutboxLinked {
        /// The link count read from the handle.
        link_count: u64,
    },
    /// The digest did not verify (HAP-001-R21).
    IntegrityMismatch {
        /// Which comparison failed.
        reason: IntegrityReason,
    },
    /// The publication identity is already registered (HAP-001-R23).
    DuplicatePublication {
        /// The existing record, with the alias applied when one was added
        /// (boxed: a record is several hundred bytes, every other variant
        /// a few).
        existing: Box<CatalogRecord>,
    },
    /// The journal could not be read or written.
    Journal(JournalError),
    /// The Catalog could not be read.
    Catalog(CatalogStoreError),
    /// The provider could not stage or commit.
    Provider(BlobStoreError),
    /// The entry's size exceeds the provider adapter's declared object
    /// limit (HAP-001-R31): refused before any byte was copied.
    OverLimit {
        /// The adapter's declared object limit, in bytes.
        limit: u64,
        /// The measured size, in bytes.
        size: u64,
    },
}

impl From<WorkAreaError> for PublishError {
    fn from(_: WorkAreaError) -> Self {
        Self::WorkAreaInvalid
    }
}

impl From<JournalError> for PublishError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

/// What became of the outbox entry after registration (HAP-001-R28,
/// D19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// The entry was removed: the path still named the handle's file.
    Removed,
    /// The entry was left in place, for this fixed reason token.
    Deferred(String),
}

/// The journal reason an over-limit refusal carries (HAP-001-R31).
pub const OVER_LIMIT_REASON: &str = "over-limit";

/// The reason token `unprovisioned-secret` carries (HAP-001-R37).
pub const UNPROVISIONED_REASON: &str = "unprovisioned-secret";

/// The reason token a retryable provider failure carries (HAP-001-R30).
pub const PROVIDER_UNAVAILABLE_REASON: &str = "provider-unavailable";

/// The reason token a non-retryable refusal carries (HAP-001-R30).
pub const PROVIDER_FAILED_REASON: &str = "provider-failed";

/// The reason token a record whose locator resolves nowhere carries
/// (HAP-001-R25).
pub const LOCATOR_BROKEN_REASON: &str = "locator-broken";

/// The reason token a provider whose approved executable changed since its
/// approval carries: retryable once the user re-approves the binary.
pub const PROVIDER_UNAPPROVED_REASON: &str = "provider-unapproved";

/// What step 9 (the explicit provider upload and its confirmation) ended
/// as (HAP-001-R25, R30, R37). Persisted as a `provider-state` line the
/// Catalog appends when the outcome differs from what the record already
/// says (spike slice 6a), journaled as `provider-upload`, and emitted as a
/// state event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderOutcome {
    /// The adapter observed its declared confirmation: `provider-synced`.
    Synced {
        /// The confirmation kind observed.
        kind: String,
    },
    /// The upload completed with no confirmation yet; the adapter's own
    /// reason token says why (`no remote` for the local-directory adapter).
    Pending {
        /// The adapter's reason token.
        reason: String,
    },
    /// A retryable provider failure: `provider-unavailable`.
    Unavailable,
    /// No provider session or credential: `unprovisioned-secret`. Blocks
    /// the upload only; the local copy and the record stand.
    Unprovisioned,
    /// A non-retryable refusal: `provider-failed` (HAP-001-R30).
    Failed,
    /// The record's locator resolves nowhere: no device copy and no remote
    /// object. `provider-failed` with the `locator-broken` reason
    /// (HAP-001-R25); a terminal state, since nothing is left to retry.
    LocatorBroken,
    /// The provider's approved executable no longer matches its approval.
    /// Like `Unprovisioned`, it blocks the upload only and waits on the
    /// user: `pending` with the `provider-unapproved` reason, so a retry
    /// after the user re-approves the binary can still upload it.
    Unapproved,
}

impl ProviderOutcome {
    /// The record-level provider state this outcome corresponds to.
    /// `Unprovisioned` has no state of its own in the persisted set: it is
    /// `pending` with the `unprovisioned-secret` reason.
    #[must_use]
    pub const fn provider_state(&self) -> ProviderState {
        match self {
            Self::Synced { .. } => ProviderState::Synced,
            Self::Pending { .. } | Self::Unprovisioned | Self::Unapproved => ProviderState::Pending,
            Self::Unavailable => ProviderState::Unavailable,
            Self::Failed | Self::LocatorBroken => ProviderState::Failed,
        }
    }

    /// The reason token for a non-`synced` outcome.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Synced { .. } => None,
            Self::Pending { reason } => Some(reason),
            Self::Unavailable => Some(PROVIDER_UNAVAILABLE_REASON),
            Self::Unprovisioned => Some(UNPROVISIONED_REASON),
            Self::Failed => Some(PROVIDER_FAILED_REASON),
            Self::LocatorBroken => Some(LOCATOR_BROKEN_REASON),
            Self::Unapproved => Some(PROVIDER_UNAPPROVED_REASON),
        }
    }

    /// The Catalog change this outcome persists, observed at `at`.
    #[must_use]
    pub fn state_change(&self, at: SystemTime) -> ProviderStateChange {
        ProviderStateChange {
            state: self.provider_state(),
            reason: self.reason().map(str::to_string),
            confirmation_kind: match self {
                Self::Synced { kind } => Some(kind.clone()),
                _ => None,
            },
            at,
        }
    }

    /// The journal outcome of the `provider-upload` step: `ok` for a
    /// confirmation, `failed` for a refusal or an unreachable provider, and
    /// `deferred` for the two states that leave the upload for later
    /// (no confirmation yet, no session).
    #[must_use]
    pub const fn step_outcome(&self) -> StepOutcome {
        match self {
            Self::Synced { .. } => StepOutcome::Ok,
            Self::Pending { .. } | Self::Unprovisioned | Self::Unapproved => StepOutcome::Deferred,
            Self::Unavailable | Self::Failed | Self::LocatorBroken => StepOutcome::Failed,
        }
    }

    /// The artifact state an event for this outcome names:
    /// `provider-synced` for a confirmation, `registered` otherwise (the
    /// publication states never regress).
    #[must_use]
    pub const fn artifact_state(&self) -> ArtifactState {
        match self {
            Self::Synced { .. } => ArtifactState::ProviderSynced,
            _ => ArtifactState::Registered,
        }
    }
}

/// The outcome a provider failure ends step 9 as. A locator problem is not
/// retryable (`NotFound`, `ForeignLocator`); a failed write or read of the
/// remote is.
const fn outcome_of_error(error: BlobStoreError) -> ProviderOutcome {
    match error {
        BlobStoreError::Unprovisioned => ProviderOutcome::Unprovisioned,
        BlobStoreError::Refused | BlobStoreError::NotFound | BlobStoreError::ForeignLocator => {
            ProviderOutcome::Failed
        }
        BlobStoreError::Unavailable | BlobStoreError::WriteFailed | BlobStoreError::ReadFailed => {
            ProviderOutcome::Unavailable
        }
        BlobStoreError::Unapproved => ProviderOutcome::Unapproved,
    }
}

/// Step 9 against one provider: the explicit `upload`, then `confirm`. A
/// confirmation is the only way to `Synced` (HAP-001-R25); an upload that
/// succeeded is never one.
fn run_provider_step(provider: &dyn BlobStorePort, locator: &ProviderLocator) -> ProviderOutcome {
    let result = provider
        .upload(locator)
        .and_then(|()| provider.confirm(locator));
    match result {
        Ok(Some(confirmation)) => ProviderOutcome::Synced {
            kind: confirmation.kind,
        },
        Ok(None) => ProviderOutcome::Pending {
            reason: NO_CONFIRMATION_REASON.to_string(),
        },
        Err(error) => outcome_of_error(error),
    }
}

/// Why [`transfer_retained_copy`] did not start the transfer. Nothing was
/// uploaded and nothing is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferRefusal {
    /// The record has no provider locator to upload from.
    NoLocator,
    /// The retained device copy no longer hashes to the record's digest or
    /// has another size than the record's.
    IntegrityMismatch,
    /// This device holds no copy to upload from (another device registered
    /// the record and has not uploaded it yet). Device-local: nothing is
    /// uploaded or recorded, so the device that holds the copy can retry.
    NoLocalCopy,
    /// The object at the record's locator is larger than the record's size:
    /// the bounded read refused it before it was held (the port's
    /// `open_published_within` contract). Distinct from a digest or size
    /// mismatch of a copy that was read in full.
    ObjectTooLarge,
    /// No device copy and no remote object: the bounded read found nothing
    /// anywhere (a remote adapter looks at its listing before it answers
    /// `NotFound`). The locator resolves nowhere.
    CopyGone,
}

/// Step 9 over the copy this device retains, reverified first: the bytes at
/// the record's locator are read back through the provider's own local copy
/// and compared with `record.digest` and `record.size`; only then the
/// `upload` and `confirm` run (HAP-001-R30, review of the explicit retry).
/// A copy that changed or became corrupt after it was registered is
/// refused, so it is never uploaded and never recorded `synced`.
///
/// The port's `confirm` takes no size, so the size is compared before the
/// upload rather than at the confirmation: the adapter's confirmation
/// compares the remote size with the device copy it just uploaded, and that
/// copy is the one verified here. A reader that cannot be opened or read
/// ends as the provider outcome its error maps to, as an upload failure
/// does.
///
/// # Errors
///
/// [`TransferRefusal`]: no locator, an oversize or mismatching copy, a
/// copy gone everywhere ([`TransferRefusal::CopyGone`]), or a copy this
/// device cannot upload ([`TransferRefusal::NoLocalCopy`]).
pub fn transfer_retained_copy(
    provider: &dyn BlobStorePort,
    hasher: &dyn ContentHasher,
    record: &CatalogRecord,
) -> Result<ProviderOutcome, TransferRefusal> {
    let locator = record
        .provider
        .locator
        .as_ref()
        .ok_or(TransferRefusal::NoLocator)?;
    // Bounded by the record's size: a missing device copy makes a remote
    // adapter download the object to verify it, and an object larger than
    // the record is refused while it downloads, never held whole.
    let mut copy = match provider.open_published_within(locator, record.size) {
        Ok(copy) => copy,
        // The port's contract: `Refused` from the bounded read is an object
        // larger than `record.size`.
        Err(BlobStoreError::Refused) => return Err(TransferRefusal::ObjectTooLarge),
        // Nothing on this device and nothing at the remote: the bounded read
        // fetches a missing device copy from the remote, so `NotFound` here
        // means the remote has none either.
        Err(BlobStoreError::NotFound) => return Err(TransferRefusal::CopyGone),
        Err(error) => return Ok(outcome_of_error(error)),
    };
    match hasher.digest_reader(&mut *copy) {
        Ok((digest, size)) if digest == record.digest && size == record.size => {}
        Ok(_) => return Err(TransferRefusal::IntegrityMismatch),
        Err(_) => return Ok(ProviderOutcome::Unavailable),
    }
    drop(copy);
    // The upload sends this device's committed copy. A device that only
    // verified the remote object (its own copy is gone, the remote has it)
    // has nothing to upload: that is a device-local refusal, never a failed
    // record in the shared Catalog.
    match provider.upload(locator) {
        Ok(()) => {}
        Err(BlobStoreError::NotFound) => return Err(TransferRefusal::NoLocalCopy),
        Err(error) => return Ok(outcome_of_error(error)),
    }
    Ok(match provider.confirm(locator) {
        Ok(Some(confirmation)) => ProviderOutcome::Synced {
            kind: confirmation.kind,
        },
        Ok(None) => ProviderOutcome::Pending {
            reason: NO_CONFIRMATION_REASON.to_string(),
        },
        Err(error) => outcome_of_error(error),
    })
}

/// A publication that reached `registered` or `registration-pending`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    /// The record, as written (or as pending registration).
    pub record: CatalogRecord,
    /// `registered`, or `registration-pending`.
    pub state: ArtifactState,
    /// The portable reference, issued only once registered
    /// (HAP-001-R24).
    pub reference: Option<PortableReference>,
    /// What became of the outbox entry.
    pub cleanup: CleanupOutcome,
    /// Step 9's outcome; `None` while the record is not registered.
    pub provider: Option<ProviderOutcome>,
    /// Whether step 9's outcome is in the Catalog: `true` when it was
    /// appended or the record already said so, `false` when the append
    /// failed. The copy and the record stand either way, and the Catalog
    /// still reads the state the record was registered with; the
    /// explicit retry records it later.
    pub provider_recorded: bool,
}

/// A `Read` that copies everything it yields into `sink`, so one pass over
/// the held handle both writes the published copy and digests exactly the
/// bytes written (HAP-001-R16, R17).
struct Tee<'a> {
    source: &'a mut File,
    sink: &'a mut dyn Write,
}

impl Read for Tee<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.source.read(buf)?;
        self.sink.write_all(&buf[..read])?;
        Ok(read)
    }
}

/// The link count from the handle's metadata where `std` exposes it.
#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)]
fn link_count(metadata: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Some(metadata.nlink())
}

#[cfg(not(unix))]
fn link_count(_metadata: &std::fs::Metadata) -> Option<u64> {
    None
}

/// Copy the held handle's bytes into a recovery entry under the work
/// area's `recovery/` directory, named by their digest (HAP-001-R18):
/// written to a temporary name first, owner-only, then renamed once the
/// digest is known. Returns the digest.
///
/// # Errors
///
/// Returns any `io::Error` the copy produces.
pub fn write_recovery_entry(
    work_area: &WorkAreaRoot,
    hasher: &dyn ContentHasher,
    handle: &mut File,
    label: &ContentDigest,
) -> std::io::Result<ContentDigest> {
    let recovery_dir = work_area.recovery_dir();
    let partial = recovery_dir.join(format!(".part-{}", label.to_hex()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut sink = options.open(&partial)?;
    handle.seek(SeekFrom::Start(0))?;
    let digest = {
        let mut tee = Tee {
            source: handle,
            sink: &mut sink,
        };
        hasher.digest_reader(&mut tee)?.0
    };
    sink.sync_data()?;
    drop(sink);
    let final_path = recovery_dir.join(digest.to_hex());
    if final_path.exists() {
        // The same bytes were already recovered: keep the existing entry.
        std::fs::remove_file(&partial)?;
    } else {
        std::fs::rename(&partial, &final_path)?;
    }
    Ok(digest)
}

/// The record for `approval` once its copy is placed at `locator`.
fn build_record(
    approval: &ArtifactApproval,
    provider: &dyn BlobStorePort,
    locator: omnifrons_domain::publication::ProviderLocator,
    at: SystemTime,
) -> CatalogRecord {
    let producer = match &approval.attribution {
        Attribution::Run(run_id) => Producer::Run {
            run_id: run_id.clone(),
            adapter_id: approval.adapter_id.clone(),
            executable_approval: approval.executable_approval,
        },
        // HAP-001-R36: the run subdirectory the entry was found under is a
        // location fact only -- the listing run's, or the one its name
        // carries when it was approved from the whole-outbox inventory.
        Attribution::Unattributed => Producer::Unattributed {
            found_under: approval.found_under(),
        },
    };
    let capabilities = provider.capabilities();
    let mut record = CatalogRecord {
        publication_id: approval.publication_id,
        catalog_id: CatalogId {
            asset_root_id: approval.asset_root_id.clone(),
            publication_id: approval.publication_id,
        },
        class: approval.class,
        detected_type: approval.detected_type,
        size: approval.size,
        digest: approval.digest,
        names: vec![approval.display_name.clone()],
        relationships: Vec::new(),
        provenance: Provenance {
            scope_id: approval.project,
            producer,
            transitions: Vec::new(),
        },
        provider: ProviderRecord {
            adapter_id: capabilities.adapter_id,
            locator: Some(locator),
            confirmation_kind: None,
            state: ProviderState::Pending,
            reason: Some(NO_CONFIRMATION_REASON.to_string()),
        },
        state: ArtifactState::Candidate,
        record_version: RECORD_VERSION,
    };
    record.transition(ArtifactState::PublishedLocal, at);
    record
}

/// What every journal entry and event of one transaction names: the
/// publication, the approval that authorized it, and the approved digest.
#[derive(Debug, Clone, Copy)]
struct Subject {
    publication_id: PublicationIdentity,
    approval_id: omnifrons_domain::publication::ArtifactApprovalId,
    digest: ContentDigest,
}

impl Subject {
    const fn of(approval: &ArtifactApproval) -> Self {
        Self {
            publication_id: approval.publication_id,
            approval_id: approval.approval_id,
            digest: approval.digest,
        }
    }

    /// The subject of a resumed publication: the journaled record and the
    /// approval id its `published-local` step carried.
    const fn of_record(
        record: &CatalogRecord,
        approval_id: omnifrons_domain::publication::ArtifactApprovalId,
    ) -> Self {
        Self {
            publication_id: record.publication_id,
            approval_id,
            digest: record.digest,
        }
    }
}

/// One transaction's mutable context: the ports, the subject, and the
/// event sink.
struct Transaction<'a, 'b> {
    ports: PublishPorts<'a>,
    subject: Subject,
    on_state: &'b mut dyn FnMut(StateEvent),
}

impl Transaction<'_, '_> {
    fn now(&self) -> SystemTime {
        self.ports.clock.now()
    }

    fn emit(&mut self, state: ArtifactState, provider_state: Option<ProviderState>) {
        self.emit_with_reason(state, provider_state, None);
    }

    fn emit_with_reason(
        &mut self,
        state: ArtifactState,
        provider_state: Option<ProviderState>,
        provider_reason: Option<String>,
    ) {
        (self.on_state)(StateEvent {
            publication_id: self.subject.publication_id,
            state,
            provider_state,
            provider_reason,
        });
    }

    /// Journal one step for this transaction's publication.
    fn journal(
        &mut self,
        step: JournalStep,
        outcome: StepOutcome,
        reason: Option<&str>,
        record: Option<CatalogRecord>,
        recovery: Option<ContentDigest>,
    ) -> Result<(), PublishError> {
        let entry = JournalEntry::Step(Box::new(StepEntry {
            publication_id: self.subject.publication_id,
            approval_id: self.subject.approval_id,
            step,
            outcome,
            digest: self.subject.digest,
            reason: reason.map(str::to_string),
            at: self.now(),
            record,
            recovery,
        }));
        self.ports.journal.append(&entry)?;
        Ok(())
    }

    /// A failure step: journaled, emitted, returned.
    fn fail(
        &mut self,
        step: JournalStep,
        state: ArtifactState,
        reason: &str,
        recovery: Option<ContentDigest>,
        error: PublishError,
    ) -> PublishError {
        if let Err(journal_error) =
            self.journal(step, StepOutcome::Failed, Some(reason), None, recovery)
        {
            return journal_error;
        }
        self.emit(state, None);
        error
    }

    /// HAP-001-R23: the request repeats an existing record. The display
    /// name becomes an alias when it differs; nothing else is written.
    fn duplicate(&mut self, approval: &ArtifactApproval, existing: CatalogRecord) -> PublishError {
        acknowledge_duplicate(
            &mut *self.ports.catalog,
            &mut *self.ports.journal,
            self.ports.clock,
            self.subject,
            approval,
            existing,
            &mut *self.on_state,
        )
    }

    /// Whether the copy at `record`'s locator still verifies against its
    /// digest.
    fn copy_verifies(&self, record: &CatalogRecord) -> bool {
        let Some(locator) = &record.provider.locator else {
            return false;
        };
        let Ok(mut copy) = self.ports.provider.open_published(locator) else {
            return false;
        };
        match self.ports.hasher.digest_reader(&mut *copy) {
            Ok((digest, size)) => digest == record.digest && size == record.size,
            Err(_) => false,
        }
    }

    /// Step 4 re-taken on the held handle: a regular file with a link
    /// count of one, from the handle's own metadata, never the path
    /// (HAP-001-R15, R20).
    fn verify_handle_facts(&mut self, source: &CandidateSource) -> Result<(), PublishError> {
        let metadata = source.handle.metadata().map_err(|_| {
            self.fail(
                JournalStep::OutboxEscape,
                ArtifactState::OutboxEscape,
                "handle-metadata-unreadable",
                None,
                PublishError::OutboxEscape { recovery: None },
            )
        })?;
        if !metadata.file_type().is_file() {
            return Err(self.fail(
                JournalStep::OutboxEscape,
                ArtifactState::OutboxEscape,
                "not-a-regular-file",
                None,
                PublishError::OutboxEscape { recovery: None },
            ));
        }
        if let Some(count) = link_count(&metadata)
            && count > 1
        {
            return Err(self.fail(
                JournalStep::OutboxLinked,
                ArtifactState::OutboxLinked,
                "link-count-above-one",
                None,
                PublishError::OutboxLinked { link_count: count },
            ));
        }
        Ok(())
    }

    /// HAP-001-R18: the path must still name the handle's file before a
    /// byte moves; otherwise the held bytes become a recovery entry and the
    /// outcome is `outbox-escape`. An unverifiable identity (the disclosed
    /// Windows residual) lets the copy proceed from the handle.
    fn verify_path_identity(&mut self, source: &mut CandidateSource) -> Result<(), PublishError> {
        let identity = self.ports.entry_ops.identity(
            &source.dir,
            &source.dir_path,
            &source.file_name,
            &source.handle,
        );
        let reason = match identity {
            EntryIdentity::SameFile | EntryIdentity::Unverifiable => return Ok(()),
            EntryIdentity::Missing => "path-no-longer-exists",
            EntryIdentity::DifferentFile => "path-names-a-different-file",
        };
        let recovery = write_recovery_entry(
            self.ports.work_area,
            self.ports.hasher,
            &mut source.handle,
            &self.subject.digest,
        )
        .ok();
        Err(self.fail(
            JournalStep::OutboxEscape,
            ArtifactState::OutboxEscape,
            reason,
            recovery,
            PublishError::OutboxEscape { recovery },
        ))
    }

    /// Step 7: the copy, streamed from the held handle and digested from
    /// the same bytes (HAP-001-R16, R17), then re-read and compared
    /// (HAP-001-R21). Returns the locator of a verified copy.
    fn copy_from_handle(
        &mut self,
        approval: &ArtifactApproval,
        source: &mut CandidateSource,
    ) -> Result<omnifrons_domain::publication::ProviderLocator, PublishError> {
        let mut staged = self
            .ports
            .provider
            .stage(&self.subject.publication_id)
            .map_err(PublishError::Provider)?;
        source
            .handle
            .seek(SeekFrom::Start(0))
            .map_err(|_| PublishError::Provider(BlobStoreError::ReadFailed))?;
        let streamed = {
            let mut tee = Tee {
                source: &mut source.handle,
                sink: &mut *staged,
            };
            self.ports.hasher.digest_reader(&mut tee)
        };
        let Ok((digest, size)) = streamed else {
            staged.abort();
            return Err(PublishError::Provider(BlobStoreError::WriteFailed));
        };
        if digest != approval.digest || size != approval.size {
            staged.abort();
            return Err(self.fail(
                JournalStep::IntegrityMismatch,
                ArtifactState::IntegrityMismatch,
                IntegrityReason::SourceDigestChanged.as_str(),
                None,
                PublishError::IntegrityMismatch {
                    reason: IntegrityReason::SourceDigestChanged,
                },
            ));
        }
        let locator = staged.commit().map_err(PublishError::Provider)?;

        let verified = self
            .ports
            .provider
            .open_published(&locator)
            .ok()
            .and_then(|mut copy| self.ports.hasher.digest_reader(&mut *copy).ok())
            .is_some_and(|(read_back, read_size)| {
                read_back == approval.digest && read_size == approval.size
            });
        if !verified {
            // Discard the copy; the entry is preserved. A discard failure
            // changes nothing about the outcome.
            let _ = self.ports.provider.discard(&locator);
            return Err(self.fail(
                JournalStep::IntegrityMismatch,
                ArtifactState::IntegrityMismatch,
                IntegrityReason::PublishedCopyDiffers.as_str(),
                None,
                PublishError::IntegrityMismatch {
                    reason: IntegrityReason::PublishedCopyDiffers,
                },
            ));
        }
        Ok(locator)
    }

    /// HAP-001-R31: an entry over the provider adapter's declared object
    /// limit is refused before any byte is copied, journaled as a refusal
    /// with the `over-limit` reason; nothing is truncated or split.
    fn refuse_over_limit(&mut self, approval: &ArtifactApproval) -> Result<(), PublishError> {
        let Some(limit) = self.ports.provider.capabilities().object_limit else {
            return Ok(());
        };
        if approval.size <= limit {
            return Ok(());
        }
        Err(self.fail(
            JournalStep::Refused,
            ArtifactState::Refused,
            OVER_LIMIT_REASON,
            None,
            PublishError::OverLimit {
                limit,
                size: approval.size,
            },
        ))
    }

    /// Steps 4 through 7 on the held handle: identity facts, the
    /// path-still-names-the-handle check, the copy with its digest, and
    /// the read-back. Ends with the `published-local` record journaled.
    fn publish_from_handle(
        &mut self,
        approval: &ArtifactApproval,
        source: &mut CandidateSource,
    ) -> Result<CatalogRecord, PublishError> {
        self.refuse_over_limit(approval)?;
        self.verify_handle_facts(source)?;
        self.verify_path_identity(source)?;
        let locator = self.copy_from_handle(approval, source)?;
        let record = build_record(approval, self.ports.provider, locator, self.now());
        self.journal(
            JournalStep::PublishedLocal,
            StepOutcome::Ok,
            None,
            Some(record.clone()),
            None,
        )?;
        self.emit(ArtifactState::PublishedLocal, None);
        Ok(record)
    }

    /// Step 8: register `record`; a failure is `registration-pending`,
    /// recoverable (HAP-001-R29), never an error.
    fn register(
        &mut self,
        mut record: CatalogRecord,
        reason: Option<&str>,
    ) -> Result<Published, PublishError> {
        // The `registered` transition is written to the Catalog and kept on
        // the returned record only once the write succeeded (R3-002): a
        // record that is `registration-pending` carries no transition to a
        // state it never reached.
        let mut registered_record = record.clone();
        registered_record.transition(ArtifactState::Registered, self.now());
        let registered = match self.ports.catalog.register(registered_record.clone()) {
            // Already there (a resume that raced a completed registration):
            // idempotent, never a second record.
            Ok(()) | Err(CatalogStoreError::Duplicate) => true,
            Err(_) => false,
        };
        if !registered {
            self.journal(
                JournalStep::RegistrationPending,
                StepOutcome::Failed,
                Some("catalog-write-failed"),
                None,
                None,
            )?;
            self.emit(ArtifactState::RegistrationPending, None);
            record.state = ArtifactState::RegistrationPending;
            return Ok(Published {
                record,
                state: ArtifactState::RegistrationPending,
                reference: None,
                cleanup: CleanupOutcome::Deferred("registration-pending".to_string()),
                provider: None,
                provider_recorded: true,
            });
        }
        self.journal(JournalStep::Registered, StepOutcome::Ok, reason, None, None)?;
        self.emit_with_reason(
            ArtifactState::Registered,
            Some(registered_record.provider.state),
            registered_record.provider.reason.clone(),
        );
        let reference = registered_record.reference();
        Ok(Published {
            record: registered_record,
            state: ArtifactState::Registered,
            reference,
            cleanup: CleanupOutcome::Deferred("not-attempted".to_string()),
            provider: None,
            provider_recorded: true,
        })
    }

    /// Step 9 for a registered `published`: the explicit upload, then the
    /// confirmation (HAP-001-R25), recorded on `published.provider`,
    /// journaled as `provider-upload`, and appended to the Catalog when it
    /// differs from what the record says. A failed append is reported on
    /// `published.provider_recorded` and never undoes the copy or the
    /// record (the same tolerance as `registration-pending`, HAP-001-R29);
    /// a failed journal line is dropped for the same reason: the Catalog
    /// is the truth and the retry is the recovery. A `pending` outcome is
    /// what the `registered` event already carried, so it emits nothing
    /// new; every other outcome is emitted as its own state event
    /// (HAP-001-R35).
    fn provider_step(&mut self, published: &mut Published) {
        let Some(locator) = published.record.provider.locator.clone() else {
            return;
        };
        let outcome = run_provider_step(self.ports.provider, &locator);
        self.finish_provider_step(published, outcome);
    }

    /// The journal, Catalog and event half of step 9, for an `outcome` the
    /// transfer already produced (inline by [`Self::provider_step`], or off
    /// the caller's lock by [`transfer_retained_copy`]). A recorded
    /// confirmation moves `published.state` with the record, so the
    /// returned result and the record agree.
    fn finish_provider_step(&mut self, published: &mut Published, outcome: ProviderOutcome) {
        let change = outcome.state_change(self.now());
        let _ = self.journal(
            JournalStep::ProviderUpload,
            outcome.step_outcome(),
            outcome.reason(),
            None,
            None,
        );
        if !change.matches(&published.record.provider) {
            match self
                .ports
                .catalog
                .record_provider_state(&published.record.publication_id, change.clone())
            {
                Ok(()) => {
                    published.record.apply_provider_state(&change);
                    published.state = published.record.state;
                }
                Err(_) => published.provider_recorded = false,
            }
        }
        if !matches!(outcome, ProviderOutcome::Pending { .. }) {
            self.emit_with_reason(
                outcome.artifact_state(),
                Some(outcome.provider_state()),
                outcome.reason().map(str::to_string),
            );
        }
        published.provider = Some(outcome);
    }

    /// Step 10 for a source this transaction must not remove: the
    /// deferral is journaled with its fixed reason, exactly as
    /// [`Transaction::cleanup`] journals its own.
    fn defer_cleanup(&mut self, reason: &str) -> Result<CleanupOutcome, PublishError> {
        self.journal(
            JournalStep::Cleanup,
            StepOutcome::Deferred,
            Some(reason),
            None,
            None,
        )?;
        Ok(CleanupOutcome::Deferred(reason.to_string()))
    }

    /// Step 10: remove the entry only now that both steps are verified,
    /// and only while the path still names the handle's file
    /// (HAP-001-R28); otherwise defer, journaled, never silent.
    fn cleanup(&mut self, source: &CandidateSource) -> Result<CleanupOutcome, PublishError> {
        let identity = self.ports.entry_ops.identity(
            &source.dir,
            &source.dir_path,
            &source.file_name,
            &source.handle,
        );
        let outcome = match identity {
            EntryIdentity::SameFile => {
                match self
                    .ports
                    .entry_ops
                    .unlink(&source.dir, &source.dir_path, &source.file_name)
                {
                    Ok(()) => CleanupOutcome::Removed,
                    Err(_) => CleanupOutcome::Deferred("unlink-failed".to_string()),
                }
            }
            EntryIdentity::DifferentFile => {
                CleanupOutcome::Deferred("entry-changed-after-publication".to_string())
            }
            EntryIdentity::Missing => CleanupOutcome::Deferred("entry-missing".to_string()),
            EntryIdentity::Unverifiable => {
                CleanupOutcome::Deferred("identity-check-unavailable".to_string())
            }
        };
        match &outcome {
            CleanupOutcome::Removed => {
                self.journal(JournalStep::Cleanup, StepOutcome::Ok, None, None, None)?;
            }
            CleanupOutcome::Deferred(reason) => {
                let reason = reason.clone();
                self.journal(
                    JournalStep::Cleanup,
                    StepOutcome::Deferred,
                    Some(&reason),
                    None,
                    None,
                )?;
            }
        }
        Ok(outcome)
    }
}

/// HAP-001-R23's acknowledgement of an existing record: the display name
/// is added as an alias when it differs, the `duplicate-publication` step
/// is journaled, the state is emitted, and the error the transaction
/// returns for it is built. Shared by the transaction and by
/// [`acknowledge_registered`].
fn acknowledge_duplicate(
    catalog: &mut dyn CatalogStore,
    journal: &mut dyn PublicationJournal,
    clock: &dyn Clock,
    subject: Subject,
    approval: &ArtifactApproval,
    mut existing: CatalogRecord,
    on_state: &mut dyn FnMut(StateEvent),
) -> PublishError {
    if !existing.names.contains(&approval.display_name) {
        if let Err(error) =
            catalog.add_alias(&existing.publication_id, approval.display_name.clone())
        {
            return PublishError::Catalog(error);
        }
        existing.names.push(approval.display_name.clone());
    }
    let entry = JournalEntry::Step(Box::new(StepEntry {
        publication_id: subject.publication_id,
        approval_id: subject.approval_id,
        step: JournalStep::DuplicatePublication,
        outcome: StepOutcome::Ok,
        digest: subject.digest,
        reason: Some("existing-record-acknowledged".to_string()),
        at: clock.now(),
        record: None,
        recovery: None,
    }));
    if let Err(error) = journal.append(&entry) {
        return PublishError::Journal(error);
    }
    on_state(StateEvent {
        publication_id: subject.publication_id,
        state: ArtifactState::DuplicatePublication,
        provider_state: Some(existing.provider.state),
        provider_reason: existing.provider.reason.clone(),
    });
    PublishError::DuplicatePublication {
        existing: Box::new(existing),
    }
}

/// HAP-001-R23 before any entry is touched: when `approval`'s publication
/// identity is already registered in `catalog`, the existing record is
/// acknowledged exactly as the transaction would acknowledge it -- alias,
/// journal step, `duplicate-publication` event -- and the error the
/// transaction would return comes back as `Some`; `None` when nothing is
/// registered yet. A caller runs this before acquiring a handle, so a
/// repeat of a completed publication is a duplicate even when its outbox
/// entry is long gone.
///
/// # Errors
///
/// Returns [`PublishError::Catalog`] if the Catalog cannot be read.
pub fn acknowledge_registered(
    catalog: &mut dyn CatalogStore,
    journal: &mut dyn PublicationJournal,
    clock: &dyn Clock,
    approval: &ArtifactApproval,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<Option<PublishError>, PublishError> {
    let existing = catalog
        .find(&approval.publication_id)
        .map_err(PublishError::Catalog)?;
    match existing {
        None => Ok(None),
        Some(existing) => Ok(Some(acknowledge_duplicate(
            catalog,
            journal,
            clock,
            Subject::of(approval),
            approval,
            existing,
            on_state,
        ))),
    }
}

/// Run the publication transaction for `approval` over `source`.
///
/// # Errors
///
/// Returns [`PublishError`] for every way the transaction ends with
/// nothing registered; a registration failure after a verified
/// `published-local` is not an error but an `Ok` whose `state` is
/// `registration-pending`.
pub fn publish(
    ports: PublishPorts<'_>,
    approval: &ArtifactApproval,
    source: CandidateSource,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<Published, PublishError> {
    publish_with(ports, approval, source, on_state, true)
}

/// [`publish`] stopped after registration: steps 1 to 8 and the outbox
/// cleanup run, step 9 does not. `published.provider` is `None` and the
/// record still reads the state it was registered with. The caller runs
/// the transfer when it chooses (off its own locks, through
/// [`transfer_retained_copy`]) and records its outcome with
/// [`settle_provider_step`].
///
/// # Errors
///
/// As [`publish`].
pub fn publish_registered(
    ports: PublishPorts<'_>,
    approval: &ArtifactApproval,
    source: CandidateSource,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<Published, PublishError> {
    publish_with(ports, approval, source, on_state, false)
}

/// Record step 9's `outcome` for the `published` result of
/// [`publish_registered`]: journaled as `provider-upload`, appended to the
/// Catalog when it differs from the record, emitted as a state event, and
/// applied to `published` (its record, `state` and `provider`). The same
/// bookkeeping the inline step does; nothing here touches the provider.
/// Does nothing for a result that is not `registered`.
pub fn settle_provider_step(
    ports: PublishPorts<'_>,
    approval: &ArtifactApproval,
    published: &mut Published,
    outcome: ProviderOutcome,
    on_state: &mut dyn FnMut(StateEvent),
) {
    if published.state != ArtifactState::Registered {
        return;
    }
    let mut transaction = Transaction {
        ports,
        subject: Subject::of(approval),
        on_state,
    };
    transaction.finish_provider_step(published, outcome);
}

fn publish_with(
    ports: PublishPorts<'_>,
    approval: &ArtifactApproval,
    mut source: CandidateSource,
    on_state: &mut dyn FnMut(StateEvent),
    run_provider: bool,
) -> Result<Published, PublishError> {
    // HAP-001-R7: the work area is re-checked before it is used for
    // anything -- before the journal is even read.
    ports.work_area.check(ports.workspaces)?;
    let entries = ports.journal.replay()?;
    let mut transaction = Transaction {
        ports,
        subject: Subject::of(approval),
        on_state,
    };

    // HAP-001-R23, R29: is this a duplicate, a resume, or a fresh start?
    let existing = transaction
        .ports
        .catalog
        .find(&approval.publication_id)
        .map_err(PublishError::Catalog)?;
    if let Some(existing) = existing {
        return Err(transaction.duplicate(approval, existing));
    }
    let record = match resume_point(&entries, &approval.publication_id) {
        ResumePoint::PublishedLocal(record) if transaction.copy_verifies(&record) => *record,
        // `Registered` in the journal but absent from the Catalog (the
        // project's records were reset), or a copy that no longer
        // verifies: publish again from the held handle.
        ResumePoint::Registered | ResumePoint::PublishedLocal(_) | ResumePoint::NotStarted => {
            transaction.publish_from_handle(approval, &mut source)?
        }
    };

    let mut published = transaction.register(record, None)?;
    if published.state == ArtifactState::Registered {
        if run_provider {
            transaction.provider_step(&mut published);
        }
        published.cleanup = if approval.source == ApprovalSource::Outbox {
            transaction.cleanup(&source)?
        } else {
            // HAP-001-R18, R28: a recovery entry is the preserved copy of
            // what was digested and approved. Registering those bytes does
            // not make the preserved copy disposable, and this contract
            // defines no deletion path for one -- HAP-001-R39 makes
            // MRP-001's tombstone the only way a registered artifact goes
            // away. Deferred, journaled, never silent.
            transaction.defer_cleanup(RECOVERY_ENTRY_RETAINED)?
        };
    }
    Ok(published)
}

/// On start, resume every publication of `project` whose journal shows a
/// verified `published-local` without a registration (HAP-001-R29): the
/// copy is re-verified and the record the journal carries is registered;
/// no second copy is made and no completed step is repeated. The outbox
/// entry is left in place -- no handle survives a restart, so its removal
/// is deferred and journaled, never silent.
///
/// Step 9 runs for each publication as soon as it is registered, so an
/// error for a later publication loses no outcome: the earlier ones are
/// already recorded, and only this function's return value is discarded.
///
/// # Errors
///
/// Returns [`PublishError::WorkAreaInvalid`] if the work area fails its
/// re-check, or [`PublishError::Journal`] if the journal cannot be read or
/// written.
pub fn recover(
    ports: PublishPorts<'_>,
    project: &ProjectIdentity,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<Vec<Published>, PublishError> {
    let pass = recover_with(ports, project, on_state, true)?;
    if let Some(error) = pass.error {
        return Err(error);
    }
    Ok(pass
        .registered
        .into_iter()
        .map(|recovered| recovered.published)
        .collect())
}

/// One publication [`recover_registered`] registered: the result as
/// registered (step 9 not run) and the approval id its `published-local`
/// step carried, which [`settle_recovered_provider_step`] needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredRegistration {
    /// The registered result; `published.provider` is `None` while its
    /// transfer has not been settled.
    pub published: Published,
    /// The approval that authorized the recovered publication.
    pub approval_id: omnifrons_domain::publication::ArtifactApprovalId,
}

/// What a recovery pass registered, and the error that ended it early.
#[derive(Debug)]
pub struct RecoveryPass {
    /// Every publication registered before the pass ended, in journal
    /// order. Each one still awaits (or has had) its step 9, whether or not
    /// the pass ended in an error.
    pub registered: Vec<RecoveredRegistration>,
    /// The journal error that stopped the pass, if any. The publications
    /// after the one that failed were not visited; a later pass resumes
    /// them.
    pub error: Option<PublishError>,
}

/// [`recover`] stopped after registration: every waiting publication is
/// verified and registered and its cleanup deferral journaled, but step 9
/// does not run. The caller runs the transfer of each result whose `state`
/// is `registered` when it chooses (off its own locks, through
/// [`transfer_retained_copy`]) and records its outcome with
/// [`settle_recovered_provider_step`], one publication at a time.
///
/// A journal error for one publication ends the pass but does not discard
/// the publications registered before it: they come back in
/// [`RecoveryPass::registered`] next to the error, so the caller can still
/// give each its step 9 and then surface the error.
///
/// # Errors
///
/// Returns [`PublishError::WorkAreaInvalid`] if the work area fails its
/// re-check, or [`PublishError::Journal`] if the journal cannot be read:
/// nothing was registered then.
pub fn recover_registered(
    ports: PublishPorts<'_>,
    project: &ProjectIdentity,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<RecoveryPass, PublishError> {
    recover_with(ports, project, on_state, false)
}

/// Record step 9's `outcome` for a [`RecoveredRegistration`]: the
/// bookkeeping of [`settle_provider_step`], for a publication that
/// [`recover_registered`] resumed (it has no [`ArtifactApproval`], only the
/// approval id its journal carries). Nothing here touches the provider.
/// Does nothing for a result that is not `registered`.
pub fn settle_recovered_provider_step(
    ports: PublishPorts<'_>,
    recovered: &mut RecoveredRegistration,
    outcome: ProviderOutcome,
    on_state: &mut dyn FnMut(StateEvent),
) {
    if recovered.published.state != ArtifactState::Registered {
        return;
    }
    let mut transaction = Transaction {
        subject: Subject::of_record(&recovered.published.record, recovered.approval_id),
        ports,
        on_state,
    };
    transaction.finish_provider_step(&mut recovered.published, outcome);
}

fn recover_with(
    ports: PublishPorts<'_>,
    project: &ProjectIdentity,
    on_state: &mut dyn FnMut(StateEvent),
    run_provider: bool,
) -> Result<RecoveryPass, PublishError> {
    ports.work_area.check(ports.workspaces)?;
    let entries = ports.journal.replay()?;
    let pending: Vec<_> = crate::publication_journal::pending_registrations(&entries)
        .into_iter()
        .filter(|(record, _)| record.provenance.scope_id == *project)
        .collect();
    let Some((first, first_approval)) = pending.first() else {
        return Ok(RecoveryPass {
            registered: Vec::new(),
            error: None,
        });
    };
    // One transaction context for every resumed publication: the ports
    // move in once, and the subject is set per publication below.
    let mut transaction = Transaction {
        ports,
        subject: Subject::of_record(first, *first_approval),
        on_state,
    };
    let mut pass = RecoveryPass {
        registered: Vec::new(),
        error: None,
    };
    for (record, approval_id) in pending {
        transaction.subject = Subject::of_record(&record, approval_id);
        if let Err(error) = resume_one(
            &mut transaction,
            record,
            approval_id,
            run_provider,
            &mut pass.registered,
        ) {
            // The publications registered so far stand and are returned;
            // the ones after this are left for the next pass.
            pass.error = Some(error);
            break;
        }
    }
    Ok(pass)
}

/// Resume one pending registration for [`recover_with`]. A publication
/// that was registered is pushed onto `registered` even when the cleanup
/// deferral then fails to journal: the registration stands, so it still
/// gets its step 9.
fn resume_one(
    transaction: &mut Transaction<'_, '_>,
    record: CatalogRecord,
    approval_id: omnifrons_domain::publication::ArtifactApprovalId,
    run_provider: bool,
    registered: &mut Vec<RecoveredRegistration>,
) -> Result<(), PublishError> {
    if !transaction.copy_verifies(&record) {
        // The retained entry needs a fresh handle and a fresh approval
        // (HAP-001-R29); recorded, not repaired here.
        transaction.journal(
            JournalStep::IntegrityMismatch,
            StepOutcome::Failed,
            Some("published-copy-unverifiable-after-restart"),
            None,
            None,
        )?;
        transaction.emit(ArtifactState::IntegrityMismatch, None);
        return Ok(());
    }
    let mut published = transaction.register(record, Some("resumed-after-restart"))?;
    let mut deferred = Ok(());
    if published.state == ArtifactState::Registered {
        if run_provider {
            transaction.provider_step(&mut published);
        }
        deferred = transaction.journal(
            JournalStep::Cleanup,
            StepOutcome::Deferred,
            Some("no-handle-after-restart"),
            None,
            None,
        );
        if deferred.is_ok() {
            published.cleanup = CleanupOutcome::Deferred("no-handle-after-restart".to_string());
        }
    }
    registered.push(RecoveredRegistration {
        published,
        approval_id,
    });
    deferred
}

/// Journal a failure decided before the transaction could start (a
/// re-opened entry whose facts changed, an entry that cannot be approved
/// in its state): the same step shape as the transaction's own failures.
///
/// # Errors
///
/// Returns [`JournalError`] if the write did not complete.
pub fn journal_failure(
    journal: &mut dyn PublicationJournal,
    approval: &ArtifactApproval,
    step: JournalStep,
    reason: &str,
    at: SystemTime,
) -> Result<(), JournalError> {
    journal.append(&JournalEntry::Step(Box::new(StepEntry {
        publication_id: approval.publication_id,
        approval_id: approval.approval_id,
        step,
        outcome: StepOutcome::Failed,
        digest: approval.digest,
        reason: Some(reason.to_string()),
        at,
        record: None,
        recovery: None,
    })))
}

/// The path of the recovery entry named by `digest` under `work_area`,
/// for a caller that lists or removes recovery entries. Device-local.
#[must_use]
pub fn recovery_entry_path(work_area: &WorkAreaRoot, digest: &ContentDigest) -> PathBuf {
    work_area.recovery_dir().join(digest.to_hex())
}

/// Whether `path` names an existing recovery entry.
#[must_use]
pub fn recovery_entry_exists(path: &Path) -> bool {
    path.is_file()
}

/// Why an explicit provider retry did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryError {
    /// No record has this publication identity.
    Unknown,
    /// The record's provider state is not one a retry applies to
    /// (`pending`, `unavailable`, or the `unprovisioned-secret` pending);
    /// a `synced` record needs none and a `failed` one needs its cause
    /// changed first (HAP-001-R30).
    NotRetryable(ProviderState),
    /// The record has no provider locator to upload from.
    NoLocator,
    /// The retained device copy no longer matches the record's digest or
    /// size. Nothing was uploaded and nothing was recorded.
    IntegrityMismatch,
    /// This device holds no copy of the publication to upload. Nothing was
    /// uploaded and nothing was recorded, so the shared Catalog keeps the
    /// record retryable for the device that holds the copy.
    NoLocalCopy,
    /// The object at the record's locator is larger than the record's size.
    /// Nothing was uploaded and nothing was recorded.
    ObjectTooLarge,
    /// The Catalog could not be read.
    Catalog(CatalogStoreError),
    /// The upload ran and ended as the carried outcome, but the Catalog
    /// could not record it: it still reads the earlier state. The outcome
    /// was emitted as a state event.
    NotRecorded(ProviderOutcome),
}

/// The ports an explicit provider retry runs over.
pub struct RetryPorts<'a> {
    /// SHA-256 over the retained copy, read back before the upload.
    pub hasher: &'a dyn ContentHasher,
    /// The provider adapter for the record's asset root.
    pub provider: &'a dyn BlobStorePort,
    /// The project's Catalog: read for the record, and appended to with the
    /// retry's outcome (`CatalogStore::record_provider_state` takes `&self`).
    pub catalog: &'a dyn CatalogStore,
    /// Whether this device once held the verified bytes (its journal says
    /// `published-local`, or a hydrate here recorded them). Only then can a
    /// copy that is missing both here and at the remote be a broken locator:
    /// on a device that never held the bytes, the same observation is
    /// "another device has not uploaded yet", which that device can still
    /// do, so the record is never failed from here.
    pub held_here: bool,
}

/// HAP-001-R30: re-run step 9 (`upload`, then `confirm`) for an already
/// registered record whose provider state is `pending` or `unavailable`
/// (`unprovisioned-secret` is a `pending` with its own reason). Only an
/// explicit user action calls this; nothing in this crate does. The
/// outcome is emitted as a state event when it is not `pending` or when
/// it changes the record's provider state (an `unavailable` record that
/// ends `pending` is a transition the surface has not seen), appended to
/// the Catalog when it differs from the record's state, and returned.
/// The retained device copy is reverified against the record's digest and
/// size before anything is uploaded ([`transfer_retained_copy`]).
///
/// # Errors
///
/// Returns [`RetryError`] when the record is unknown, in a state no retry
/// applies to, without a locator, or the Catalog cannot be read; and
/// [`RetryError::NotRecorded`] with the observed outcome when the append
/// failed.
pub fn retry_provider_upload(
    ports: &RetryPorts<'_>,
    id: &PublicationIdentity,
    on_state: &mut dyn FnMut(StateEvent),
) -> Result<ProviderOutcome, RetryError> {
    let record = ports
        .catalog
        .find(id)
        .map_err(RetryError::Catalog)?
        .ok_or(RetryError::Unknown)?;
    if !matches!(
        record.provider.state,
        ProviderState::Pending | ProviderState::Unavailable
    ) {
        return Err(RetryError::NotRetryable(record.provider.state));
    }
    let outcome = match transfer_retained_copy(ports.provider, ports.hasher, &record) {
        Ok(outcome) => outcome,
        // A copy this device held, now gone here and at the remote, is
        // terminal: the locator resolves nowhere, so the record ends
        // `provider-failed` / `locator-broken` instead of staying retryable
        // forever. A device that never held it refuses locally.
        Err(TransferRefusal::CopyGone) if ports.held_here => ProviderOutcome::LocatorBroken,
        Err(TransferRefusal::CopyGone | TransferRefusal::NoLocalCopy) => {
            return Err(RetryError::NoLocalCopy);
        }
        Err(TransferRefusal::NoLocator) => return Err(RetryError::NoLocator),
        Err(TransferRefusal::IntegrityMismatch) => return Err(RetryError::IntegrityMismatch),
        Err(TransferRefusal::ObjectTooLarge) => return Err(RetryError::ObjectTooLarge),
    };
    // `RetryPorts` carries no clock and its shape is fixed for the shell, so
    // the retry stamps its own observation, as the store stamps an alias.
    let change = outcome.state_change(SystemTime::now());
    let recorded = change.matches(&record.provider)
        || ports
            .catalog
            .record_provider_state(&record.publication_id, change)
            .is_ok();
    if !matches!(outcome, ProviderOutcome::Pending { .. })
        || outcome.provider_state() != record.provider.state
    {
        on_state(StateEvent {
            publication_id: record.publication_id,
            state: outcome.artifact_state(),
            provider_state: Some(outcome.provider_state()),
            provider_reason: outcome.reason().map(str::to_string),
        });
    }
    if recorded {
        Ok(outcome)
    } else {
        Err(RetryError::NotRecorded(outcome))
    }
}
