//! The publication commands (spike slice 5b, HAP-001 § Publication
//! transaction): `artifact_approve`, `artifact_publish`, and
//! `publications_list`, registered next to the outbox commands. Each is a
//! thin wrapper over a pure body tested here without a Tauri runtime --
//! [`approve_candidate`], [`publish_approved`], [`publications_for`] --
//! that composes the application transaction (`omnifrons_app::publication`)
//! with the real adapters: the JSONL journal under the product work area,
//! the JSONL Catalog under the project's `.omnifrons/`, the dev-mode
//! local-directory provider under the device's asset roots, SHA-256, and
//! the by-handle entry ops.
//!
//! The device paths never cross IPC (HAP-001-R5): a command returns
//! logical identities, states, and the portable reference only.
//!
//! As of spike slice 5c an entry the whole-outbox inventory listed -- at
//! the outbox root, or under a run subdirectory no remembered run's
//! inventory covers -- is approvable too (`artifact_approve` with `runId:
//! null`): the entry is re-opened once at approval time under the
//! single-handle discipline, the approval binds the facts taken from that
//! handle, the handle is held for the publication under the same D22 cap
//! as a run entry's, and the record carries `producer: unattributed` with
//! the run subdirectory, when there was one, as a location fact only
//! (HAP-001-R11, R12, R17, R22, R36).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use omnifrons_adapters::{
    FsCandidateProber, FsOutboxEntryOps, JsonlCatalogStore, JsonlPublicationJournal,
    LocalDirBlobStore, ProtonDriveCliBlobStore, Sha2Hasher,
};
use omnifrons_app::blob_store::{BlobStoreError, BlobStorePort, DestinationError, DeviceAssetPath};
use omnifrons_app::catalog_store::{CatalogStore as _, CatalogStoreError};
use omnifrons_app::content_hasher::{
    ContentHasher, derive_artifact_approval_id, derive_project_identity,
    derive_publication_identity,
};
use omnifrons_app::outbox_policy::{ArtifactClassifier as _, OutboxPolicyStore as _};
use omnifrons_app::publication::{
    CandidateSource, ProviderOutcome, PublishError, PublishPorts, Published, RecoveredRegistration,
    StateEvent, TransferRefusal, acknowledge_registered, journal_failure, publish_registered,
    recover_registered, settle_provider_step, settle_recovered_provider_step,
    transfer_retained_copy,
};
use omnifrons_app::publication_journal::{
    JournalError, PublicationJournal as _, find_approval, pending_registrations,
};
use omnifrons_app::run_outbox::{
    CandidateProbe, CandidateProber as _, DirectoryHandle, OutboxInventory as _, PrepareError,
    RunOutboxPreparer as _,
};
use omnifrons_app::work_area::{WorkAreaError, WorkAreaRoot, canonical_outside_workspaces};
use omnifrons_domain::executable::{DeviceLocalUser, Sha256Digest};
use omnifrons_domain::outbox::{ArtifactClass, Attribution, CandidateState, OutboxPath, RunId};
use omnifrons_domain::publication::{
    ApprovalSource, ArtifactApproval, ArtifactApprovalId, ArtifactState, DisplayName, JournalEntry,
    JournalStep, ProjectIdentity, ProviderState, StepOutcome, derive_availability,
};
use omnifrons_supervisor::TokioProcessSupervisor;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager as _};

use crate::executable_state::SystemClock;
use crate::ipc::commands::{active_workspace, run_blocking, task_panicked};
use crate::ipc::dto::{
    ArtifactApprovalDto, ArtifactStateFrame, AvailabilityTag, PublicationDto, ShellError,
    ShellErrorCode, ShellErrorDetail,
};
use crate::outbox_state::{OutboxState, RunTable};
use crate::provider_state::{PROTON_CACHE_DIR, ProviderChoice};
use crate::publication_state::{CopyStamp, DeferredCopy, PublicationState, TransferGuard};

impl From<WorkAreaError> for ShellError {
    /// HAP-001-R7: a work area that resolves inside a registered workspace
    /// root, or cannot be used, refuses the operation.
    fn from(error: WorkAreaError) -> Self {
        let message = match error {
            WorkAreaError::InsideWorkspace => {
                "the product work area resolves inside a registered workspace root"
            }
            WorkAreaError::Unusable => "the product work area could not be used",
            WorkAreaError::NotOwnerOnly => "the product work area could not be made owner-only",
        };
        Self::new(ShellErrorCode::WorkAreaInvalid, message)
    }
}

impl From<JournalError> for ShellError {
    /// The publication journal is the work area's; a journal that cannot
    /// be read or written is a work area that cannot be used.
    fn from(error: JournalError) -> Self {
        let message = match error {
            JournalError::Unreadable => "the publication journal could not be read",
            JournalError::Corrupt => "the publication journal is corrupt",
            JournalError::WriteFailed => "the publication journal could not be written",
        };
        Self::new(ShellErrorCode::WorkAreaInvalid, message)
    }
}

impl From<DestinationError> for ShellError {
    /// HAP-001-R6, R14: no asset root, or a device asset path that resolves
    /// inside a registered workspace root or cannot be used.
    fn from(error: DestinationError) -> Self {
        let message = match error {
            DestinationError::Unconfigured => "the project declares no asset root",
            DestinationError::InsideWorkspace => {
                "the device asset path resolves inside a registered workspace root"
            }
            DestinationError::Unusable => "the device asset path could not be used",
        };
        Self::new(ShellErrorCode::DestinationInvalid, message)
    }
}

impl From<CatalogStoreError> for ShellError {
    /// A **corrupt** catalog is its own code as of spike slice 5e: it has
    /// lines a repair can name (`catalog_repair_preview`), where a catalog
    /// that could not be read or written at all has nothing to offer.
    /// Collapsing the two into `catalog-unavailable`, as slice 5b did,
    /// left the surface unable to tell "offer the repair" from "there is
    /// no repair to offer".
    fn from(error: CatalogStoreError) -> Self {
        match error {
            CatalogStoreError::Corrupt => Self::new(
                ShellErrorCode::CatalogCorrupt,
                "the catalog is corrupt; preview the repair to see which lines",
            ),
            CatalogStoreError::Unreadable => Self::new(
                ShellErrorCode::CatalogUnavailable,
                "the catalog could not be read",
            ),
            CatalogStoreError::WriteFailed => Self::new(
                ShellErrorCode::CatalogUnavailable,
                "the catalog could not be written",
            ),
            CatalogStoreError::Duplicate | CatalogStoreError::Unknown => Self::new(
                ShellErrorCode::CatalogUnavailable,
                "the catalog refused the record",
            ),
        }
    }
}

impl From<PublishError> for ShellError {
    /// Maps every way the transaction ends with nothing registered to its
    /// HAP-001 token; the message names the condition, never a path or a
    /// digest (the duplicate's ids travel in `detail`).
    fn from(error: PublishError) -> Self {
        match error {
            PublishError::WorkAreaInvalid => Self::from(WorkAreaError::InsideWorkspace),
            PublishError::OutboxEscape { recovery: Some(_) } => Self::new(
                ShellErrorCode::OutboxEscape,
                "the entry's path no longer names the approved file; the approved bytes were kept \
                 as a recovery entry",
            ),
            PublishError::OutboxEscape { recovery: None } => Self::new(
                ShellErrorCode::OutboxEscape,
                "the entry's path no longer names the approved file and no recovery entry could be \
                 written",
            ),
            PublishError::OutboxLinked { .. } => Self::new(
                ShellErrorCode::OutboxLinked,
                "the entry's link count is greater than one",
            ),
            PublishError::IntegrityMismatch { .. } => Self::new(
                ShellErrorCode::IntegrityMismatch,
                "the published copy did not verify against the approved digest; it was discarded \
                 and the entry preserved",
            ),
            PublishError::DuplicatePublication { existing } => Self::with_detail(
                ShellErrorCode::DuplicatePublication,
                "an artifact with this content is already registered for this project",
                ShellErrorDetail::DuplicatePublication {
                    publication_id: existing.publication_id.to_hex(),
                    catalog_id: existing.catalog_id.to_string(),
                },
            ),
            PublishError::OverLimit { limit, size } => Self::new(
                ShellErrorCode::OverLimit,
                &format!(
                    "over-limit: the entry is {size} bytes and the provider accepts at most \
                     {limit} bytes; nothing was copied"
                ),
            ),
            PublishError::Journal(error) => Self::from(error),
            PublishError::Catalog(error) => Self::from(error),
            PublishError::Provider(error) => Self::new(
                ShellErrorCode::DestinationInvalid,
                match error {
                    BlobStoreError::WriteFailed => {
                        "the published copy could not be written to the device asset path"
                    }
                    BlobStoreError::ReadFailed | BlobStoreError::NotFound => {
                        "the published copy could not be read back from the device asset path"
                    }
                    BlobStoreError::ForeignLocator => {
                        "the record's locator was not issued by this device's provider"
                    }
                    BlobStoreError::Unavailable => "the provider is unavailable; try again later",
                    BlobStoreError::Unprovisioned => {
                        "no provider session or credential is available"
                    }
                    BlobStoreError::Refused => "the provider refused the object",
                    // The user has to approve the binary again; a retry
                    // alone cannot help, so it is its own code rather than
                    // a destination fault.
                    BlobStoreError::Unapproved => return super::provider::provider_unapproved(),
                },
            ),
        }
    }
}

/// Whether any supervised process is running: the shell's view of the one
/// source `harness_stop` and `harness_observe` consult (renderer risk
/// review R1-001). The publication surface is frozen while it says so -- a
/// spike default the owner may relax (publishing a finished run's
/// candidates while another run streams is a legitimate future option); it
/// exists now so the renderer's frozen surface and the backend agree, and
/// direct IPC cannot bypass what the renderer refuses. TM-001-R1's facts
/// are re-verified by the transaction regardless of this guard.
pub trait RunActivity {
    /// `true` while at least one supervised process is `Running`.
    fn any_running(&self) -> bool;
}

impl RunActivity for TokioProcessSupervisor {
    fn any_running(&self) -> bool {
        !self.running_ids().is_empty()
    }
}

/// The fixed refusal while a run is active, shared with the guidance
/// installer's writing commands (spike slice 5c).
pub(crate) fn run_active() -> ShellError {
    ShellError::new(
        ShellErrorCode::RunActive,
        "a run is active; approve or publish once it has ended",
    )
}

/// `artifact_approve`'s request: the candidate named by the run whose
/// run-end inventory listed it -- or by no run at all, for an entry the
/// whole-outbox inventory listed (`runId: null`; spike slice 5c) -- its
/// outbox-relative name as `candidates_list` listed it, and its full
/// digest (HAP-001-R22: the approval binds identity facts, never a name
/// alone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveRequest {
    pub run_id: Option<String>,
    pub name: String,
    pub sha256: String,
}

pub(crate) fn invalid(message: &str) -> ShellError {
    ShellError::new(ShellErrorCode::InvalidRequest, message)
}

pub(crate) fn refused(message: &str) -> ShellError {
    ShellError::new(ShellErrorCode::Refused, message)
}

/// Where an outbox-relative name points: the run subdirectory it names as
/// a prefix, if any, and the entry's own file name within that directory
/// -- the shape the inventories build (`<run id>/<file>` one level down,
/// `<file>` at the outbox root; HAP-001 D20).
#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryLocation {
    under_run: Option<RunId>,
    file_name: String,
}

impl EntryLocation {
    /// Parse `name` as an inventory spells it: at most one `/`, a run id
    /// before it, and one file-name component that is not empty, `.`, or
    /// `..` and carries no separator on any platform.
    fn parse(name: &str) -> Option<Self> {
        let (under_run, file_name) = match name.split_once('/') {
            Some((prefix, rest)) => (Some(RunId::new(prefix).ok()?), rest),
            None => (None, name),
        };
        if matches!(file_name, "" | "." | "..") || file_name.contains(['/', '\\']) {
            return None;
        }
        Some(Self {
            under_run,
            file_name: file_name.to_string(),
        })
    }

    /// Where an approved entry sits: under the listing run's subdirectory
    /// when the approval names one, else where its name says.
    fn of(approval: &ArtifactApproval) -> Option<Self> {
        match &approval.run_id {
            Some(run_id) => {
                let prefix = format!("{run_id}/");
                let file_name = approval
                    .name
                    .strip_prefix(&prefix)
                    .unwrap_or(&approval.name);
                Some(Self {
                    under_run: Some(run_id.clone()),
                    file_name: file_name.to_string(),
                })
            }
            None => Self::parse(&approval.name),
        }
    }

    /// The entry's own name within its directory.
    fn file_name(&self) -> OsString {
        OsString::from(&self.file_name)
    }
}

/// Whether, and where, an approved entry's handle is held once the
/// approval is recorded.
enum Held {
    /// A listed entry: the run record holds the handle, or the D22 cap
    /// released it.
    ByRun(bool),
    /// A whole-outbox entry: the source re-opened at approval time, to be
    /// held by the table for the publication.
    Source(CandidateSource),
}

/// Approve the candidate `request` names for publication (HAP-001-R22,
/// D3): an explicit, per-artifact action bound to identity facts taken
/// from the entry's handle -- the run-end inventory's, when the request
/// names the run that listed it, or, for an entry the whole-outbox
/// inventory listed (`runId: null`; spike slice 5c), facts taken from the
/// entry re-opened once, now, under the single-handle discipline
/// (HAP-001-R15, R16, R20). The approval is the publication journal's
/// first entry for the publication, written under the work area after its
/// re-check (HAP-001-R7); a re-opened handle is then held for the
/// publication and counted against HAP-001 D22's cap (HAP-001-R17).
///
/// # Errors
///
/// `invalid-request` for a run, name, or digest that names nothing, or for
/// a whole-outbox request naming an entry of a run the table remembers
/// with its inventory; `refused` for an entry refused at validation, a
/// listed digest that does not match, or any class but `generated-heavy`;
/// `integrity-mismatch` when a re-opened entry's digest differs from the
/// request's; `outbox-escape` and `outbox-linked` when the re-opened entry
/// is not a regular file with a link count of one; `destination-invalid`
/// when the project's policy declares no asset root; `outbox-invalid` and
/// `outbox-unavailable` when the outbox cannot be opened for a re-open;
/// `work-area-invalid` when the work area fails its check or the journal
/// cannot be written.
pub fn approve_candidate(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    run_activity: &dyn RunActivity,
    now: SystemTime,
    request: &ApproveRequest,
) -> Result<ArtifactApprovalDto, ShellError> {
    // R1-001: one approve, publish, or list at a time per shell -- the
    // journal's replay-then-append is never interleaved.
    let _surface = publication.lock_surface();
    // The surface is frozen while a run is live (spike default; see
    // `RunActivity`).
    if run_activity.any_running() {
        return Err(run_active());
    }
    let digest = Sha256Digest::from_hex(&request.sha256)
        .ok_or_else(|| invalid("the digest is not 64 hex characters"))?;
    let hasher = Sha2Hasher::new();
    let project = derive_project_identity(&hasher, workspace);

    let (approval, held) = if let Some(token) = &request.run_id {
        let (approval, held_by_run) =
            approve_listed_entry(outbox, &hasher, &project, token, &request.name, digest, now)?;
        (approval, Held::ByRun(held_by_run))
    } else {
        let (approval, source) = approve_whole_outbox_entry(
            outbox,
            workspace,
            &hasher,
            &project,
            &request.name,
            digest,
            now,
        )?;
        (approval, Held::Source(source))
    };

    // HAP-001-R7: the work area is checked before anything is recorded.
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let mut journal = JsonlPublicationJournal::open(&work_area)?;
    // A derived id is never counted, so a collision -- the same publication
    // approved at the same instant -- is refused explicitly rather than
    // recorded twice, as the slice-2 approval store refuses its own.
    if find_approval(&journal.replay()?, approval.approval_id).is_some() {
        return Err(invalid(
            "an approval with this derived id is already recorded",
        ));
    }
    journal.append(&JournalEntry::Approved(Box::new(approval.clone())))?;
    let handle_held = match held {
        Held::ByRun(held) => held,
        Held::Source(source) => hold_for_publication(&outbox.runs, approval.approval_id, source),
    };
    Ok(ArtifactApprovalDto::from_approval(&approval, handle_held))
}

/// The run-inventory path: the candidate is looked up in the remembered
/// run's run-end inventory by its listed name, and the approval binds the
/// facts that inventory took from the entry's handle, with the launch's
/// provenance the record kept. Whether the record still holds the handle
/// rides back with the approval.
fn approve_listed_entry(
    outbox: &OutboxState,
    hasher: &dyn ContentHasher,
    project: &ProjectIdentity,
    token: &str,
    name: &str,
    digest: Sha256Digest,
    now: SystemTime,
) -> Result<(ArtifactApproval, bool), ShellError> {
    let run_id = RunId::new(token).map_err(|_| invalid("the run id is not valid"))?;
    let runs = crate::lock_recovery::lock(&outbox.runs, "runs");
    let record = runs
        .find_by_run_id(&run_id)
        .ok_or_else(|| invalid("no run with that id is remembered"))?;
    let candidates = record.candidates().ok_or_else(|| {
        invalid("the run has not ended yet, so its subdirectory has not been inventoried")
    })?;
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.entry.name == name)
        .ok_or_else(|| invalid("no candidate with that name is listed for the run"))?;
    if candidate.state != CandidateState::Candidate {
        return Err(refused(
            "the entry was refused at validation and cannot be approved",
        ));
    }
    if candidate.entry.digest != digest {
        return Err(refused(
            "the candidate's digest does not match the approval request",
        ));
    }
    if candidate.entry.class != ArtifactClass::GeneratedHeavy {
        return Err(refused(
            "only a generated-heavy candidate can be approved for publication",
        ));
    }
    let asset_root_id = record
        .policy()
        .asset_root_id()
        .cloned()
        .ok_or_else(|| ShellError::from(DestinationError::Unconfigured))?;
    let publication_id = derive_publication_identity(hasher, project, &digest);
    let file_name = name.strip_prefix(&format!("{run_id}/")).unwrap_or(name);
    let approval = ArtifactApproval {
        approval_id: derive_artifact_approval_id(hasher, &publication_id, now),
        publication_id,
        project: *project,
        run_id: Some(run_id),
        name: name.to_string(),
        display_name: DisplayName::sanitize(file_name),
        digest,
        size: candidate.entry.size,
        detected_type: candidate.entry.detected_type,
        class: candidate.entry.class,
        attribution: candidate.entry.attribution.clone(),
        asset_root_id,
        adapter_id: record.adapter_id().cloned(),
        executable_approval: record.executable_approval(),
        approver: DeviceLocalUser,
        approved_at: now,
        source: ApprovalSource::Outbox,
    };
    Ok((approval, candidate.handle.is_some()))
}

/// The whole-outbox path (`runId: null`; spike slice 5c): the entry named
/// relative to the outbox is re-opened once under the single-handle
/// discipline -- one no-follow open relative to the outbox (or run
/// subdirectory) handle, a regular file with a link count of one, the
/// digest from that handle, which must equal the request's -- and the
/// approval binds the facts so taken, as unattributed, with no run and no
/// launch provenance (HAP-001-R11, R15, R16, R20, R22). An entry of a run
/// the table remembers with its inventory is refused here: that
/// inventory's attribution and provenance are the ones to approve under.
/// Returns the approval and the source to hold for its publication.
fn approve_whole_outbox_entry(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    hasher: &dyn ContentHasher,
    project: &ProjectIdentity,
    name: &str,
    digest: Sha256Digest,
    now: SystemTime,
) -> Result<(ArtifactApproval, CandidateSource), ShellError> {
    let location = EntryLocation::parse(name)
        .ok_or_else(|| invalid("the entry name is not one the outbox inventory lists"))?;
    if let Some(run_id) = &location.under_run {
        let runs = crate::lock_recovery::lock(&outbox.runs, "runs");
        if runs
            .find_by_run_id(run_id)
            .is_some_and(|record| record.candidates().is_some())
        {
            return Err(invalid(
                "the entry belongs to a remembered run; approve it through that run id",
            ));
        }
    }
    let policy = outbox.policy_store.load(workspace)?;
    let asset_root_id = policy
        .asset_root_id()
        .cloned()
        .ok_or_else(|| ShellError::from(DestinationError::Unconfigured))?;
    let (dir, dir_path) = open_entry_directory(outbox, workspace, policy.outbox(), &location)?;
    let file_name = location.file_name();
    let regular = match FsCandidateProber::new().probe(&dir, &dir_path, &file_name) {
        CandidateProbe::Regular(regular) if regular.digest == digest => regular,
        CandidateProbe::Regular(_) => {
            return Err(ShellError::new(
                ShellErrorCode::IntegrityMismatch,
                "the entry's digest differs from the digest the request names; it changed since \
                 it was listed",
            ));
        }
        CandidateProbe::Escape(_) => {
            return Err(ShellError::new(
                ShellErrorCode::OutboxEscape,
                "the entry is not a regular file inside the outbox",
            ));
        }
        CandidateProbe::Linked { .. } => {
            return Err(ShellError::new(
                ShellErrorCode::OutboxLinked,
                "the entry's link count is greater than one",
            ));
        }
        CandidateProbe::Unreadable => {
            return Err(invalid(
                "no entry with that name could be opened under the outbox",
            ));
        }
    };
    let class = policy.classify(&location.file_name, regular.detected_type, regular.size);
    if class != ArtifactClass::GeneratedHeavy {
        return Err(refused(
            "only a generated-heavy candidate can be approved for publication",
        ));
    }
    let publication_id = derive_publication_identity(hasher, project, &digest);
    let approval = ArtifactApproval {
        approval_id: derive_artifact_approval_id(hasher, &publication_id, now),
        publication_id,
        project: *project,
        run_id: None,
        name: name.to_string(),
        display_name: DisplayName::sanitize(&location.file_name),
        digest,
        size: regular.size,
        detected_type: regular.detected_type,
        class,
        attribution: Attribution::Unattributed,
        asset_root_id,
        adapter_id: None,
        executable_approval: None,
        approver: DeviceLocalUser,
        approved_at: now,
        source: ApprovalSource::Outbox,
    };
    Ok((
        approval,
        CandidateSource {
            dir,
            dir_path,
            file_name,
            handle: regular.handle,
        },
    ))
}

/// Open the directory `location`'s entry sits in, relative to the outbox
/// handle: the outbox itself for a root entry, else the run subdirectory
/// opened without following a link at its name (HAP-001-R15).
fn open_entry_directory(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    declared: &OutboxPath,
    location: &EntryLocation,
) -> Result<(DirectoryHandle, PathBuf), ShellError> {
    let opened = match outbox.preparer.open_outbox(workspace, declared, false) {
        Ok(opened) => opened,
        Err(PrepareError::OutboxMissing) => {
            return Err(invalid(
                "the outbox does not exist yet, so no entry can be listed in it",
            ));
        }
        Err(PrepareError::Declaration(error)) => return Err(ShellError::from(error)),
        Err(error) => return Err(ShellError::from(error)),
    };
    match &location.under_run {
        None => Ok((opened.handle, opened.path)),
        Some(run_id) => {
            let dir = outbox
                .inventory
                .open_subdirectory(&opened.handle, &opened.path, OsStr::new(run_id.as_str()))
                .map_err(|_| invalid("no run subdirectory with that name exists in the outbox"))?;
            Ok((dir, opened.path.join(run_id.as_str())))
        }
    }
}

/// Hold `source` for the approval's publication, counted against HAP-001
/// D22's cap with every run record's held candidates. When the cap has no
/// room the handle is released here, explicitly, and the fact rides the
/// payload as `handleHeld: false` -- never silent: the publication
/// re-opens the entry when its turn comes (HAP-001-R17).
pub(crate) fn hold_for_publication(
    runs: &Arc<Mutex<RunTable>>,
    id: ArtifactApprovalId,
    source: CandidateSource,
) -> bool {
    let mut runs = crate::lock_recovery::lock(runs, "runs");
    match runs.hold_approved(id, source) {
        Ok(()) => true,
        Err(source) => {
            drop(source);
            tracing::debug!(
                approval_id = %id.to_hex(),
                "the held-handle cap is full; the approved entry's handle was released and the \
                 entry will be re-opened at publication"
            );
            false
        }
    }
}

/// Where a publication's bytes come from: the handle held since approval
/// -- by the run record for a listed entry, by the table for a
/// whole-outbox approval (spike slice 5c) -- or, when nothing holds one
/// (the D22 cap, an evicted record, a workspace change), a fresh open under
/// the single-handle discipline (HAP-001-R15, R17) whose facts must equal
/// the approved ones.
fn acquire_source(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    work_area: &WorkAreaRoot,
    approval: &ArtifactApproval,
    journal: &mut JsonlPublicationJournal,
    now: SystemTime,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
) -> Result<CandidateSource, ShellError> {
    // A recovery entry is not in the outbox at all (spike slice 5e,
    // HAP-001-R18): its name is a digest under the work area's
    // `recovery/`, so the held handle is the table's and the re-open
    // path is the recovery directory's, never the outbox's. Parsing its
    // name as an outbox-relative one would send the re-open looking for a
    // 64-hex entry at the outbox root.
    if approval.source != ApprovalSource::Outbox {
        return acquire_recovery_source(outbox, work_area, approval, journal, now, on_state);
    }
    let location = EntryLocation::of(approval);
    if let Some(location) = &location
        && let Some(source) = take_held_source(&outbox.runs, approval, location)?
    {
        return Ok(source);
    }

    // The re-open path: the outbox, then the run subdirectory relative to
    // it when the entry sits under one, then one no-follow open of the
    // entry.
    let policy = outbox.policy_store.load(workspace)?;
    let reopened = location.as_ref().and_then(|location| {
        open_entry_directory(outbox, workspace, policy.outbox(), location)
            .ok()
            .map(|(dir, dir_path)| (dir, dir_path, location.file_name()))
    });
    let Some((dir, dir_path, file_name)) = reopened else {
        return Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "entry-not-reopenable",
            now,
            on_state,
            refused("the entry could not be re-opened under the outbox"),
        ));
    };
    match FsCandidateProber::new().probe(&dir, &dir_path, &file_name) {
        CandidateProbe::Regular(regular)
            if regular.digest == approval.digest
                && regular.size == approval.size
                && regular.detected_type == approval.detected_type =>
        {
            Ok(CandidateSource {
                dir,
                dir_path,
                file_name,
                handle: regular.handle,
            })
        }
        CandidateProbe::Regular(_) => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "identity-facts-changed-at-re-open",
            now,
            on_state,
            refused("the entry's identity facts changed since it was approved"),
        )),
        CandidateProbe::Escape(_) => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::OutboxEscape,
            ArtifactState::OutboxEscape,
            "not-a-regular-file-at-re-open",
            now,
            on_state,
            ShellError::new(
                ShellErrorCode::OutboxEscape,
                "the entry is no longer a regular file inside the outbox",
            ),
        )),
        CandidateProbe::Linked { .. } => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::OutboxLinked,
            ArtifactState::OutboxLinked,
            "link-count-above-one-at-re-open",
            now,
            on_state,
            ShellError::new(
                ShellErrorCode::OutboxLinked,
                "the entry's link count is greater than one",
            ),
        )),
        CandidateProbe::Unreadable => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "entry-unreadable-at-re-open",
            now,
            on_state,
            refused("the entry could not be re-opened under the outbox"),
        )),
    }
}

/// The bytes of a recovery entry (spike slice 5e): the handle held since
/// the re-approval, or, when the D22 cap released it or the process
/// restarted, one fresh no-follow open relative to the work area's
/// `recovery/` handle whose digest, size, and detected type must equal
/// the approved ones -- the same re-open discipline an outbox entry gets,
/// against the directory this entry actually lives in.
fn acquire_recovery_source(
    outbox: &OutboxState,
    work_area: &WorkAreaRoot,
    approval: &ArtifactApproval,
    journal: &mut JsonlPublicationJournal,
    now: SystemTime,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
) -> Result<CandidateSource, ShellError> {
    {
        let mut runs = crate::lock_recovery::lock(&outbox.runs, "runs");
        if let Some(source) = runs.take_approved(approval.approval_id) {
            return Ok(source);
        }
    }
    let Ok((dir, dir_path)) = omnifrons_adapters::open_recovery_dir(work_area) else {
        return Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "recovery-directory-not-openable",
            now,
            on_state,
            refused("the recovery entry could not be re-opened"),
        ));
    };
    let file_name = OsString::from(approval.digest.to_hex());
    match FsCandidateProber::new().probe(&dir, &dir_path, &file_name) {
        CandidateProbe::Regular(regular)
            if regular.digest == approval.digest
                && regular.size == approval.size
                && regular.detected_type == approval.detected_type =>
        {
            Ok(CandidateSource {
                dir,
                dir_path,
                file_name,
                handle: regular.handle,
            })
        }
        CandidateProbe::Regular(_) => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "identity-facts-changed-at-re-open",
            now,
            on_state,
            refused("the recovery entry's identity facts changed since it was approved"),
        )),
        CandidateProbe::Escape(_) => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "recovery-entry-not-a-regular-file",
            now,
            on_state,
            refused("the recovery entry is no longer a regular file"),
        )),
        CandidateProbe::Linked { .. } => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::OutboxLinked,
            ArtifactState::OutboxLinked,
            "link-count-above-one-at-re-open",
            now,
            on_state,
            refused("the recovery entry's link count is greater than one"),
        )),
        CandidateProbe::Unreadable => Err(fail_before_publish(
            journal,
            approval,
            JournalStep::Refused,
            ArtifactState::Refused,
            "recovery-entry-unreadable-at-re-open",
            now,
            on_state,
            ShellError::new(
                ShellErrorCode::RecoveryUnknown,
                "the recovery entry could not be opened",
            ),
        )),
    }
}

/// The handle held since approval, if any: the run record's for a listed
/// entry, with a duplicate of the run subdirectory handle it was opened
/// relative to, or the table's for a whole-outbox approval (spike slice
/// 5c). Either way the publication transaction becomes the handle's owner.
fn take_held_source(
    runs: &Arc<Mutex<RunTable>>,
    approval: &ArtifactApproval,
    location: &EntryLocation,
) -> Result<Option<CandidateSource>, ShellError> {
    let mut runs = crate::lock_recovery::lock(runs, "runs");
    let Some(run_id) = &approval.run_id else {
        return Ok(runs.take_approved(approval.approval_id));
    };
    let Some(record) = runs.find_by_run_id_mut(run_id) else {
        return Ok(None);
    };
    let Some(handle) = record.take_candidate_handle(&approval.name) else {
        return Ok(None);
    };
    let subdirectory = record
        .subdirectory_clone()
        .map_err(|_| refused("the run subdirectory handle could not be duplicated"))?;
    Ok(Some(CandidateSource {
        dir: subdirectory.handle,
        dir_path: subdirectory.path,
        file_name: location.file_name(),
        handle,
    }))
}

/// A failure decided before the transaction started: journaled as its
/// step, emitted as its state, returned as `error`.
#[allow(clippy::too_many_arguments)]
fn fail_before_publish(
    journal: &mut JsonlPublicationJournal,
    approval: &ArtifactApproval,
    step: JournalStep,
    state: ArtifactState,
    reason: &str,
    now: SystemTime,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
    error: ShellError,
) -> ShellError {
    if let Err(journal_error) = journal_failure(journal, approval, step, reason, now) {
        return ShellError::from(journal_error);
    }
    on_state(ArtifactStateFrame::from_event(&StateEvent {
        publication_id: approval.publication_id,
        state,
        provider_state: None,
        provider_reason: None,
    }));
    error
}

/// The refusal while the configured provider's approval is stale: the
/// approved binary changed, moved or was revoked. Nothing uploads, and
/// nothing is silently published to the local directory instead.
pub(crate) fn provider_stale() -> ShellError {
    ShellError::new(
        ShellErrorCode::ProviderApprovalStale,
        "the approved proton-drive binary no longer matches its approval; approve it again",
    )
}

/// The provider a publication command runs over: the dev-mode local
/// directory, or the Proton Drive CLI wrapped around the same device copy.
pub(crate) struct OpenedProvider {
    kind: OpenedKind,
    /// A local-directory view of the same device asset path, for the
    /// staging cleanup (the CLI provider has none of its own).
    cleaner: LocalDirBlobStore,
}

enum OpenedKind {
    Local(LocalDirBlobStore),
    Proton(Box<ProtonDriveCliBlobStore>),
}

impl OpenedProvider {
    /// The provider as the port the application layer drives.
    pub(crate) fn port(&self) -> &dyn BlobStorePort {
        match &self.kind {
            OpenedKind::Local(store) => store,
            OpenedKind::Proton(store) => store.as_ref(),
        }
    }

    /// Remove only provably abandoned local staging entries.
    pub(crate) fn cleanup_abandoned_staging(
        &self,
    ) -> omnifrons_adapters::local_staging_cleanup::CleanupReport {
        self.cleaner.cleanup_abandoned_staging()
    }
}

/// The provider for `asset_root_id` under `choice`: its device asset path
/// under the configured asset roots, re-canonicalized and re-checked against
/// the active workspace at this use (HAP-001-R14); for the Proton Drive CLI,
/// the approved binary and the CLI's cache directory under the product work
/// area.
///
/// # Errors
///
/// `provider-approval-stale` for [`ProviderChoice::Stale`];
/// `destination-invalid` as [`DeviceAssetPath::open`] refuses.
pub(crate) fn open_provider(
    publication: &PublicationState,
    workspace: &omnifrons_app::WorkspaceRoot,
    work_area: &WorkAreaRoot,
    asset_root_id: &omnifrons_domain::publication::AssetRootId,
    choice: &ProviderChoice,
) -> Result<OpenedProvider, ShellError> {
    if matches!(choice, ProviderChoice::Stale) {
        return Err(provider_stale());
    }
    let device_path = DeviceAssetPath::open(
        &publication.asset_roots.join(asset_root_id.as_str()),
        &[workspace],
    )?;
    let local = LocalDirBlobStore::open(&device_path, asset_root_id.clone());
    let cleaner = LocalDirBlobStore::open(&device_path, asset_root_id.clone());
    let kind = match choice {
        ProviderChoice::Proton { binary, approved } => {
            OpenedKind::Proton(Box::new(ProtonDriveCliBlobStore::new(
                binary.clone(),
                local,
                &device_path,
                asset_root_id.clone(),
                work_area.path().join(PROTON_CACHE_DIR),
                *approved,
            )))
        }
        ProviderChoice::Local | ProviderChoice::Stale => OpenedKind::Local(local),
    };
    Ok(OpenedProvider { kind, cleaner })
}

/// Publish the approval `approval_id` names (HAP-001 § Publication
/// transaction, steps 7 to 10 over the held handle), emitting one
/// `artifact.state` frame per transition on `on_state`.
///
/// # Errors
///
/// `invalid-request` for an approval id that is malformed, unrecorded, or
/// another project's; `work-area-invalid`, `destination-invalid`,
/// `refused`, `over-limit`, `outbox-escape`, `outbox-linked`,
/// `integrity-mismatch`, `duplicate-publication`, and `catalog-unavailable`
/// as [`From<PublishError>`] and the re-open path map them; and
/// `provider-approval-stale` when `choice` says the configured provider's
/// approval no longer covers its binary -- before the entry is touched, so
/// nothing is copied and nothing falls back to the local directory.
pub fn publish_approved_with(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    run_activity: &dyn RunActivity,
    choice: &ProviderChoice,
    approval_id: &str,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
) -> Result<PublicationDto, ShellError> {
    // Phase 1, under the publication surface lock (R1-001): everything up
    // to the registration, so two publications of one identity can never
    // both pass the Catalog's duplicate check (HAP-001-R23 under
    // concurrency). The step-9 transfer is not part of it.
    let hasher = Sha2Hasher::new();
    let registered = {
        let _surface = publication.lock_surface();
        publish_until_registered(
            outbox,
            workspace,
            publication,
            run_activity,
            choice,
            approval_id,
            on_state,
        )?
    };
    let Registered {
        approval,
        mut published,
        provider,
        transfer,
    } = registered;
    let Some(_transfer) = transfer else {
        // Not registered (`registration-pending`): there is nothing to
        // upload, and the restart replay resumes it.
        return Ok(PublicationDto::from_published(
            &published,
            AvailabilityTag::Local,
        ));
    };

    // Phase 2, without the lock: the retained copy is reverified, then
    // uploaded and confirmed. The publication's transfer slot is held, so
    // a retry or hydrate of it is refused while this runs.
    let outcome = initial_transfer_outcome(provider.port(), &hasher, &published.record);

    // Phase 3, under the lock again: the outcome is journaled, appended to
    // the Catalog and emitted. The registration stands whatever happens
    // here: a setup failure leaves the Catalog on its registered state and
    // reports the outcome unrecorded, for the explicit retry.
    let _surface = publication.lock_surface();
    let mut sink = |event: StateEvent| on_state(ArtifactStateFrame::from_event(&event));
    let settled = (|| -> Result<(), ShellError> {
        let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
        let mut journal = JsonlPublicationJournal::open(&work_area)?;
        let mut catalog = JsonlCatalogStore::open(workspace)?;
        let entry_ops = FsOutboxEntryOps::new();
        let clock = SystemClock;
        settle_provider_step(
            PublishPorts {
                hasher: &hasher,
                provider: provider.port(),
                catalog: &mut catalog,
                journal: &mut journal,
                entry_ops: &entry_ops,
                clock: &clock,
                work_area: &work_area,
                workspaces: &[workspace],
            },
            &approval,
            &mut published,
            outcome.clone(),
            &mut sink,
        );
        Ok(())
    })();
    if let Err(error) = settled {
        tracing::warn!(
            code = ?error.code,
            "the upload outcome could not be settled; the registration stands"
        );
        published.provider = Some(outcome);
        published.provider_recorded = false;
    }
    // The bytes were verified at this device's asset path just now.
    Ok(PublicationDto::from_published(
        &published,
        AvailabilityTag::Local,
    ))
}

/// Step 9 for a registration this process just made (the initial publish,
/// or the restart recovery): the retained copy is reverified, uploaded and
/// confirmed, and every way it does not start maps to the outcome the
/// registration is left with. Runs without the surface lock.
fn initial_transfer_outcome(
    provider: &dyn BlobStorePort,
    hasher: &dyn ContentHasher,
    record: &omnifrons_domain::publication::CatalogRecord,
) -> ProviderOutcome {
    match transfer_retained_copy(provider, hasher, record) {
        Ok(outcome) => outcome,
        Err(refusal @ (TransferRefusal::NoLocalCopy | TransferRefusal::CopyGone)) => {
            // The copy committed a moment ago is gone here: the upload is
            // not run, and the record is left `provider-unavailable`, not
            // failed, because a gone copy may still exist at the remote.
            // An explicit retry on this device, which held the copy,
            // decides it: when the remote has the object too, the retry
            // goes on to the upload; when the remote lacks it, the record
            // ends `provider-failed` / `locator-broken`, since nothing is
            // left to upload.
            tracing::warn!(
                ?refusal,
                "the retained copy vanished before its upload; the upload was not run"
            );
            ProviderOutcome::Unavailable
        }
        Err(refusal) => {
            // The copy no longer matches the bytes it was registered
            // with: it is never uploaded, and the record says so.
            tracing::warn!(
                ?refusal,
                "the retained copy did not verify before its upload; the upload was not run"
            );
            ProviderOutcome::Failed
        }
    }
}

/// What phase 1 of a publication hands to the transfer: the approval, the
/// result as registered (step 9 not run), the opened provider, and the
/// publication's transfer slot (`None` when nothing was registered).
struct Registered<'a> {
    approval: ArtifactApproval,
    published: Published,
    provider: OpenedProvider,
    transfer: Option<TransferGuard<'a>>,
}

/// Phase 1 of [`publish_approved_with`], run under the surface lock:
/// validation, the duplicate acknowledgement, the copy, its verification,
/// the registration and the journal, up to but excluding the provider
/// transfer, and the claim of the publication's transfer slot.
fn publish_until_registered<'a>(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &'a PublicationState,
    run_activity: &dyn RunActivity,
    choice: &ProviderChoice,
    approval_id: &str,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
) -> Result<Registered<'a>, ShellError> {
    let hasher = &Sha2Hasher::new();
    // The surface is frozen while a run is live (spike default; see
    // `RunActivity`).
    if run_activity.any_running() {
        return Err(run_active());
    }
    let approval_id = ArtifactApprovalId::from_hex(approval_id)
        .ok_or_else(|| invalid("the approval id is not 16 hex characters"))?;
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let mut journal = JsonlPublicationJournal::open(&work_area)?;
    let entries = journal.replay()?;
    let approval = find_approval(&entries, approval_id)
        .cloned()
        .ok_or_else(|| invalid("no approval with that id is recorded"))?;
    if approval.project != derive_project_identity(hasher, workspace) {
        return Err(invalid("the approval belongs to another project"));
    }
    let clock = SystemClock;
    let now = std::time::SystemTime::now();

    // HAP-001-R23 before the entry is touched: a repeat of a completed
    // publication is acknowledged from the Catalog alone, whether or not
    // its outbox entry still exists (it was removed when it published).
    let mut catalog = JsonlCatalogStore::open(workspace)?;
    {
        let mut early_sink = |event: StateEvent| on_state(ArtifactStateFrame::from_event(&event));
        if let Some(error) = acknowledge_registered(
            &mut catalog,
            &mut journal,
            &clock,
            &approval,
            &mut early_sink,
        )? {
            return Err(ShellError::from(error));
        }
    }

    if matches!(choice, ProviderChoice::Stale) {
        return Err(provider_stale());
    }
    let source = acquire_source(
        outbox,
        workspace,
        &work_area,
        &approval,
        &mut journal,
        now,
        on_state,
    )?;
    let provider = open_provider(
        publication,
        workspace,
        &work_area,
        &approval.asset_root_id,
        choice,
    )?;
    let cleanup = provider.cleanup_abandoned_staging();
    tracing::info!(
        supported = cleanup.supported,
        inspected = cleanup.inspected,
        retained = cleanup.retained,
        removed = cleanup.removed,
        failures = cleanup.failures,
        truncated = cleanup.truncated,
        "local staging cleanup completed"
    );
    let entry_ops = FsOutboxEntryOps::new();
    let mut sink = |event: StateEvent| on_state(ArtifactStateFrame::from_event(&event));
    let published: Published = publish_registered(
        PublishPorts {
            hasher,
            provider: provider.port(),
            catalog: &mut catalog,
            journal: &mut journal,
            entry_ops: &entry_ops,
            clock: &clock,
            work_area: &work_area,
            workspaces: &[workspace],
        },
        &approval,
        source,
        &mut sink,
    )?;
    let transfer = if published.state == ArtifactState::Registered {
        let claimed = publication.begin_transfer(
            &published.record.publication_id,
            crate::publication_state::TransferKind::Upload,
        );
        if claimed.is_none() {
            // A retry of this publication holds its upload slot: that
            // transfer runs step 9 and records the outcome, so this publish
            // leaves it alone rather than racing it. A hydrate holds the
            // download slot and does not stand in the way.
            tracing::info!("step 9 left to the transfer already in flight for this publication");
        }
        claimed
    } else {
        None
    };
    Ok(Registered {
        approval,
        published,
        provider,
        transfer,
    })
}

/// [`publish_approved_with`] over the local-directory provider: the shell's
/// behavior with no provider configured, which the pure-body tests (and
/// `ipc::recovery`'s) exercise.
///
/// # Errors
///
/// As [`publish_approved_with`].
#[cfg(test)]
pub fn publish_approved(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    run_activity: &dyn RunActivity,
    approval_id: &str,
    on_state: &mut dyn FnMut(ArtifactStateFrame),
) -> Result<PublicationDto, ShellError> {
    publish_approved_with(
        outbox,
        workspace,
        publication,
        run_activity,
        &ProviderChoice::Local,
        approval_id,
        on_state,
    )
}

/// Whether this device observed the bytes of `publication` verified: its
/// own journal says `published-local`, or a hydrate here recorded the
/// publication in `verified`. An observation made at that time, which says
/// nothing about the bytes now ([`availability_of`] asks for those).
pub(crate) fn observed_here(
    entries: &[JournalEntry],
    publication: &omnifrons_domain::publication::PublicationIdentity,
    verified: &std::collections::BTreeSet<String>,
) -> bool {
    let journaled_here = entries.iter().any(|entry| match entry {
        JournalEntry::Step(step) => {
            &step.publication_id == publication
                && step.step == JournalStep::PublishedLocal
                && step.outcome == StepOutcome::Ok
        }
        JournalEntry::Approved(_) => false,
    });
    journaled_here || verified.contains(&publication.to_hex())
}

/// This device's availability observation for `publication` (HAP-001-R27,
/// issues #269 and #364): `local` only while the bytes at this device's own
/// asset path verify by digest now (`copy_verified`) and this device
/// observed them verified ([`observed_here`]) -- then `remote-only` when the
/// provider state is `synced`, and `unknown` otherwise (`provider_state` is
/// `None` before a record exists, which is not `synced`). Never inferred
/// from a file's existence or from the record alone.
pub(crate) fn availability_of(
    entries: &[JournalEntry],
    publication: &omnifrons_domain::publication::PublicationIdentity,
    provider_state: Option<ProviderState>,
    verified: &std::collections::BTreeSet<String>,
    copy_verified: bool,
) -> AvailabilityTag {
    availability_from(
        provider_state,
        copy_verified && observed_here(entries, publication, verified),
    )
}

/// The R27 derivation over what this device concluded: `held_and_verified`
/// is the observation and the current bytes together.
pub(crate) fn availability_from(
    provider_state: Option<ProviderState>,
    held_and_verified: bool,
) -> AvailabilityTag {
    derive_availability(
        provider_state.unwrap_or(ProviderState::Pending),
        held_and_verified,
    )
    .into()
}

/// How many bytes one listing hashes on the request path before it answers
/// "not verified yet" for the rest and verifies them in the background.
/// Hashing is bounded this way because the verdict cache is memory-only:
/// the first listing after a start would otherwise read every published
/// asset before returning a row.
pub(crate) const SYNC_VERIFY_BUDGET: u64 = 128 * 1024 * 1024;

/// Whether the bytes at this device's own asset path hash to `record`'s
/// digest and size (HAP-001-R27, issue #364). Read-only and local: no
/// provider is asked and nothing is created or re-permissioned, so a
/// moved, missing, unreadable, non-regular, or mismatching copy is simply
/// not verified.
///
/// The copy is opened once; its identity ([`CopyStamp`]) and its bytes
/// both come from that handle. A copy whose identity this process already
/// verified (or refuted) against the record's digest is not hashed again,
/// so a listing costs a `stat` per publication. Only a completed digest is
/// remembered: a read error is "not verified" for this call and is
/// retried by the next.
///
/// A copy that is not remembered is hashed here only while `budget` (bytes)
/// covers it, and the budget is spent; otherwise this answers `false` and
/// queues it for the single background verifier, which remembers the
/// verdict for a later call (a full queue just leaves it unverified).
pub(crate) fn device_copy_verified(
    publication: &PublicationState,
    workspace: &omnifrons_app::WorkspaceRoot,
    hasher: &dyn ContentHasher,
    record: &omnifrons_domain::publication::CatalogRecord,
    budget: &mut u64,
) -> bool {
    let configured = publication
        .asset_roots
        .join(record.asset_root_id().as_str());
    // Canonicalizing neither creates nor re-permissions the directory, as
    // `DeviceAssetPath::open` does; a directory that is not there holds no
    // copy, and one that resolves inside the workspace is refused (R14).
    let root = match canonical_outside_workspaces(&configured, &[workspace]) {
        Ok(root) => root,
        Err(error) => {
            if configured.exists() {
                tracing::warn!(
                    ?error,
                    "the device asset path was refused; the copy is not verified"
                );
            }
            return false;
        }
    };
    let mut copy = match LocalDirBlobStore::open_device_copy(&root, &record.publication_id) {
        Ok(copy) => copy,
        Err(BlobStoreError::NotFound) => return false,
        Err(error) => {
            tracing::warn!(
                ?error,
                "the device copy could not be opened; it is not verified"
            );
            return false;
        }
    };
    let metadata = match copy.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            tracing::warn!(
                kind = ?error.kind(),
                "the device copy could not be inspected; it is not verified"
            );
            return false;
        }
    };
    if metadata.len() != record.size {
        return false;
    }
    let stamp = CopyStamp::of(&root, &metadata);
    if let Some(known) =
        publication
            .copy_verdicts
            .recall(&record.publication_id, &stamp, record.digest.0)
    {
        return known;
    }
    if record.size > *budget {
        // The worker opens the copy itself; this handle is not kept open.
        drop(copy);
        publication.copy_verdicts.defer(DeferredCopy {
            root,
            publication: record.publication_id,
            digest: record.digest,
            size: record.size,
        });
        return false;
    }
    *budget -= record.size;
    match hasher.digest_reader(&mut copy) {
        Ok((digest, size)) => {
            let matched = digest == record.digest && size == record.size;
            publication.copy_verdicts.remember(
                &record.publication_id,
                stamp,
                record.digest.0,
                matched,
            );
            matched
        }
        Err(error) => {
            tracing::warn!(
                kind = ?error.kind(),
                "the device copy could not be read; it is not verified"
            );
            false
        }
    }
}

/// The publications this device remembers verifying after a hydrate. A file
/// that cannot be read is no observation (the list still answers, with
/// what the journal and the records say), and the failure is logged without
/// a path.
pub(crate) fn remembered_copies(
    publication: &PublicationState,
) -> std::collections::BTreeSet<String> {
    publication.verified_copies.load().unwrap_or_else(|error| {
        tracing::warn!(%error, "the verified-copies observation could not be read");
        std::collections::BTreeSet::new()
    })
}

/// The registrations the restart replay made in phase 1 of
/// [`publications_for_with`]: the opened provider and, for each
/// registration awaiting its transfer, the result and the publication's
/// claimed transfer slot.
struct WaitingTransfers<'a> {
    provider: OpenedProvider,
    items: Vec<(RecoveredRegistration, TransferGuard<'a>)>,
    /// The error that ended the replay early, if any. The registrations
    /// before it are in `items` and still get their step 9; the list
    /// surfaces this error once they are settled.
    error: Option<ShellError>,
}

/// Phase 1 of [`publications_for_with`], run under the surface lock: every
/// publication whose journal shows a verified `published-local` without a
/// registration is registered ([`recover_registered`]), and the transfer
/// slot of each one that still awaits step 9 is claimed. `None` when
/// nothing was resumed: no asset root, nothing waiting, or a provider that
/// cannot be resolved.
///
/// The read-only list answers when the provider cannot be resolved: an
/// unreadable or corrupt `provider.json` skips the replay exactly as a
/// stale approval does (the waiting registrations stay listed as
/// `registration-pending`). Publishing is the opposite on purpose: a
/// configured provider never falls back to the local directory silently, so
/// `artifact_publish` still refuses on the same fault.
fn register_waiting<'a>(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &'a PublicationState,
    project: &ProjectIdentity,
    resolve: &mut dyn FnMut() -> Result<ProviderChoice, ShellError>,
) -> Result<Option<WaitingTransfers<'a>>, ShellError> {
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let mut journal = JsonlPublicationJournal::open(&work_area)?;
    let hasher = Sha2Hasher::new();
    let mut catalog = JsonlCatalogStore::open(workspace)?;

    // Recovery resumes through the project's asset root; a project without
    // one has nothing to resume through.
    let policy = outbox.policy_store.load(workspace)?;
    let Some(asset_root_id) = policy.asset_root_id() else {
        return Ok(None);
    };
    if pending_registrations(&journal.replay()?).is_empty() {
        return Ok(None);
    }
    let choice = resolve().unwrap_or_else(|error| {
        tracing::warn!(
            code = ?error.code,
            "the provider configuration could not be read; the restart replay is skipped"
        );
        ProviderChoice::Stale
    });
    if matches!(choice, ProviderChoice::Stale) {
        return Ok(None);
    }
    let provider = open_provider(publication, workspace, &work_area, asset_root_id, &choice)?;
    let entry_ops = FsOutboxEntryOps::new();
    let clock = SystemClock;
    let pass = recover_registered(
        PublishPorts {
            hasher: &hasher,
            provider: provider.port(),
            catalog: &mut catalog,
            journal: &mut journal,
            entry_ops: &entry_ops,
            clock: &clock,
            work_area: &work_area,
            workspaces: &[workspace],
        },
        project,
        &mut |_| {},
    )?;
    let items = pass
        .registered
        .into_iter()
        .filter(|recovered| recovered.published.state == ArtifactState::Registered)
        .filter_map(|recovered| {
            // A publish or a retry of this publication holds its upload
            // slot: that transfer runs step 9 and records the outcome, so
            // the recovery leaves it alone rather than racing it. A hydrate
            // holds the download slot and does not stand in the way.
            let slot = publication.begin_transfer(
                &recovered.published.record.publication_id,
                crate::publication_state::TransferKind::Upload,
            )?;
            Some((recovered, slot))
        })
        .collect();
    Ok(Some(WaitingTransfers {
        provider,
        items,
        error: pass.error.map(ShellError::from),
    }))
}

/// Phases 2 and 3 of [`publications_for_with`] for the registrations
/// [`register_waiting`] made, one publication at a time: its retained copy
/// is reverified, uploaded and confirmed by `transfer` without the surface
/// lock, and the outcome is then journaled and appended to the Catalog
/// under the lock, before the next transfer starts. A crash mid-batch
/// therefore leaves every finished upload recorded. The publication's
/// transfer slot is released once its outcome is recorded.
///
/// The registrations stand whatever happens here; an outcome that cannot
/// be recorded is left to the explicit retry.
///
/// # Errors
///
/// `work-area-invalid` or `destination-invalid` when the work area or the
/// Catalog cannot be opened to record an outcome; the publications after
/// that one are left to the explicit retry.
fn settle_waiting_transfers(
    waiting: &mut WaitingTransfers<'_>,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    hasher: &dyn ContentHasher,
    transfer: &mut dyn FnMut(
        &dyn BlobStorePort,
        &omnifrons_domain::publication::CatalogRecord,
    ) -> ProviderOutcome,
) -> Result<(), ShellError> {
    for (mut recovered, slot) in std::mem::take(&mut waiting.items) {
        let outcome = transfer(waiting.provider.port(), &recovered.published.record);
        {
            let _surface = publication.lock_surface();
            let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
            let mut journal = JsonlPublicationJournal::open(&work_area)?;
            let mut catalog = JsonlCatalogStore::open(workspace)?;
            let entry_ops = FsOutboxEntryOps::new();
            let clock = SystemClock;
            settle_recovered_provider_step(
                PublishPorts {
                    hasher,
                    provider: waiting.provider.port(),
                    catalog: &mut catalog,
                    journal: &mut journal,
                    entry_ops: &entry_ops,
                    clock: &clock,
                    work_area: &work_area,
                    workspaces: &[workspace],
                },
                &mut recovered,
                outcome,
                &mut |_| {},
            );
        }
        drop(slot);
    }
    Ok(())
}

/// Record the outcomes of the registrations a restart pass made, then
/// surface the replay error that ended the pass early, if any: the
/// registrations made before it keep their step 9 whatever stopped the
/// later ones. A failure to record an outcome is what the caller sees; the
/// replay error, its root cause, is logged rather than lost.
fn settle_then_surface(
    settle: impl FnOnce() -> Result<(), ShellError>,
    replay_error: Option<ShellError>,
) -> Result<(), ShellError> {
    if let Err(error) = settle() {
        if let Some(replay) = &replay_error {
            tracing::warn!(
                replay = ?replay.code,
                settlement = ?error.code,
                "the restart replay ended early, then recording an earlier outcome failed"
            );
        }
        return Err(error);
    }
    replay_error.map_or(Ok(()), Err)
}

/// Every publication of the active project: the Catalog's records, after
/// the journal is replayed and any `published-local` left without a
/// registration is registered (HAP-001-R29 -- the restart replay runs
/// here and in `artifact_publish`, the two commands that touch
/// publications), plus any registration recovery could not complete,
/// listed as `registration-pending`.
///
/// `resolve` names the provider the restart replay resumes through; it is
/// asked only when a registration is waiting, since resolving it re-probes
/// the approved binary. A stale approval skips the replay (the waiting
/// registrations stay listed as `registration-pending`) and fails nothing;
/// neither does a configuration that cannot be read.
///
/// # Errors
///
/// `work-area-invalid`, `destination-invalid`, `outbox-invalid` (the
/// policy could not be loaded), or `catalog-unavailable`.
pub fn publications_for_with(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    resolve: &mut dyn FnMut() -> Result<ProviderChoice, ShellError>,
) -> Result<Vec<PublicationDto>, ShellError> {
    publications_listing(
        outbox,
        workspace,
        publication,
        resolve,
        &Sha2Hasher::new(),
        SYNC_VERIFY_BUDGET,
    )
}

/// [`publications_for_with`] over an explicit `hasher` and synchronous
/// verification `budget` (bytes for the whole listing): the seam that lets a
/// test count what the listing hashes.
///
/// # Errors
///
/// As [`publications_for_with`].
pub(crate) fn publications_listing(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
    resolve: &mut dyn FnMut() -> Result<ProviderChoice, ShellError>,
    hasher: &dyn ContentHasher,
    mut budget: u64,
) -> Result<Vec<PublicationDto>, ShellError> {
    let project: ProjectIdentity = derive_project_identity(hasher, workspace);

    // Phase 1, under the surface lock (R1-001): the restart replay registers
    // records; it must not interleave with a publication. It registers only:
    // the step-9 transfer of what it registered is not part of it (#278).
    let mut waiting = {
        let _surface = publication.lock_surface();
        register_waiting(outbox, workspace, publication, &project, resolve)?
    };

    // Phases 2 and 3, one registration at a time: its retained copy is
    // reverified, uploaded and confirmed without the lock, then its outcome
    // is journaled and appended to the Catalog under the lock, before the
    // next transfer starts. Each publication's upload slot is held until
    // its outcome is recorded, so a publish or a retry of it is refused
    // meanwhile; a hydrate holds the download slot and may run alongside.
    // The registrations stand whatever happens here; an outcome that cannot
    // be recorded is left to the explicit retry.
    if let Some(waiting) = waiting.as_mut() {
        let replay_error = waiting.error.take();
        settle_then_surface(
            || {
                settle_waiting_transfers(
                    waiting,
                    workspace,
                    publication,
                    hasher,
                    &mut |provider, record| initial_transfer_outcome(provider, hasher, record),
                )
            },
            replay_error,
        )?;
    }

    // The records and the journal are read under the lock; the bytes are
    // verified after it is released, because hashing a heavy asset the
    // first time must not hold up a publish.
    let (entries, verified, records) = {
        let _surface = publication.lock_surface();
        let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
        let journal = JsonlPublicationJournal::open(&work_area)?;
        let catalog = JsonlCatalogStore::open(workspace)?;
        (
            journal.replay()?,
            remembered_copies(publication),
            catalog.list()?,
        )
    };
    // One budget for the whole listing; what it does not cover is verified
    // in the background and read from the cache by a later listing.
    let mut listed: Vec<PublicationDto> = records
        .iter()
        .map(|record| {
            // Bytes this device never observed verified cannot make it
            // `local`, so they are not read.
            let copy_verified = observed_here(&entries, &record.publication_id, &verified)
                && device_copy_verified(publication, workspace, hasher, record, &mut budget);
            PublicationDto::from_record(
                record,
                availability_of(
                    &entries,
                    &record.publication_id,
                    Some(record.provider.state),
                    &verified,
                    copy_verified,
                ),
            )
        })
        .collect();
    for (record, _) in pending_registrations(&entries) {
        if record.provenance.scope_id == project
            && !records
                .iter()
                .any(|registered| registered.publication_id == record.publication_id)
        {
            let copy_verified = observed_here(&entries, &record.publication_id, &verified)
                && device_copy_verified(publication, workspace, hasher, &record, &mut budget);
            listed.push(PublicationDto {
                publication_id: record.publication_id.to_hex(),
                state: ArtifactState::RegistrationPending.into(),
                reference: None,
                provider_state: None,
                provider_reason: None,
                catalog_id: None,
                names: record
                    .names
                    .iter()
                    .map(|name| name.as_str().to_string())
                    .collect(),
                availability: availability_of(
                    &entries,
                    &record.publication_id,
                    None,
                    &verified,
                    copy_verified,
                ),
            });
        }
    }
    Ok(listed)
}

/// [`publications_for_with`] over the local-directory provider: the shell's
/// behavior with no provider configured, which the pure-body tests exercise.
///
/// # Errors
///
/// As [`publications_for_with`].
#[cfg(test)]
pub fn publications_for(
    outbox: &OutboxState,
    workspace: &omnifrons_app::WorkspaceRoot,
    publication: &PublicationState,
) -> Result<Vec<PublicationDto>, ShellError> {
    publications_for_with(outbox, workspace, publication, &mut || {
        Ok(ProviderChoice::Local)
    })
}

/// Approve a candidate entry for publication (HAP-001-R22, D3): one a
/// remembered run's run-end inventory listed (`runId`), or one the
/// whole-outbox inventory listed (`runId` absent or `null`; spike slice
/// 5c).
///
/// # Errors
///
/// [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is active,
/// [`approve_candidate`]'s errors, and [`ShellErrorCode::WorkAreaInvalid`]
/// when its blocking task panicked.
#[tauri::command]
pub async fn artifact_approve(
    app: AppHandle,
    run_id: Option<String>,
    name: String,
    sha256: String,
) -> Result<ArtifactApprovalDto, ShellError> {
    let workspace = active_workspace(&app)?;
    run_blocking(
        task_panicked(
            ShellErrorCode::WorkAreaInvalid,
            "the artifact could not be approved",
        ),
        move || {
            let outbox = app.state::<OutboxState>();
            let publication = app.state::<PublicationState>();
            let supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
            approve_candidate(
                &outbox,
                &workspace,
                &publication,
                &supervisor,
                SystemTime::now(),
                &ApproveRequest {
                    run_id,
                    name,
                    sha256,
                },
            )
        },
    )
    .await?
}

/// Publish an approved candidate (HAP-001 § Publication transaction),
/// streaming one `artifact-state` frame per transition over `on_state`.
///
/// # Errors
///
/// [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is active,
/// [`publish_approved`]'s errors, and
/// [`ShellErrorCode::CatalogUnavailable`] when its blocking task panicked.
#[tauri::command]
pub async fn artifact_publish(
    app: AppHandle,
    approval_id: String,
    on_state: Channel<ArtifactStateFrame>,
) -> Result<PublicationDto, ShellError> {
    let workspace = active_workspace(&app)?;
    run_blocking(
        task_panicked(
            ShellErrorCode::CatalogUnavailable,
            "the artifact could not be published",
        ),
        move || {
            let outbox = app.state::<OutboxState>();
            let publication = app.state::<PublicationState>();
            let supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
            let choice = crate::ipc::provider::resolve_choice(&app)?;
            publish_approved_with(
                &outbox,
                &workspace,
                &publication,
                &supervisor,
                &choice,
                &approval_id,
                &mut |frame| {
                    // A renderer that went away is not a publication failure:
                    // the transaction and its journal are the record.
                    let _ = on_state.send(frame);
                },
            )
        },
    )
    .await?
}

/// Every publication of the active project, after the restart replay
/// (HAP-001-R29).
///
/// # Errors
///
/// [`ShellErrorCode::WorkspaceUnavailable`] if no workspace is active,
/// [`publications_for`]'s errors, and
/// [`ShellErrorCode::CatalogUnavailable`] when its blocking task panicked.
#[tauri::command]
pub async fn publications_list(app: AppHandle) -> Result<Vec<PublicationDto>, ShellError> {
    let workspace = active_workspace(&app)?;
    run_blocking(
        task_panicked(
            ShellErrorCode::CatalogUnavailable,
            "the publications could not be listed",
        ),
        move || {
            let outbox = app.state::<OutboxState>();
            let publication = app.state::<PublicationState>();
            publications_for_with(&outbox, &workspace, &publication, &mut || {
                crate::ipc::provider::resolve_choice(&app)
            })
        },
    )
    .await?
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime};

    use omnifrons_adapters::Sha2Hasher;
    use omnifrons_app::outbox_policy::POLICY_FILE_PATH;
    use omnifrons_app::run_outbox::{
        OutboxInventory as _, RunOutboxPreparer as _, assemble_run_candidates, cap_held_handles,
    };
    use omnifrons_app::{ProcessId, WorkspaceRoot};
    use omnifrons_domain::adapter::AdapterId;
    use omnifrons_domain::executable::{ApprovalId, Sha256Digest};
    use omnifrons_domain::outbox::{OutboxPath, ProposedEntry, PublishProposal, RunId};

    use super::{
        ApproveRequest, RunActivity, approve_candidate, publications_for, publish_approved,
    };

    /// No supervised process is running.
    struct Idle;

    impl RunActivity for Idle {
        fn any_running(&self) -> bool {
            false
        }
    }

    /// A supervised process is running.
    struct Busy;

    impl RunActivity for Busy {
        fn any_running(&self) -> bool {
            true
        }
    }
    use crate::ipc::dto::{
        ArtifactApprovalDto, ArtifactStateFrame, ArtifactStateTag, AttributionDto, AvailabilityTag,
        ProviderStateTag, PublicationDto, ShellError, ShellErrorCode, ShellErrorDetail,
    };
    use crate::outbox_state::{OutboxState, RunRecord};
    use crate::publication_state::PublicationState;

    const PDF: &[u8] = b"%PDF-1.7\nomnifrons shell publication\n";
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];

    /// A drop-guard temp directory.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-shell-publication-test-{}-{label}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn workspace(&self) -> WorkspaceRoot {
            WorkspaceRoot::new(&self.0).expect("valid workspace")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The shell has no hashing dependency of its own; the adapters' real
    /// hasher is what every identity comes from anyway.
    fn hex(bytes: &[u8]) -> String {
        Sha2Hasher::new().sha256(bytes).to_hex()
    }

    /// The fixture: a project whose policy names asset root `main`, a
    /// device directory holding the work area and the asset roots, the
    /// shell's outbox state with one ended run remembered (its candidates
    /// inventoried and stored, `report.pdf` attributed by the run's own
    /// proposal, `stray.png` and `notes.md` unattributed), and the
    /// publication state pointing at the device directory.
    struct Fixture {
        project: TempDir,
        device: TempDir,
        outbox: OutboxState,
        publication: PublicationState,
        run_id: RunId,
        run_dir: PathBuf,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            Self::with_policy(label, r#"{"schema": 1, "assetRootId": "main"}"#)
        }

        fn with_policy(label: &str, policy_json: &str) -> Self {
            let project = TempDir::new(label);
            let device = TempDir::new(&format!("{label}-device"));
            let policy_path = project.path().join(POLICY_FILE_PATH);
            std::fs::create_dir_all(policy_path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&policy_path, policy_json).expect("policy");
            let outbox = OutboxState::new();
            let publication = PublicationState::under(device.path());
            let run_id = RunId::new("run-1").expect("valid");
            let workspace = project.workspace();
            let policy = omnifrons_app::outbox_policy::OutboxPolicyStore::load(
                &outbox.policy_store,
                &workspace,
            )
            .expect("policy loads");
            let prepared = outbox
                .preparer
                .prepare(&workspace, &OutboxPath::default_path(), &run_id)
                .expect("prepare");
            let run_dir = prepared.path.clone();
            std::fs::write(run_dir.join("report.pdf"), PDF).expect("report");
            std::fs::write(run_dir.join("stray.png"), PNG).expect("stray");
            std::fs::write(run_dir.join("notes.md"), b"# notes\n").expect("notes");
            let entries = outbox
                .inventory
                .inventory(&prepared.handle, &prepared.path)
                .expect("inventory");
            let proposal = PublishProposal {
                entries: vec![ProposedEntry {
                    name: "report.pdf".to_string(),
                    sha256: Sha256Digest::from_hex(&hex(PDF)).expect("hex"),
                }],
            };
            let assembled = assemble_run_candidates(&run_id, entries, &[proposal], &policy);
            let mut runs = outbox.runs.lock().expect("table");
            runs.insert(
                ProcessId(7),
                RunRecord::with_provenance(
                    prepared,
                    policy,
                    Some(AdapterId::claude_code()),
                    Some(ApprovalId(42)),
                ),
            );
            runs.store_candidates(ProcessId(7), assembled.candidates)
                .expect("remembered");
            drop(runs);
            Self {
                project,
                device,
                outbox,
                publication,
                run_id,
                run_dir,
            }
        }

        fn workspace(&self) -> WorkspaceRoot {
            self.project.workspace()
        }

        fn now() -> SystemTime {
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401)
        }

        fn approve(&self, name: &str, bytes: &[u8]) -> Result<ArtifactApprovalDto, ShellError> {
            self.approve_at(name, bytes, Self::now())
        }

        fn approve_at(
            &self,
            name: &str,
            bytes: &[u8],
            now: SystemTime,
        ) -> Result<ArtifactApprovalDto, ShellError> {
            approve_candidate(
                &self.outbox,
                &self.workspace(),
                &self.publication,
                &Idle,
                now,
                &ApproveRequest {
                    run_id: Some(self.run_id.as_str().to_string()),
                    name: format!("{}/{name}", self.run_id),
                    sha256: hex(bytes),
                },
            )
        }

        fn publish(
            &self,
            approval_id: &str,
        ) -> (Result<PublicationDto, ShellError>, Vec<ArtifactStateFrame>) {
            let mut frames = Vec::new();
            let result = publish_approved(
                &self.outbox,
                &self.workspace(),
                &self.publication,
                &Idle,
                approval_id,
                &mut |frame| frames.push(frame),
            );
            (result, frames)
        }

        /// Re-inventory the remembered run and store the candidates, with
        /// every held handle released when `release_handles` (the D22
        /// cap's effect).
        fn restore_candidates(&self, release_handles: bool) {
            let mut runs = self.outbox.runs.lock().expect("table");
            let record = runs.get(ProcessId(7)).expect("record");
            let subdirectory = record.subdirectory_clone().expect("clone");
            let policy = record.policy().clone();
            let entries = self
                .outbox
                .inventory
                .inventory(&subdirectory.handle, &subdirectory.path)
                .expect("inventory");
            let mut assembled = assemble_run_candidates(&self.run_id, entries, &[], &policy);
            if release_handles {
                let released = cap_held_handles(&mut assembled.candidates, 0);
                assert!(released > 0, "the fixture releases every handle");
            }
            runs.store_candidates(ProcessId(7), assembled.candidates)
                .expect("remembered");
            if release_handles {
                assert_eq!(runs.held_handles(), 0);
            }
        }

        fn journal_text(&self) -> String {
            std::fs::read_to_string(
                self.publication
                    .work_area
                    .join("journal")
                    .join("publications.jsonl"),
            )
            .unwrap_or_default()
        }

        fn catalog_text(&self) -> String {
            std::fs::read_to_string(self.project.path().join(".omnifrons/catalog.jsonl"))
                .unwrap_or_default()
        }

        fn copies(&self) -> usize {
            std::fs::read_dir(self.device.path().join("asset-roots/main"))
                .map_or(0, Iterator::count)
        }
    }

    fn states(frames: &[ArtifactStateFrame]) -> Vec<ArtifactStateTag> {
        frames
            .iter()
            .map(|frame| match frame {
                ArtifactStateFrame::ArtifactState { state, .. } => *state,
            })
            .collect()
    }

    // -- approval (HAP-001-R22, D3) --

    /// An explicit approval naming the candidate by run id, name, and
    /// digest records the identity-bound facts under the work area and
    /// returns them with the act-as identity; the approval id is derived,
    /// and the publication identity is the project's and the content's.
    #[test]
    fn approving_an_attributed_candidate_records_and_returns_its_facts() {
        let fixture = Fixture::new("approve");
        let dto = fixture.approve("report.pdf", PDF).expect("approved");
        assert_eq!(dto.run_id.as_deref(), Some("run-1"));
        assert_eq!(dto.name, "run-1/report.pdf");
        assert_eq!(dto.display_name, "report.pdf");
        assert_eq!(dto.sha256_short, hex(PDF)[..8]);
        assert_eq!(dto.size, PDF.len() as u64);
        assert_eq!(dto.detected_type, "pdf");
        assert_eq!(dto.class, "generated-heavy");
        assert_eq!(
            dto.attribution,
            AttributionDto::Run {
                run_id: "run-1".to_string()
            }
        );
        assert_eq!(dto.asset_root_id, "main");
        assert_eq!(dto.approval_id.len(), 16, "a 16-hex derived id");
        assert_eq!(dto.publication_id.len(), 64);
        assert_eq!(dto.approved_at, 1_725_782_401_000);
        let journal = fixture.journal_text();
        assert_eq!(journal.lines().count(), 1, "one approved line");
        let line: serde_json::Value =
            serde_json::from_str(journal.lines().next().expect("line")).expect("json");
        assert_eq!(line["event"], "approved");
        assert_eq!(line["approvalId"], dto.approval_id);
        assert_eq!(line["adapterId"], "claude-code");
        assert_eq!(line["executableApprovalId"], 42);
        assert!(
            !journal.contains(&fixture.project.path().to_string_lossy().to_string()),
            "the journal carries no device path"
        );
    }

    /// An unattributed entry needs the same explicit approval and gets it;
    /// its approval records the unattributed fact.
    #[test]
    fn approving_an_unattributed_candidate_records_the_unattributed_fact() {
        let fixture = Fixture::new("approve-unattributed");
        let dto = fixture.approve("stray.png", PNG).expect("approved");
        assert_eq!(dto.attribution, AttributionDto::Unattributed);
        assert_eq!(dto.detected_type, "png");
        let line: serde_json::Value =
            serde_json::from_str(fixture.journal_text().lines().next().expect("line"))
                .expect("json");
        assert_eq!(
            line["attribution"],
            serde_json::json!({"kind": "unattributed"})
        );
    }

    /// A digest that does not match the candidate's is `refused`: the
    /// approval binds identity facts, never a name alone (HAP-001-R22).
    #[test]
    fn approving_with_a_mismatched_digest_is_refused() {
        let fixture = Fixture::new("approve-digest");
        let error = fixture
            .approve("report.pdf", b"other bytes")
            .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
        assert!(!error.message.contains('/'));
        assert!(fixture.journal_text().is_empty(), "nothing recorded");
    }

    /// A Markdown note (`portable-text`) is never approved for publication
    /// (HAP-001-R2), and nor is any class but `generated-heavy`.
    #[test]
    fn approving_a_non_heavy_entry_is_refused() {
        let fixture = Fixture::new("approve-class");
        let error = fixture
            .approve("notes.md", b"# notes\n")
            .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
    }

    /// An entry refused at validation (`outbox-escape`) cannot be approved.
    #[cfg(unix)] // a symbolic link fixture
    #[test]
    fn approving_an_entry_refused_at_validation_is_refused() {
        let project = TempDir::new("approve-escape");
        let device = TempDir::new("approve-escape-device");
        let policy_path = project.path().join(POLICY_FILE_PATH);
        std::fs::create_dir_all(policy_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&policy_path, r#"{"schema": 1, "assetRootId": "main"}"#).expect("policy");
        let outbox = OutboxState::new();
        let run_id = RunId::new("run-2").expect("valid");
        let workspace = project.workspace();
        let policy =
            omnifrons_app::outbox_policy::OutboxPolicyStore::load(&outbox.policy_store, &workspace)
                .expect("policy");
        let prepared = outbox
            .preparer
            .prepare(&workspace, &OutboxPath::default_path(), &run_id)
            .expect("prepare");
        std::os::unix::fs::symlink(
            project.path().join("elsewhere"),
            prepared.path.join("link.pdf"),
        )
        .expect("plant a link");
        let entries = outbox
            .inventory
            .inventory(&prepared.handle, &prepared.path)
            .expect("inventory");
        let assembled = assemble_run_candidates(&run_id, entries, &[], &policy);
        {
            let mut runs = outbox.runs.lock().expect("table");
            runs.insert(
                ProcessId(8),
                RunRecord::with_provenance(prepared, policy, None, None),
            );
            runs.store_candidates(ProcessId(8), assembled.candidates)
                .expect("remembered");
        }
        let error = approve_candidate(
            &outbox,
            &workspace,
            &PublicationState::under(device.path()),
            &Idle,
            Fixture::now(),
            &ApproveRequest {
                run_id: Some("run-2".to_string()),
                name: "run-2/link.pdf".to_string(),
                sha256: "00".repeat(32),
            },
        )
        .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
    }

    /// A policy that declares no asset root has no destination:
    /// `destination-invalid`, never a fallback (HAP-001-R6).
    #[test]
    fn approving_without_a_declared_asset_root_is_destination_invalid() {
        let fixture = Fixture::with_policy("approve-no-root", r#"{"schema": 1}"#);
        let error = fixture
            .approve("report.pdf", PDF)
            .expect_err("no destination");
        assert_eq!(error.code, ShellErrorCode::DestinationInvalid);
    }

    /// An unknown run, an unknown name, or a malformed digest is
    /// `invalid-request`.
    #[test]
    fn approving_an_unknown_run_name_or_digest_is_invalid_request() {
        let fixture = Fixture::new("approve-unknown");
        let cases = [
            ("run-9", "run-9/report.pdf", hex(PDF)),
            ("run-1", "run-1/missing.pdf", hex(PDF)),
            ("run-1", "run-1/report.pdf", "zz".to_string()),
            ("not a run id", "x", hex(PDF)),
        ];
        for (run_id, name, sha256) in cases {
            let error = approve_candidate(
                &fixture.outbox,
                &fixture.workspace(),
                &fixture.publication,
                &Idle,
                Fixture::now(),
                &ApproveRequest {
                    run_id: Some(run_id.to_string()),
                    name: name.to_string(),
                    sha256,
                },
            )
            .expect_err("invalid");
            assert_eq!(
                error.code,
                ShellErrorCode::InvalidRequest,
                "{run_id} {name}"
            );
        }
    }

    /// A derived approval id already on record -- the same publication
    /// approved at the same instant -- is refused rather than recorded
    /// twice, the slice-2 store's own duplicate discipline.
    #[test]
    fn approving_the_same_publication_at_the_same_instant_is_refused_as_a_duplicate_id() {
        let fixture = Fixture::new("approve-twice");
        let first = fixture.approve("report.pdf", PDF).expect("approved");
        let error = fixture
            .approve("report.pdf", PDF)
            .expect_err("the derived id is already recorded");
        assert_eq!(error.code, ShellErrorCode::InvalidRequest);
        assert_eq!(fixture.journal_text().lines().count(), 1, "recorded once");
        // One second, not one nanosecond: Windows keeps `SystemTime` in
        // 100 ns steps, so a 1 ns later instant is the same instant there.
        let later = fixture
            .approve_at("report.pdf", PDF, Fixture::now() + Duration::from_secs(1))
            .expect("a later instant is another approval");
        assert_ne!(later.approval_id, first.approval_id);
    }

    /// HAP-001-R7 at approval: a work area configured inside the active
    /// workspace refuses the approval with `work-area-invalid`, and
    /// nothing is written anywhere.
    #[test]
    fn a_work_area_inside_the_workspace_refuses_the_approval() {
        let mut fixture = Fixture::new("approve-work-area");
        fixture.publication.work_area = fixture.project.path().join(".omnifrons/work-area");
        let error = fixture.approve("report.pdf", PDF).expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::WorkAreaInvalid);
        assert!(!fixture.project.path().join(".omnifrons/work-area").exists());
    }

    // -- publication (HAP-001 § Publication transaction) --

    /// The whole transaction through the shell's composition: the approval
    /// is looked up in the journal, the bytes come from the run record's
    /// held handle, the copy lands under the device's asset roots, the
    /// record under the project's `.omnifrons/catalog.jsonl`, the entry is
    /// removed only at the end, and the `artifact.state` frames arrive in
    /// order with the reference issued only at `registered`.
    #[test]
    fn publishing_an_approval_registers_the_artifact_and_emits_the_transitions() {
        let fixture = Fixture::new("publish");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let (result, frames) = fixture.publish(&approval.approval_id);
        let dto = result.expect("registered");

        assert_eq!(dto.state, ArtifactStateTag::Registered);
        assert_eq!(dto.publication_id, approval.publication_id);
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Pending));
        assert_eq!(
            dto.catalog_id.as_deref(),
            Some(format!("main/{}", approval.publication_id).as_str())
        );
        let reference = dto.reference.expect("a reference once registered");
        assert_eq!(reference.id, approval.publication_id);
        assert_eq!(
            reference.locator,
            format!("main/{}", approval.publication_id)
        );
        assert_eq!(dto.names, vec!["report.pdf".to_string()]);
        assert_eq!(dto.availability, AvailabilityTag::Local);
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );

        let copy = fixture
            .device
            .path()
            .join("asset-roots/main")
            .join(&approval.publication_id);
        assert_eq!(std::fs::read(&copy).expect("the copy"), PDF);
        assert_eq!(fixture.catalog_text().lines().count(), 1, "one record");
        // Unix removes the entry through the directory handle; elsewhere the
        // identity check is unverifiable and the entry stays (disclosed).
        #[cfg(unix)]
        assert!(!fixture.run_dir.join("report.pdf").exists());
        #[cfg(not(unix))]
        assert!(fixture.run_dir.join("report.pdf").exists());
        assert!(
            fixture.run_dir.join("stray.png").exists(),
            "other entries untouched"
        );
        let journal = fixture.journal_text();
        assert_eq!(
            journal.lines().count(),
            5,
            "approved, published-local, registered, provider-upload, cleanup"
        );
        assert!(!journal.contains(&fixture.device.path().to_string_lossy().to_string()));
    }

    /// S5: a panic while the run table is locked poisons it; a run's
    /// candidate is still approved and the approval still published.
    #[test]
    fn approving_and_publishing_still_answer_after_a_panic_poisoned_the_run_table() {
        let fixture = Fixture::new("poisoned-table");

        crate::ipc::commands::poison(&fixture.outbox.runs);

        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let (result, frames) = fixture.publish(&approval.approval_id);
        assert_eq!(
            result.expect("registered").state,
            ArtifactStateTag::Registered
        );
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );
    }

    /// A completed publication removes only an eligible stale local staging
    /// fixture before it stages the approved bytes, without changing frames.
    #[cfg(unix)]
    #[test]
    fn publishing_cleans_an_owned_stale_local_staging_fixture_before_staging() {
        use std::fs::{FileTimes, OpenOptions};
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let fixture = Fixture::new("publish-cleanup");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let root = fixture.device.path().join("asset-roots/main");
        std::fs::create_dir_all(&root).expect("owned provider root");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("owner-only provider root");
        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("owned child starts");
        let pid = child.id();
        assert!(child.wait().expect("owned child exits").success());
        let stale = root.join(format!(".{}.{}-0.part", "ab".repeat(32), pid));
        let stale_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stale)
            .expect("owned stale fixture");
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o600))
            .expect("owner-only stale fixture");
        stale_file
            .set_times(
                FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(172_801)),
            )
            .expect("old stale fixture");
        let failed_candidate = root.join(format!(".{}.{}-1.part", "cd".repeat(32), pid));
        symlink("not-a-staging-file", &failed_candidate).expect("owned unsafe fixture");

        let (result, frames) = fixture.publish(&approval.approval_id);

        assert_eq!(
            result.expect("publication succeeds").state,
            ArtifactStateTag::Registered
        );
        assert!(!stale.exists(), "only the owned stale fixture is removed");
        assert!(
            std::fs::symlink_metadata(&failed_candidate).is_ok(),
            "an unsafe cleanup failure is retained"
        );
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );
    }

    /// A destination rejected during provider opening never authorizes a
    /// staging cleanup attempt.
    #[cfg(unix)]
    #[test]
    fn publishing_revalidates_the_destination_before_cleanup() {
        let mut fixture = Fixture::new("publish-cleanup-invalid-root");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let root = fixture.project.path().join("asset-roots/main");
        std::fs::create_dir_all(&root).expect("owned invalid-root fixture");
        let retained = root.join(format!(".{}.1-0.part", "ab".repeat(32)));
        std::fs::write(&retained, b"fixture").expect("owned staging fixture");
        fixture.publication.asset_roots = fixture.project.path().join("asset-roots");

        let (result, frames) = fixture.publish(&approval.approval_id);

        assert_eq!(
            result.expect_err("destination invalid").code,
            ShellErrorCode::DestinationInvalid
        );
        assert!(
            retained.exists(),
            "cleanup cannot run before root validation"
        );
        assert!(frames.is_empty(), "cleanup adds no publication frames");
    }

    /// The same bytes approved again under another name: the second
    /// publication is `duplicate-publication`, the existing record is
    /// acknowledged in `detail`, the new name is an alias, and no second
    /// copy exists.
    #[test]
    fn publishing_the_same_bytes_again_is_duplicate_publication_with_the_existing_ids() {
        let fixture = Fixture::new("duplicate");
        let first = fixture.approve("report.pdf", PDF).expect("approved");
        fixture.publish(&first.approval_id).0.expect("registered");
        std::fs::write(fixture.run_dir.join("report-copy.pdf"), PDF).expect("second file");
        // The second entry was written after the run ended: re-inventory
        // the run so the table knows it (the whole-outbox inventory would
        // list it too).
        fixture.restore_candidates(false);
        let second = fixture
            .approve_at(
                "report-copy.pdf",
                PDF,
                Fixture::now() + Duration::from_secs(1),
            )
            .expect("approved");
        assert_eq!(
            second.publication_id, first.publication_id,
            "same bytes, same identity"
        );
        assert_ne!(
            second.approval_id, first.approval_id,
            "a later instant, another approval"
        );
        let (result, frames) = fixture.publish(&second.approval_id);
        let error = result.expect_err("duplicate");
        assert_eq!(error.code, ShellErrorCode::DuplicatePublication);
        assert_eq!(
            error.detail,
            Some(ShellErrorDetail::DuplicatePublication {
                publication_id: first.publication_id.clone(),
                catalog_id: format!("main/{}", first.publication_id),
            })
        );
        assert_eq!(
            states(&frames),
            vec![ArtifactStateTag::DuplicatePublication]
        );
        assert_eq!(fixture.copies(), 1, "no second copy");
        let listed = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].names,
            vec!["report.pdf".to_string(), "report-copy.pdf".to_string()]
        );
    }

    /// HAP-001-R17, D22: a candidate remembered without a held handle (the
    /// cap released it) is re-opened under the single-handle discipline
    /// when its turn comes, and publishes.
    #[test]
    fn a_candidate_beyond_the_handle_cap_is_re_opened_when_its_turn_comes() {
        let fixture = Fixture::new("cap-reopen");
        fixture.restore_candidates(true);
        let approval = fixture
            .approve("report.pdf", PDF)
            .expect("approved without a handle");
        let (result, frames) = fixture.publish(&approval.approval_id);
        let dto = result.expect("re-opened and registered");
        assert_eq!(dto.state, ArtifactStateTag::Registered);
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );
    }

    /// A re-opened entry whose identity facts changed since approval is
    /// `refused`, journaled, and nothing is published.
    #[test]
    fn a_re_opened_entry_whose_facts_changed_is_refused() {
        let fixture = Fixture::new("cap-changed");
        fixture.restore_candidates(true);
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        std::fs::write(fixture.run_dir.join("report.pdf"), b"%PDF-1.7\nchanged\n")
            .expect("rewrite");
        let (result, frames) = fixture.publish(&approval.approval_id);
        let error = result.expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
        assert_eq!(states(&frames), vec![ArtifactStateTag::Refused]);
        assert_eq!(fixture.copies(), 0, "nothing published");
        assert!(fixture.catalog_text().is_empty());
        assert!(fixture.journal_text().contains("\"step\":\"refused\""));
    }

    /// HAP-001-R14 at publication: a device asset path that would resolve
    /// inside the active workspace is `destination-invalid`; nothing is
    /// copied and the entry stays.
    #[test]
    fn a_device_asset_path_inside_the_workspace_is_destination_invalid() {
        let mut fixture = Fixture::new("destination");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        fixture.publication.asset_roots = fixture.project.path().join("assets");
        let (result, frames) = fixture.publish(&approval.approval_id);
        let error = result.expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::DestinationInvalid);
        assert!(frames.is_empty());
        assert!(fixture.run_dir.join("report.pdf").exists());
        assert!(!fixture.project.path().join("assets").exists());
    }

    /// An approval id nobody recorded is `invalid-request`.
    #[test]
    fn publishing_an_unknown_approval_is_invalid_request() {
        let fixture = Fixture::new("unknown-approval");
        let (result, _) = fixture.publish("0123456789abcdef");
        assert_eq!(
            result.expect_err("unknown").code,
            ShellErrorCode::InvalidRequest
        );
        let (result, _) = fixture.publish("not-hex");
        assert_eq!(
            result.expect_err("malformed").code,
            ShellErrorCode::InvalidRequest
        );
    }

    // -- the list and the restart replay (HAP-001-R29) --

    /// `publications_list` replays the journal first: a `published-local`
    /// step with no registration -- the crash between publish and
    /// register -- is registered from the journaled record, once, and
    /// listed as `registered`; a second list repeats nothing.
    #[test]
    fn publications_list_resumes_a_pending_registration_from_the_journal() {
        let fixture = Fixture::new("resume");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        // Simulate the crash: publish, then erase the registration and the
        // record while keeping the journal's published-local step.
        fixture
            .publish(&approval.approval_id)
            .0
            .expect("registered");
        let journal_path = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");
        let journal = std::fs::read_to_string(&journal_path).expect("journal");
        let truncated: Vec<&str> = journal
            .lines()
            .filter(|line| {
                !line.contains("\"step\":\"registered\"") && !line.contains("\"step\":\"cleanup\"")
            })
            .collect();
        std::fs::write(&journal_path, format!("{}\n", truncated.join("\n"))).expect("truncate");
        std::fs::remove_file(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("erase the record");

        let listed = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state, ArtifactStateTag::Registered);
        assert_eq!(listed[0].publication_id, approval.publication_id);
        assert!(listed[0].reference.is_some());
        assert_eq!(
            fixture.catalog_text().lines().count(),
            1,
            "exactly one record"
        );
        assert_eq!(fixture.copies(), 1, "exactly one copy");
        let again = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("list");
        assert_eq!(again.len(), 1);
        assert_eq!(
            fixture.catalog_text().lines().count(),
            1,
            "nothing repeated"
        );
    }

    /// An empty project lists nothing, and creates nothing in the project.
    #[test]
    fn publications_list_of_a_fresh_project_is_empty_and_writes_nothing() {
        let fixture = Fixture::new("fresh");
        let listed = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("list");
        assert!(listed.is_empty());
        assert!(
            !fixture
                .project
                .path()
                .join(".omnifrons/catalog.jsonl")
                .exists()
        );
    }

    /// Every publication error maps to a fixed, slash-free catalogue
    /// message under its own code.
    #[test]
    fn publish_errors_map_to_their_codes_with_slash_free_messages() {
        use omnifrons_app::publication::{IntegrityReason, PublishError};
        let cases = [
            (
                PublishError::WorkAreaInvalid,
                ShellErrorCode::WorkAreaInvalid,
            ),
            (
                PublishError::OutboxEscape { recovery: None },
                ShellErrorCode::OutboxEscape,
            ),
            (
                PublishError::OutboxLinked { link_count: 2 },
                ShellErrorCode::OutboxLinked,
            ),
            (
                PublishError::IntegrityMismatch {
                    reason: IntegrityReason::PublishedCopyDiffers,
                },
                ShellErrorCode::IntegrityMismatch,
            ),
            (
                PublishError::Journal(omnifrons_app::publication_journal::JournalError::Corrupt),
                ShellErrorCode::WorkAreaInvalid,
            ),
            // Spike slice 5e: a corrupt catalog has a repair to offer and
            // is its own code, where one that could not be read at all
            // has none.
            (
                PublishError::Catalog(omnifrons_app::catalog_store::CatalogStoreError::Corrupt),
                ShellErrorCode::CatalogCorrupt,
            ),
            (
                PublishError::Catalog(omnifrons_app::catalog_store::CatalogStoreError::Unreadable),
                ShellErrorCode::CatalogUnavailable,
            ),
            (
                PublishError::Provider(omnifrons_app::blob_store::BlobStoreError::WriteFailed),
                ShellErrorCode::DestinationInvalid,
            ),
            (
                PublishError::Provider(omnifrons_app::blob_store::BlobStoreError::Unavailable),
                ShellErrorCode::DestinationInvalid,
            ),
            (
                PublishError::Provider(omnifrons_app::blob_store::BlobStoreError::Unprovisioned),
                ShellErrorCode::DestinationInvalid,
            ),
            (
                PublishError::Provider(omnifrons_app::blob_store::BlobStoreError::Refused),
                ShellErrorCode::DestinationInvalid,
            ),
            // A provider binary that changed since its approval is its own
            // code: the user has to re-approve it, not retry.
            (
                PublishError::Provider(omnifrons_app::blob_store::BlobStoreError::Unapproved),
                ShellErrorCode::ProviderUnapproved,
            ),
        ];
        for (error, code) in cases {
            let mapped = ShellError::from(error);
            assert_eq!(mapped.code, code);
            assert!(!mapped.message.contains('/'), "{}", mapped.message);
        }
    }

    /// The three provider failure variants keep their own fixed, path-free
    /// message on the wire, so a later renderer slice can tell them apart.
    #[test]
    fn provider_failure_variants_map_to_distinct_fixed_messages() {
        use omnifrons_app::blob_store::BlobStoreError;
        let messages: Vec<String> = [
            BlobStoreError::Unavailable,
            BlobStoreError::Unprovisioned,
            BlobStoreError::Refused,
        ]
        .into_iter()
        .map(|error| {
            ShellError::from(omnifrons_app::publication::PublishError::Provider(error)).message
        })
        .collect();
        assert_eq!(
            messages,
            [
                "the provider is unavailable; try again later",
                "no provider session or credential is available",
                "the provider refused the object",
            ]
        );
    }

    // -- concurrency (R1-001) and the other project's approval (R3-006) --

    /// Split concurrent results into how many registered and how many were
    /// acknowledged as duplicates.
    fn outcomes(results: &[Result<PublicationDto, ShellError>]) -> (usize, usize) {
        let registered = results
            .iter()
            .filter(|result| matches!(result, Ok(dto) if dto.state == ArtifactStateTag::Registered))
            .count();
        let duplicates = results
            .iter()
            .filter(|result| {
                matches!(result, Err(error) if error.code == ShellErrorCode::DuplicatePublication)
            })
            .count();
        (registered, duplicates)
    }

    /// R1-001: the publication surface is serialized per project, so two
    /// publications of the same approval racing each other yield exactly
    /// one `registered` and one `duplicate-publication`, one record, one
    /// copy, and a catalog that still reads (HAP-001-R23 under
    /// concurrency).
    #[test]
    fn concurrent_publications_of_one_approval_yield_one_record_and_a_readable_catalog() {
        let fixture = Fixture::new("concurrent-same");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let results: Vec<Result<PublicationDto, ShellError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| scope.spawn(|| fixture.publish(&approval.approval_id).0))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("a publishing thread panicked"))
                .collect()
        });
        assert_eq!(outcomes(&results), (1, 1), "got {results:?}");
        let listed = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("the catalog still reads");
        assert_eq!(listed.len(), 1);
        assert_eq!(fixture.copies(), 1, "one copy");
        assert_eq!(fixture.catalog_text().lines().count(), 1, "one record line");
    }

    /// R1-001: the same bytes approved under two names and published
    /// concurrently: one record, one alias, one copy.
    #[test]
    fn concurrent_publications_of_the_same_bytes_under_two_names_yield_one_record_and_one_alias() {
        let fixture = Fixture::new("concurrent-alias");
        std::fs::write(fixture.run_dir.join("report-copy.pdf"), PDF).expect("second file");
        fixture.restore_candidates(false);
        let first = fixture.approve("report.pdf", PDF).expect("approved");
        let second = fixture
            .approve_at(
                "report-copy.pdf",
                PDF,
                Fixture::now() + Duration::from_secs(1),
            )
            .expect("approved");
        let results: Vec<Result<PublicationDto, ShellError>> = std::thread::scope(|scope| {
            let a = scope.spawn(|| fixture.publish(&first.approval_id).0);
            let b = scope.spawn(|| fixture.publish(&second.approval_id).0);
            vec![
                a.join().expect("thread a panicked"),
                b.join().expect("thread b panicked"),
            ]
        });
        assert_eq!(outcomes(&results), (1, 1), "got {results:?}");
        let listed = publications_for(&fixture.outbox, &fixture.workspace(), &fixture.publication)
            .expect("list");
        assert_eq!(listed.len(), 1, "one record");
        let mut names = listed[0].names.clone();
        names.sort();
        assert_eq!(
            names,
            vec!["report-copy.pdf".to_string(), "report.pdf".to_string()],
            "the loser's name is the alias"
        );
        assert_eq!(fixture.copies(), 1, "one copy");
        assert_eq!(
            fixture.catalog_text().lines().count(),
            2,
            "one record line and one alias line"
        );
    }

    /// R1-001 (renderer risk review): the publication surface is frozen
    /// while any supervised process runs -- a spike default mirroring the
    /// renderer's own guard so direct IPC cannot bypass it -- with nothing
    /// recorded, and open again once none does.
    #[test]
    fn approving_and_publishing_are_refused_while_a_run_is_active() {
        let fixture = Fixture::new("run-active");
        let request = ApproveRequest {
            run_id: Some("run-1".to_string()),
            name: "run-1/report.pdf".to_string(),
            sha256: hex(PDF),
        };
        let error = approve_candidate(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &Busy,
            Fixture::now(),
            &request,
        )
        .expect_err("frozen while a run is active");
        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert!(!error.message.contains('/'));
        assert!(
            fixture.journal_text().is_empty(),
            "nothing recorded while frozen"
        );

        let approval = fixture
            .approve("report.pdf", PDF)
            .expect("open again once no run is active");
        let mut frames = Vec::new();
        let error = publish_approved(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &Busy,
            &approval.approval_id,
            &mut |frame| frames.push(frame),
        )
        .expect_err("frozen while a run is active");
        assert_eq!(error.code, ShellErrorCode::RunActive);
        assert!(frames.is_empty());
        assert_eq!(fixture.copies(), 0);
        assert!(fixture.run_dir.join("report.pdf").exists());
        assert_eq!(
            fixture.journal_text().lines().count(),
            1,
            "only the approval is recorded"
        );

        let dto = fixture
            .publish(&approval.approval_id)
            .0
            .expect("published once the run ended");
        assert_eq!(dto.state, ArtifactStateTag::Registered);
    }

    /// Unix: the same guard against a real supervised child -- `sleep`,
    /// spawned and stopped through the supervisor, the source
    /// `harness_stop` and `harness_observe` consult -- refused while it
    /// runs, allowed after its terminal state. (The Windows runner has no
    /// `sleep`; the fake-driven test above covers the logic there.)
    #[cfg(unix)]
    #[test]
    fn a_live_supervised_process_freezes_the_surface_until_it_ends() {
        use omnifrons_app::{ProcessSpec, ProcessSupervisor as _};
        let fixture = Fixture::new("run-active-live");
        let mut supervisor = omnifrons_supervisor::TokioProcessSupervisor::with_demo_launcher(
            std::path::PathBuf::from("unused-launcher"),
        );
        let id = supervisor
            .spawn(ProcessSpec::new("sleep").with_args(["30"]))
            .expect("spawn a live child");
        let request = ApproveRequest {
            run_id: Some("run-1".to_string()),
            name: "run-1/report.pdf".to_string(),
            sha256: hex(PDF),
        };
        let error = approve_candidate(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &supervisor,
            Fixture::now(),
            &request,
        )
        .expect_err("frozen while the child runs");
        assert_eq!(error.code, ShellErrorCode::RunActive);

        supervisor
            .stop(id, Duration::from_secs(5))
            .expect("the child stops within the deadline");
        let approval = approve_candidate(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &supervisor,
            Fixture::now(),
            &request,
        )
        .expect("open once the child reached its terminal state");
        let mut frames = Vec::new();
        let dto = publish_approved(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &supervisor,
            &approval.approval_id,
            &mut |frame| frames.push(frame),
        )
        .expect("published with no run active");
        assert_eq!(dto.state, ArtifactStateTag::Registered);
    }

    /// R3-006: an approval recorded under project A cannot publish while
    /// project B is active -- the journal is device-wide, the approval is
    /// not -- and nothing of B's is touched.
    #[test]
    fn publishing_an_approval_under_another_project_is_invalid_request_and_touches_nothing() {
        let fixture = Fixture::new("other-project");
        let approval = fixture
            .approve("report.pdf", PDF)
            .expect("approved under project A");
        let other = TempDir::new("other-project-b");
        let policy_path = other.path().join(POLICY_FILE_PATH);
        std::fs::create_dir_all(policy_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&policy_path, r#"{"schema": 1, "assetRootId": "main"}"#).expect("policy");
        let mut frames = Vec::new();
        let error = publish_approved(
            &fixture.outbox,
            &other.workspace(),
            &fixture.publication,
            &Idle,
            &approval.approval_id,
            &mut |frame| frames.push(frame),
        )
        .expect_err("another project's approval");
        assert_eq!(error.code, ShellErrorCode::InvalidRequest);
        assert!(frames.is_empty());
        assert!(
            !other.path().join(".omnifrons/catalog.jsonl").exists(),
            "nothing written to B's catalog"
        );
        assert!(
            fixture.run_dir.join("report.pdf").exists(),
            "A's entry untouched"
        );
        assert_eq!(fixture.copies(), 0, "nothing copied");
    }

    // -- approval from the whole-outbox inventory (spike slice 5c,
    // HAP-001-R11, R12, R17, R22) --

    impl Fixture {
        /// The project's outbox directory.
        fn outbox_dir(&self) -> PathBuf {
            self.project.path().join(".omnifrons/outbox")
        }

        /// How many candidate handles the table holds right now.
        fn held_handles(&self) -> usize {
            self.outbox.runs.lock().expect("table").held_handles()
        }

        /// Approve an entry the whole-outbox inventory listed: no run.
        fn approve_unattributed(
            &self,
            name: &str,
            sha256: &str,
        ) -> Result<ArtifactApprovalDto, ShellError> {
            approve_candidate(
                &self.outbox,
                &self.workspace(),
                &self.publication,
                &Idle,
                Self::now(),
                &ApproveRequest {
                    run_id: None,
                    name: name.to_string(),
                    sha256: sha256.to_string(),
                },
            )
        }

        /// The first Catalog record line, parsed.
        fn first_record(&self) -> serde_json::Value {
            serde_json::from_str(self.catalog_text().lines().next().expect("a record line"))
                .expect("json")
        }
    }

    /// An outbox-root entry -- listed by `candidates_list {}` with no run
    /// -- is approved with `runId: null`: the entry is re-opened once under
    /// the single-handle discipline, its digest from that handle must equal
    /// the request's, the approval records the unattributed fact and no
    /// run, the re-opened handle is held and counted against the D22 cap,
    /// and its publication takes that handle and registers
    /// `producer: unattributed`, found under no run.
    #[test]
    fn approving_an_unattributed_root_entry_holds_its_handle_and_publishes_unattributed() {
        let fixture = Fixture::new("unattributed-root");
        std::fs::write(fixture.outbox_dir().join("dropped.pdf"), PDF).expect("root entry");
        let held_before = fixture.held_handles();
        let dto = fixture
            .approve_unattributed("dropped.pdf", &hex(PDF))
            .expect("approved");
        assert_eq!(dto.run_id, None);
        assert_eq!(dto.name, "dropped.pdf");
        assert_eq!(dto.display_name, "dropped.pdf");
        assert_eq!(dto.attribution, AttributionDto::Unattributed);
        assert_eq!(dto.class, "generated-heavy");
        assert_eq!(dto.detected_type, "pdf");
        assert_eq!(dto.sha256_short, hex(PDF)[..8]);
        assert!(
            dto.handle_held,
            "the re-opened handle is held for the publication"
        );
        assert_eq!(
            fixture.held_handles(),
            held_before + 1,
            "the cap counts the re-opened handle"
        );
        let line: serde_json::Value =
            serde_json::from_str(fixture.journal_text().lines().next().expect("line"))
                .expect("json");
        assert_eq!(line["runId"], serde_json::Value::Null);
        assert_eq!(
            line["attribution"],
            serde_json::json!({"kind": "unattributed"})
        );
        assert_eq!(line["adapterId"], serde_json::Value::Null);
        assert_eq!(line["executableApprovalId"], serde_json::Value::Null);

        let (result, frames) = fixture.publish(&dto.approval_id);
        let published = result.expect("registered");
        assert_eq!(published.state, ArtifactStateTag::Registered);
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );
        assert_eq!(
            fixture.held_handles(),
            held_before,
            "the publication took the held handle"
        );
        assert_eq!(
            fixture.first_record()["record"]["provenance"]["producer"],
            serde_json::json!({"kind": "unattributed", "foundUnderRunId": null})
        );
        // R3-003: unix removes the entry through the directory handle;
        // elsewhere the identity check is unverifiable and the entry stays
        // (disclosed), exactly as the run-entry publication above.
        #[cfg(unix)]
        assert!(!fixture.outbox_dir().join("dropped.pdf").exists());
        #[cfg(not(unix))]
        assert!(fixture.outbox_dir().join("dropped.pdf").exists());
    }

    /// An entry under a run subdirectory the table does not remember is
    /// approved the same way; the subdirectory is a location fact the name
    /// carries -- never provenance -- recorded on the Catalog record as
    /// `foundUnderRunId` while the approval itself names no run
    /// (HAP-001-R11, R36).
    #[test]
    fn approving_an_entry_under_a_forgotten_run_records_its_subdirectory_as_a_location_fact() {
        let fixture = Fixture::new("unattributed-forgotten");
        let forgotten = fixture.outbox_dir().join("run-old");
        std::fs::create_dir(&forgotten).expect("a subdirectory the table never remembered");
        std::fs::write(forgotten.join("stray.png"), PNG).expect("entry");
        let dto = fixture
            .approve_unattributed("run-old/stray.png", &hex(PNG))
            .expect("approved");
        assert_eq!(dto.run_id, None);
        assert_eq!(dto.name, "run-old/stray.png");
        assert_eq!(dto.display_name, "stray.png");
        assert_eq!(dto.attribution, AttributionDto::Unattributed);
        let (result, _) = fixture.publish(&dto.approval_id);
        assert_eq!(
            result.expect("registered").state,
            ArtifactStateTag::Registered
        );
        assert_eq!(
            fixture.first_record()["record"]["provenance"]["producer"],
            serde_json::json!({"kind": "unattributed", "foundUnderRunId": "run-old"})
        );
    }

    /// R3-004 (slice 5c reliability review): a run the table remembers but
    /// has not inventoried -- it has not ended yet, or its inventory failed
    /// -- is treated as forgotten by the whole-outbox path, since there is
    /// no attribution to approve under. The entry is approved unattributed
    /// and its subdirectory rides the record as `foundUnderRunId`, a
    /// location fact only; the run's adapter and executable approval, which
    /// the record does hold, stand in nowhere (HAP-001-R11, R36).
    #[test]
    fn approving_an_entry_of_a_remembered_run_with_no_inventory_is_unattributed() {
        let fixture = Fixture::new("unattributed-not-inventoried");
        let run_id = RunId::new("run-2").expect("valid");
        let workspace = fixture.workspace();
        let policy = omnifrons_app::outbox_policy::OutboxPolicyStore::load(
            &fixture.outbox.policy_store,
            &workspace,
        )
        .expect("policy loads");
        let prepared = fixture
            .outbox
            .preparer
            .prepare(&workspace, &OutboxPath::default_path(), &run_id)
            .expect("prepare");
        std::fs::write(prepared.path.join("dropped.pdf"), PDF).expect("entry");
        {
            let mut runs = fixture.outbox.runs.lock().expect("table");
            // Remembered, never inventoried: no candidates are stored.
            runs.insert(
                ProcessId(9),
                RunRecord::with_provenance(
                    prepared,
                    policy,
                    Some(AdapterId::claude_code()),
                    Some(ApprovalId(42)),
                ),
            );
        }
        let dto = fixture
            .approve_unattributed("run-2/dropped.pdf", &hex(PDF))
            .expect("approved");
        assert_eq!(dto.run_id, None);
        assert_eq!(dto.name, "run-2/dropped.pdf");
        assert_eq!(dto.display_name, "dropped.pdf");
        assert_eq!(dto.attribution, AttributionDto::Unattributed);
        let line: serde_json::Value =
            serde_json::from_str(fixture.journal_text().lines().next().expect("line"))
                .expect("json");
        assert_eq!(line["runId"], serde_json::Value::Null);
        assert_eq!(
            line["attribution"],
            serde_json::json!({"kind": "unattributed"})
        );
        assert_eq!(line["adapterId"], serde_json::Value::Null);
        assert_eq!(line["executableApprovalId"], serde_json::Value::Null);

        let (result, _) = fixture.publish(&dto.approval_id);
        assert_eq!(
            result.expect("registered").state,
            ArtifactStateTag::Registered
        );
        assert_eq!(
            fixture.first_record()["record"]["provenance"]["producer"],
            serde_json::json!({"kind": "unattributed", "foundUnderRunId": "run-2"})
        );
    }

    /// HAP-001-R20: an entry whose link count is greater than one is
    /// refused as `outbox-linked` from its re-opened handle -- the bytes
    /// are reachable under a second name, so the outbox does not own them
    /// alone. Nothing is journaled and no handle is held (R3-002).
    #[cfg(unix)] // the link count is read from the handle on unix only
    #[test]
    fn approving_with_no_run_refuses_an_entry_a_second_link_reaches() {
        let fixture = Fixture::new("unattributed-linked");
        let entry = fixture.outbox_dir().join("dropped.pdf");
        std::fs::write(&entry, PDF).expect("root entry");
        std::fs::hard_link(&entry, fixture.outbox_dir().join("also-dropped.pdf"))
            .expect("a second link to the same bytes");
        let held_before = fixture.held_handles();
        let error = fixture
            .approve_unattributed("dropped.pdf", &hex(PDF))
            .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::OutboxLinked);
        assert!(!error.message.contains('/'), "{}", error.message);
        assert!(fixture.journal_text().is_empty(), "nothing recorded");
        assert_eq!(fixture.held_handles(), held_before, "no handle held");
        assert!(entry.exists(), "the entry is left where it was");
    }

    /// The Windows counterpart of the test above: `std` exposes no link
    /// count through a handle there, so the same fixture is an ordinary
    /// candidate and the approval stands. `outbox-linked` cannot be
    /// produced off unix -- the residual slices 5a, 5b, and 5c disclose.
    ///
    /// The second link may or may not exist on this platform (R1-005):
    /// `CreateHardLinkW` needs NTFS or `ReFS` on a single volume and is
    /// refused on FAT, `exFAT`, or a mapped network temp, and the fixture
    /// sits under the system temp directory. This test asserts the
    /// *absence* of link detection, so a link that could not be created
    /// costs it nothing -- the approval must succeed, be unattributed, and
    /// hold its handle either way -- and a fixture that the filesystem
    /// refuses must not be read as a product failure.
    #[cfg(not(unix))]
    #[test]
    fn approving_with_no_run_cannot_see_a_second_link_off_unix() {
        let fixture = Fixture::new("unattributed-linked-other");
        let entry = fixture.outbox_dir().join("dropped.pdf");
        std::fs::write(&entry, PDF).expect("root entry");
        // Tolerated, never required: see the note above.
        let _ = std::fs::hard_link(&entry, fixture.outbox_dir().join("also-dropped.pdf"));
        let dto = fixture
            .approve_unattributed("dropped.pdf", &hex(PDF))
            .expect("approved: the link count is invisible here");
        assert_eq!(dto.attribution, AttributionDto::Unattributed);
        assert!(dto.handle_held);
    }

    /// HAP-001-R22 binds the approval to the digest the listing showed: an
    /// entry rewritten between the listing and the approval is refused as
    /// `integrity-mismatch` from its re-opened handle; nothing is recorded
    /// and no handle is held.
    #[test]
    fn approving_with_no_run_refuses_a_digest_that_changed_since_the_listing() {
        let fixture = Fixture::new("unattributed-changed");
        std::fs::write(fixture.outbox_dir().join("dropped.pdf"), PDF).expect("entry");
        let listed = hex(PDF);
        std::fs::write(
            fixture.outbox_dir().join("dropped.pdf"),
            b"%PDF-1.7\nrewritten after the listing\n",
        )
        .expect("rewrite");
        let held_before = fixture.held_handles();
        let error = fixture
            .approve_unattributed("dropped.pdf", &listed)
            .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::IntegrityMismatch);
        assert!(!error.message.contains('/'), "{}", error.message);
        assert!(fixture.journal_text().is_empty(), "nothing recorded");
        assert_eq!(fixture.held_handles(), held_before, "no handle held");
    }

    /// A link planted at the name is never dereferenced: the no-follow open
    /// refuses it as `outbox-escape` (HAP-001-R15), and nothing is recorded.
    #[cfg(unix)] // a symbolic link fixture
    #[test]
    fn approving_with_no_run_refuses_a_link_planted_at_the_name() {
        let fixture = Fixture::new("unattributed-link");
        std::os::unix::fs::symlink(
            fixture.project.path().join("elsewhere.pdf"),
            fixture.outbox_dir().join("link.pdf"),
        )
        .expect("plant a link");
        let error = fixture
            .approve_unattributed("link.pdf", &hex(PDF))
            .expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::OutboxEscape);
        assert!(!error.message.contains('/'), "{}", error.message);
        assert!(fixture.journal_text().is_empty(), "nothing recorded");
    }

    /// HAP-001 D22: with 32 handles already held across the remembered
    /// runs, an unattributed approval is still recorded -- its facts were
    /// verified from the re-opened handle -- but the handle is released,
    /// the payload says so, and the publication re-opens the entry when its
    /// turn comes (HAP-001-R17).
    #[test]
    fn an_unattributed_approval_beyond_the_handle_cap_is_recorded_without_a_held_handle() {
        use omnifrons_app::run_outbox::MAX_HELD_HANDLES;
        let fixture = Fixture::new("unattributed-cap");
        // The remembered run holds three entries; fill it to the cap.
        for n in 0..(MAX_HELD_HANDLES - 3) {
            std::fs::write(
                fixture.run_dir.join(format!("filler-{n}.pdf")),
                format!("%PDF-1.7\nfiller {n}\n"),
            )
            .expect("filler");
        }
        fixture.restore_candidates(false);
        assert_eq!(fixture.held_handles(), MAX_HELD_HANDLES);
        std::fs::write(fixture.outbox_dir().join("dropped.pdf"), PDF).expect("root entry");
        let dto = fixture
            .approve_unattributed("dropped.pdf", &hex(PDF))
            .expect("approved beyond the cap");
        assert!(
            !dto.handle_held,
            "the cap is full: the handle is released, not held, and the payload says so"
        );
        assert_eq!(fixture.held_handles(), MAX_HELD_HANDLES);
        assert_eq!(fixture.journal_text().lines().count(), 1, "recorded");
        let (result, frames) = fixture.publish(&dto.approval_id);
        assert_eq!(
            result.expect("re-opened and registered").state,
            ArtifactStateTag::Registered
        );
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered
            ]
        );
    }

    /// An entry of a run the table remembers with its inventory is approved
    /// through that run id, so its attribution and provenance are the
    /// inventory's: `runId: null` for it is `invalid-request`; so are a
    /// traversal, a deeper path, an empty component, and a name nothing in
    /// the outbox carries.
    #[test]
    fn approving_with_no_run_refuses_a_remembered_runs_entry_and_malformed_names() {
        let fixture = Fixture::new("unattributed-invalid");
        for name in [
            "run-1/report.pdf",
            "../report.pdf",
            "run-1/deeper/report.pdf",
            "missing.pdf",
            ".",
            "..",
            "",
            "run-1/",
            "/report.pdf",
            "run-1\\report.pdf",
        ] {
            let error = fixture
                .approve_unattributed(name, &hex(PDF))
                .expect_err(name);
            assert_eq!(
                error.code,
                ShellErrorCode::InvalidRequest,
                "{name}: {}",
                error.message
            );
            assert!(!error.message.contains('/'), "{}", error.message);
        }
        assert!(fixture.journal_text().is_empty(), "nothing recorded");
    }

    /// A workspace change releases every held handle, the unattributed
    /// approvals' included (spike slice 5 R1-010, extended).
    #[test]
    fn forgetting_the_runs_releases_the_held_unattributed_handles_too() {
        let fixture = Fixture::new("unattributed-forget");
        std::fs::write(fixture.outbox_dir().join("dropped.pdf"), PDF).expect("root entry");
        let held_before = fixture.held_handles();
        fixture
            .approve_unattributed("dropped.pdf", &hex(PDF))
            .expect("approved");
        assert_eq!(fixture.held_handles(), held_before + 1);
        fixture.outbox.forget_runs();
        assert_eq!(fixture.held_handles(), 0);
    }

    // -- spike slice 5e: the recovery entry an escape actually writes --

    /// HAP-001-R18 end to end, over the real adapters: the entry's name
    /// stops holding the file the handle holds, nothing is published, and
    /// the held bytes become a recovery entry that `recovery_list` then
    /// shows with the escaped publication's identity. This is the state
    /// the recovery module's own fixture arranges directly; running it
    /// once for real is what says that arrangement is the truth.
    ///
    /// Unix only: `FsOutboxEntryOps` compares device and inode by handle,
    /// which `std` does not offer on Windows -- it reports `Unverifiable`
    /// there, so no escape is ever detected and no recovery entry is ever
    /// written. The `#[cfg(not(unix))]` counterpart below performs the
    /// **same swap** and asserts that residual.
    #[cfg(unix)]
    #[test]
    fn an_escape_writes_a_recovery_entry_the_listing_then_shows() {
        let fixture = Fixture::new("escape-recovery");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        assert!(approval.handle_held, "the run record holds the handle");

        // The name stops naming the handle's file: a different file is put
        // there while the approved one is still open.
        let entry = fixture.run_dir.join("report.pdf");
        std::fs::remove_file(&entry).expect("unlink the approved name");
        std::fs::write(&entry, b"%PDF-1.7\nsomeone else's bytes\n").expect("a different file");

        let (result, frames) = fixture.publish(&approval.approval_id);
        let error = result.expect_err("nothing is published");
        assert_eq!(error.code, ShellErrorCode::OutboxEscape);
        assert!(
            error.message.contains("recovery entry"),
            "the message says the bytes were kept: {}",
            error.message
        );
        assert_eq!(
            frames
                .iter()
                .map(|frame| match frame {
                    ArtifactStateFrame::ArtifactState { state, .. } => *state,
                })
                .collect::<Vec<_>>(),
            vec![ArtifactStateTag::OutboxEscape],
        );

        let listed = crate::ipc::recovery::recovery_list_for(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
        )
        .expect("the listing reads the journal");
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(
            listed[0].sha256,
            hex(PDF),
            "the entry is filed under the digest of the bytes that were held",
        );
        assert_eq!(
            listed[0].recovered_from, approval.publication_id,
            "and the journal says which publication escaped",
        );
        assert_eq!(listed[0].size, Some(PDF.len() as u64));
        assert!(listed[0].usable);
    }

    /// The Windows residual, asserted over the swap that provokes it
    /// rather than over an untouched entry: the approved name is made to
    /// stop naming the file the held handle holds, exactly as in the unix
    /// test above, and **nothing detects it**. `FsOutboxEntryOps` has no
    /// by-handle identity comparison in `std` on this platform, so it
    /// reports `Unverifiable`, the transaction publishes from the held
    /// handle, and no recovery entry is written at all -- `recovery_list`
    /// is empty. HAP-001-R19 requires this disclosed, not closed.
    ///
    /// The swap is a **rename**, not an unlink and a re-create: Windows
    /// leaves an unlinked name in a delete-pending state while a handle
    /// is open on it, so the re-create at that name would fail and the
    /// fixture, not the residual, would be what the test observed. A
    /// rename of an open file succeeds there -- `std` opens with
    /// `FILE_SHARE_DELETE` -- and leaves the name free for the different
    /// file that follows, which is the same end state the unix swap
    /// reaches.
    ///
    /// Its counterpart above is what says this body is really checked:
    /// with this gate flipped to `#[cfg(unix)]` the test **fails** on
    /// Linux, where the identity comparison exists, because the escape is
    /// detected and the listing is not empty. A green here is therefore a
    /// statement about the platform and not about the fixture.
    #[cfg(not(unix))]
    #[test]
    fn an_escape_is_not_detected_where_there_is_no_by_handle_identity() {
        let fixture = Fixture::new("escape-residual");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        assert!(approval.handle_held, "the run record holds the handle");

        // The name stops naming the handle's file.
        let entry = fixture.run_dir.join("report.pdf");
        std::fs::rename(&entry, fixture.run_dir.join("moved-aside.pdf"))
            .expect("rename the approved name out of the way");
        std::fs::write(&entry, b"%PDF-1.7\nsomeone else's bytes\n").expect("a different file");

        let (result, _frames) = fixture.publish(&approval.approval_id);
        assert!(
            result.is_ok(),
            "no escape was detected: the copy still comes from the held handle and verifies: \
             {result:?}",
        );
        let listed = crate::ipc::recovery::recovery_list_for(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
        )
        .expect("the listing reads the journal");
        assert!(
            listed.is_empty(),
            "and nothing was recovered, because nothing was detected: {listed:?}",
        );
    }

    // -- the Proton Drive provider (issue #269) --

    use std::collections::BTreeSet;

    use crate::ipc::dto::ProviderReasonTag;

    use omnifrons_domain::publication::{
        JournalEntry, JournalStep, ProviderState, PublicationIdentity, StepEntry, StepOutcome,
    };

    use crate::ipc::provider::test_support::fake_proton_drive;
    use crate::ipc::provider::{hydrate_publication, retry_upload};
    use crate::provider_state::ProviderChoice;

    use super::{
        availability_of, device_copy_verified, publications_for_with, publications_listing,
        publish_approved_with,
    };
    use omnifrons_adapters::JsonlCatalogStore;
    use omnifrons_app::catalog_store::CatalogStore as _;
    use omnifrons_app::content_hasher::ContentHasher;

    fn proton() -> ProviderChoice {
        proton_at(fake_proton_drive())
    }

    /// The choice an approval of the file at `binary` resolves to: its own
    /// SHA-256, read from the file, as the approval records it.
    fn proton_at(binary: PathBuf) -> ProviderChoice {
        let approved = std::fs::File::open(&binary)
            .and_then(|mut file| Sha2Hasher::new().digest_reader(&mut file))
            .expect("the binary hashes")
            .0;
        ProviderChoice::Proton { binary, approved }
    }

    /// The fake's state directory under a device's work area.
    fn fake_dir(device: &Path) -> PathBuf {
        device.join("work-area/proton-drive-cache/fake")
    }

    fn set_fake_mode(device: &Path, modes: &[&str]) {
        let dir = fake_dir(device);
        std::fs::create_dir_all(&dir).expect("fake dir");
        if modes.is_empty() {
            let _ = std::fs::remove_file(dir.join("mode"));
        } else {
            std::fs::write(dir.join("mode"), modes.join("\n")).expect("mode");
        }
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("dir");
        for entry in std::fs::read_dir(from).expect("read").flatten() {
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).expect("copy");
            }
        }
    }

    impl Fixture {
        fn publish_with(
            &self,
            choice: &ProviderChoice,
            approval_id: &str,
        ) -> (Result<PublicationDto, ShellError>, Vec<ArtifactStateFrame>) {
            let mut frames = Vec::new();
            let result = publish_approved_with(
                &self.outbox,
                &self.workspace(),
                &self.publication,
                &Idle,
                choice,
                approval_id,
                &mut |frame| frames.push(frame),
            );
            (result, frames)
        }

        fn list_with(&self, choice: &ProviderChoice) -> Vec<PublicationDto> {
            publications_for_with(
                &self.outbox,
                &self.workspace(),
                &self.publication,
                &mut || Ok(choice.clone()),
            )
            .expect("list")
        }

        /// Publish `report.pdf` through `choice` and return its id.
        fn published_through(&self, choice: &ProviderChoice) -> (PublicationDto, String) {
            let approval = self.approve("report.pdf", PDF).expect("approved");
            let dto = self
                .publish_with(choice, &approval.approval_id)
                .0
                .expect("published");
            (dto, approval.publication_id)
        }

        fn retry(&self, choice: &ProviderChoice, id: &str) -> Result<PublicationDto, ShellError> {
            retry_upload(&self.workspace(), &self.publication, &Idle, choice, id)
        }

        fn remote_copy(&self, id: &str) -> PathBuf {
            fake_dir(self.device.path())
                .join("remote/Omnifrons/main")
                .join(id)
        }
    }

    // -- the availability derivation (HAP-001-R27) --

    fn step(id: &PublicationIdentity, step: JournalStep, outcome: StepOutcome) -> JournalEntry {
        JournalEntry::Step(Box::new(StepEntry {
            publication_id: *id,
            approval_id: omnifrons_domain::publication::ArtifactApprovalId(1),
            step,
            outcome,
            digest: omnifrons_domain::executable::Sha256Digest([1; 32]),
            reason: None,
            at: SystemTime::UNIX_EPOCH,
            record: None,
            recovery: None,
        }))
    }

    /// `local` only when this device verified the bytes: its journal, or a
    /// remembered hydrate, and the bytes verify now. `remote-only` when the
    /// record is synced and no observation exists; `unknown` otherwise. A
    /// record alone never says `local`, and neither does an observation
    /// whose bytes no longer verify (issue #364).
    #[test]
    fn availability_is_local_only_when_this_device_verified_the_bytes() {
        let id = PublicationIdentity(omnifrons_domain::executable::Sha256Digest([9; 32]));
        let other = PublicationIdentity(omnifrons_domain::executable::Sha256Digest([8; 32]));
        let journal = vec![step(&id, JournalStep::PublishedLocal, StepOutcome::Ok)];
        let failed_journal = vec![step(&id, JournalStep::PublishedLocal, StepOutcome::Failed)];
        let remembered: BTreeSet<String> = [id.to_hex()].into();
        let nothing = BTreeSet::new();
        let synced = Some(ProviderState::Synced);
        let pending = Some(ProviderState::Pending);

        // Journal: local whatever the provider says.
        assert_eq!(
            availability_of(&journal, &id, pending, &nothing, true),
            AvailabilityTag::Local
        );
        assert_eq!(
            availability_of(&journal, &id, synced, &nothing, true),
            AvailabilityTag::Local
        );
        // A remembered hydrate: local without any journal.
        assert_eq!(
            availability_of(&[], &id, synced, &remembered, true),
            AvailabilityTag::Local
        );
        // Synced, nothing verified here: remote-only.
        assert_eq!(
            availability_of(&[], &id, synced, &nothing, true),
            AvailabilityTag::RemoteOnly
        );
        assert_eq!(
            availability_of(&failed_journal, &id, synced, &nothing, true),
            AvailabilityTag::RemoteOnly,
            "a failed local step verified nothing"
        );
        // Not synced, nothing verified here: unknown.
        for state in [
            Some(ProviderState::Pending),
            Some(ProviderState::Failed),
            Some(ProviderState::Unavailable),
            None,
        ] {
            assert_eq!(
                availability_of(&[], &id, state, &nothing, true),
                AvailabilityTag::Unknown
            );
        }
        // Another publication's journal line or observation is not this one's.
        assert_eq!(
            availability_of(&journal, &other, synced, &remembered, true),
            AvailabilityTag::RemoteOnly
        );
        // An observation whose bytes no longer verify here is not `local`.
        assert_eq!(
            availability_of(&journal, &id, synced, &nothing, false),
            AvailabilityTag::RemoteOnly
        );
        assert_eq!(
            availability_of(&journal, &id, pending, &nothing, false),
            AvailabilityTag::Unknown
        );
        assert_eq!(
            availability_of(&[], &id, synced, &remembered, false),
            AvailabilityTag::RemoteOnly
        );
        // And verified bytes without an observation are not `local` either.
        assert_eq!(
            availability_of(&[], &id, synced, &nothing, true),
            AvailabilityTag::RemoteOnly
        );
    }

    /// An over-limit refusal has its own code and a path-free message.
    #[test]
    fn over_limit_is_its_own_code() {
        use omnifrons_app::publication::PublishError;
        let error = ShellError::from(PublishError::OverLimit { limit: 5, size: 9 });
        assert_eq!(error.code, ShellErrorCode::OverLimit);
        assert!(!error.message.contains('/'));
        // The wire message names the size and the limit, and that nothing
        // was copied.
        assert!(error.message.contains("9 bytes"), "{}", error.message);
        assert!(error.message.contains("5 bytes"), "{}", error.message);
        assert!(error.message.contains("nothing was copied"));
        let wire = serde_json::to_value(&error).expect("json");
        assert_eq!(wire["code"], "over-limit");
    }

    // -- publishing through the Proton Drive CLI --

    /// With the provider approved and signed in, a publish uploads and
    /// confirms: `provider-synced`, the provider state `synced` with no
    /// reason, availability `local` (this device verified the bytes), the
    /// CLI's cache owner-only under the work area -- and the list agrees.
    #[test]
    fn a_publish_through_proton_ends_synced_and_local() {
        let fixture = Fixture::new("proton-synced");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let (result, frames) = fixture.publish_with(&proton(), &approval.approval_id);
        let dto = result.expect("published");
        assert_eq!(dto.state, ArtifactStateTag::ProviderSynced);
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(dto.provider_reason, None);
        assert_eq!(dto.availability, AvailabilityTag::Local);
        assert!(states(&frames).contains(&ArtifactStateTag::ProviderSynced));
        assert_eq!(
            std::fs::read(fixture.remote_copy(&approval.publication_id)).expect("remote copy"),
            PDF,
            "the object reached the (fake) remote"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode =
                std::fs::metadata(fixture.device.path().join("work-area/proton-drive-cache"))
                    .expect("cache dir")
                    .permissions()
                    .mode();
            assert_eq!(mode & 0o077, 0, "the CLI's cache is owner-only");
        }
        let listed = fixture.list_with(&proton());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(listed[0].availability, AvailabilityTag::Local);
        assert_eq!(listed[0], dto, "publish and list report the same state");
    }

    /// A stale approval refuses the provider before anything is copied: no
    /// upload, no copy, no frame, the entry kept -- never a silent fall
    /// back to the local directory.
    #[test]
    fn a_stale_provider_refuses_the_publish_and_copies_nothing() {
        let fixture = Fixture::new("proton-stale");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let (result, frames) = fixture.publish_with(&ProviderChoice::Stale, &approval.approval_id);
        let error = result.expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::ProviderApprovalStale);
        assert!(!error.message.contains('/'));
        assert!(frames.is_empty());
        assert_eq!(fixture.copies(), 0, "nothing copied");
        assert!(fixture.run_dir.join("report.pdf").exists(), "entry kept");
        assert!(
            !fixture.catalog_text().contains("publicationId"),
            "no record"
        );
        assert!(!fake_dir(fixture.device.path()).exists(), "no CLI call");
    }

    /// An absent session blocks the upload only: the publication
    /// registers, its provider state is `pending` with reason
    /// `unprovisioned-secret`, the local copy stands. Signing in and
    /// retrying then syncs it, and the list reads the same.
    #[test]
    fn an_absent_session_blocks_the_upload_only_and_a_retry_syncs_it() {
        let fixture = Fixture::new("proton-unprovisioned");
        set_fake_mode(fixture.device.path(), &["logged-out"]);
        let (published, id) = fixture.published_through(&proton());
        assert_eq!(published.state, ArtifactStateTag::Registered);
        assert_eq!(published.provider_state, Some(ProviderStateTag::Pending));
        assert_eq!(
            published.provider_reason,
            Some(ProviderReasonTag::UnprovisionedSecret)
        );
        assert_eq!(published.availability, AvailabilityTag::Local);
        assert_eq!(fixture.copies(), 1, "the local copy stands");

        let still = fixture.retry(&proton(), &id).expect("retried");
        assert_eq!(still.provider_state, Some(ProviderStateTag::Pending));
        assert_eq!(
            still.provider_reason,
            Some(ProviderReasonTag::UnprovisionedSecret)
        );

        set_fake_mode(fixture.device.path(), &[]);
        let synced = fixture
            .retry(&proton(), &id)
            .expect("retried after sign-in");
        assert_eq!(synced.state, ArtifactStateTag::ProviderSynced);
        assert_eq!(synced.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(synced.provider_reason, None);
        let listed = fixture.list_with(&proton());
        assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Synced));
    }

    /// A retry runs only for pending or unavailable records: a synced one
    /// is refused, a failed one is refused, and nothing runs.
    #[test]
    fn a_retry_is_refused_for_synced_and_failed_records() {
        let synced_fixture = Fixture::new("retry-synced");
        let (_, id) = synced_fixture.published_through(&proton());
        let calls_before =
            std::fs::read_to_string(fake_dir(synced_fixture.device.path()).join("calls.jsonl"))
                .expect("calls")
                .lines()
                .count();
        let error = synced_fixture.retry(&proton(), &id).expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
        let calls_after =
            std::fs::read_to_string(fake_dir(synced_fixture.device.path()).join("calls.jsonl"))
                .expect("calls")
                .lines()
                .count();
        assert_eq!(calls_before, calls_after, "no CLI call for a synced record");

        // A copy this device published and that is now gone here and at the
        // remote (the upload never ran) is terminal (#279): the retry
        // records `provider-failed` / `locator-broken`, and the record is
        // then no longer retryable.
        let gone_fixture = Fixture::new("retry-gone");
        set_fake_mode(gone_fixture.device.path(), &["logged-out"]);
        let (_, id) = gone_fixture.published_through(&proton());
        std::fs::remove_file(
            gone_fixture
                .device
                .path()
                .join("asset-roots/main")
                .join(&id),
        )
        .expect("the local copy goes");
        set_fake_mode(gone_fixture.device.path(), &[]);
        let broken = gone_fixture
            .retry(&proton(), &id)
            .expect("the outcome is recorded");
        assert_eq!(broken.provider_state, Some(ProviderStateTag::Failed));
        assert_eq!(
            broken.provider_reason,
            Some(ProviderReasonTag::LocatorBroken)
        );
        assert_eq!(
            broken.availability,
            AvailabilityTag::Unknown,
            "the copy this device held is gone: the retry's answer is not local"
        );
        let error = gone_fixture.retry(&proton(), &id).expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused, "no longer retryable");

        // A failed record is refused.
        let failed_fixture = Fixture::new("retry-failed");
        let (_, id) = failed_fixture.published_through(&proton());
        let catalog = omnifrons_adapters::JsonlCatalogStore::open(&failed_fixture.workspace())
            .expect("catalog");
        omnifrons_app::catalog_store::CatalogStore::record_provider_state(
            &catalog,
            &omnifrons_domain::publication::PublicationIdentity::from_hex(&id).expect("id"),
            omnifrons_domain::publication::ProviderStateChange {
                state: omnifrons_domain::publication::ProviderState::Failed,
                reason: Some("provider-failed".to_string()),
                confirmation_kind: None,
                at: std::time::SystemTime::UNIX_EPOCH,
            },
        )
        .expect("failed");
        let error = failed_fixture.retry(&proton(), &id).expect_err("refused");
        assert_eq!(error.code, ShellErrorCode::Refused);
    }

    /// A retry needs an approved provider, a well-formed id of a registered
    /// publication, and no active run: each refusal has its own code and
    /// nothing runs.
    #[test]
    fn a_retry_with_no_provider_a_bad_id_or_an_active_run_is_refused() {
        let fixture = Fixture::new("retry-refusals");
        let (_, id) = fixture.published_through(&ProviderChoice::Local);
        let code = |result: Result<PublicationDto, ShellError>| result.expect_err("refused").code;
        assert_eq!(
            code(fixture.retry(&ProviderChoice::Local, &id)),
            ShellErrorCode::ProviderNotConfigured
        );
        assert_eq!(
            code(fixture.retry(&ProviderChoice::Stale, &id)),
            ShellErrorCode::ProviderApprovalStale
        );
        assert_eq!(
            code(fixture.retry(&proton(), "not-hex")),
            ShellErrorCode::InvalidRequest
        );
        assert_eq!(
            code(fixture.retry(&proton(), &"ab".repeat(32))),
            ShellErrorCode::InvalidRequest
        );
        assert_eq!(
            code(retry_upload(
                &fixture.workspace(),
                &fixture.publication,
                &Busy,
                &proton(),
                &id
            )),
            ShellErrorCode::RunActive
        );
        assert!(!fake_dir(fixture.device.path()).exists(), "no CLI call");
    }

    /// A second device that never published lists a synced record as
    /// `remote-only`; hydrating it makes the bytes visible only once
    /// verified, remembers the verified copy on that device alone, and the
    /// list then says `local`. The first device is untouched.
    #[test]
    fn a_hydrate_makes_a_remote_only_asset_local_and_remembers_it() {
        let fixture = Fixture::new("hydrate");
        let (_, id) = fixture.published_through(&proton());
        let second = TempDir::new("hydrate-second-device");
        let other = PublicationState::under(second.path());
        copy_dir(&fake_dir(fixture.device.path()), &fake_dir(second.path()));
        let list = |state: &PublicationState| {
            publications_for_with(&fixture.outbox, &fixture.workspace(), state, &mut || {
                Ok(proton())
            })
            .expect("list")
        };

        assert_eq!(list(&other)[0].availability, AvailabilityTag::RemoteOnly);
        assert_eq!(
            list(&fixture.publication)[0].availability,
            AvailabilityTag::Local
        );

        let dto =
            hydrate_publication(&fixture.workspace(), &other, &proton(), &id).expect("hydrated");
        assert_eq!(dto.availability, AvailabilityTag::Local);
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(
            std::fs::read(second.path().join("asset-roots/main").join(&id)).expect("copy"),
            PDF,
            "the verified bytes are visible"
        );
        assert_eq!(
            other
                .verified_copies
                .load()
                .expect("loads")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![id.clone()]
        );
        assert_eq!(list(&other)[0].availability, AvailabilityTag::Local);
        assert!(
            fixture
                .publication
                .verified_copies
                .load()
                .expect("loads")
                .is_empty(),
            "the first device remembered nothing"
        );
    }

    /// The listing of `fixture`'s project through `choice` on its own device.
    fn listed(fixture: &Fixture, choice: &ProviderChoice) -> Vec<PublicationDto> {
        publications_for_with(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &mut || Ok(choice.clone()),
        )
        .expect("list")
    }

    /// HAP-001-R27 (issue #364): the journal's `published-local` was this
    /// device's observation when it was made. Once the device asset
    /// directory is moved away the bytes no longer verify at its own path,
    /// so the artifact is `unknown` (the provider has not confirmed it),
    /// and `remote-only` when the record is `synced`; it is `local` again
    /// when the bytes are back and verify by digest.
    #[test]
    fn a_moved_device_copy_is_not_local_until_it_verifies_again() {
        for (label, choice, away) in [
            (
                "relocated-pending",
                ProviderChoice::Local,
                AvailabilityTag::Unknown,
            ),
            ("relocated-synced", proton(), AvailabilityTag::RemoteOnly),
        ] {
            let fixture = Fixture::new(label);
            fixture.published_through(&choice);
            assert_eq!(
                listed(&fixture, &choice)[0].availability,
                AvailabilityTag::Local,
                "{label}: verified in place"
            );

            let root = fixture.device.path().join("asset-roots/main");
            let moved = fixture.device.path().join("asset-roots/moved-away");
            std::fs::rename(&root, &moved).expect("move the directory away");
            assert_eq!(
                listed(&fixture, &choice)[0].availability,
                away,
                "{label}: the bytes are not at the device asset path"
            );
            assert!(!root.exists(), "{label}: listing recreated the asset root");

            std::fs::rename(&moved, &root).expect("move the directory back");
            assert_eq!(
                listed(&fixture, &choice)[0].availability,
                AvailabilityTag::Local,
                "{label}: verified again at the device asset path"
            );
        }
    }

    /// A hasher that counts the streams it digests.
    struct Counting {
        inner: Sha2Hasher,
        streams: std::cell::Cell<usize>,
    }

    impl ContentHasher for Counting {
        fn sha256(&self, input: &[u8]) -> Sha256Digest {
            self.inner.sha256(input)
        }

        fn digest_reader(
            &self,
            reader: &mut dyn std::io::Read,
        ) -> std::io::Result<(Sha256Digest, u64)> {
            self.streams.set(self.streams.get() + 1);
            self.inner.digest_reader(reader)
        }
    }

    /// The verification is cached by the copy's identity (issue #364): an
    /// unchanged file is hashed once however often it is listed, and a
    /// changed modification time, a replaced file (new inode), or a copy
    /// that returns after it was gone is hashed again.
    #[test]
    fn a_device_copy_is_hashed_again_only_when_its_identity_changes() {
        let fixture = Fixture::new("copy-cache");
        let (_, id) = fixture.published_through(&ProviderChoice::Local);
        let record = JsonlCatalogStore::open(&fixture.workspace())
            .expect("catalog")
            .list()
            .expect("records")
            .remove(0);
        let copy = fixture.device.path().join("asset-roots/main").join(&id);
        let counting = Counting {
            inner: Sha2Hasher::new(),
            streams: std::cell::Cell::new(0),
        };
        let verified = || {
            device_copy_verified(
                &fixture.publication,
                &fixture.workspace(),
                &counting,
                &record,
                &mut { u64::MAX },
            )
        };

        assert!(verified());
        assert_eq!(counting.streams.get(), 1, "the first verification hashes");
        assert!(verified());
        assert!(verified());
        assert_eq!(counting.streams.get(), 1, "an unchanged copy is not hashed");

        std::fs::OpenOptions::new()
            .write(true)
            .open(&copy)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(3600))
            .expect("set mtime");
        assert!(verified());
        assert_eq!(counting.streams.get(), 2, "a new mtime is hashed again");
        assert!(verified());
        assert_eq!(counting.streams.get(), 2);

        let bytes = std::fs::read(&copy).expect("copy");
        std::fs::remove_file(&copy).expect("remove");
        assert!(!verified(), "a missing copy is not verified");
        assert_eq!(counting.streams.get(), 2, "nothing to hash");
        std::fs::write(&copy, bytes).expect("the copy returns");
        assert!(verified());
        assert_eq!(counting.streams.get(), 3, "a replaced file is hashed again");

        // The record's own asset root: verifying never creates it.
        let root = fixture.device.path().join("asset-roots/main");
        std::fs::remove_dir_all(&root).expect("the asset root goes");
        assert!(!verified(), "no asset root, no copy");
        assert!(!root.exists(), "verifying creates no directory");
    }

    /// A hasher whose next stream can be made to fail, as a briefly
    /// unreadable volume would.
    struct Flaky {
        inner: Sha2Hasher,
        fail_next: std::cell::Cell<bool>,
        streams: std::cell::Cell<usize>,
    }

    impl ContentHasher for Flaky {
        fn sha256(&self, input: &[u8]) -> Sha256Digest {
            self.inner.sha256(input)
        }

        fn digest_reader(
            &self,
            reader: &mut dyn std::io::Read,
        ) -> std::io::Result<(Sha256Digest, u64)> {
            self.streams.set(self.streams.get() + 1);
            if self.fail_next.replace(false) {
                return Err(std::io::Error::other("the volume went away"));
            }
            self.inner.digest_reader(reader)
        }
    }

    /// Only a completed digest is remembered: a read error while hashing an
    /// intact copy is "not verified for this listing", and the next listing
    /// reads the copy again instead of replaying a refutation. A real
    /// mismatch is still remembered.
    #[test]
    fn a_read_error_is_not_remembered_as_a_refuted_copy() {
        let fixture = Fixture::new("copy-flaky");
        let (_, id) = fixture.published_through(&ProviderChoice::Local);
        let record = JsonlCatalogStore::open(&fixture.workspace())
            .expect("catalog")
            .list()
            .expect("records")
            .remove(0);
        let hasher = Flaky {
            inner: Sha2Hasher::new(),
            fail_next: std::cell::Cell::new(true),
            streams: std::cell::Cell::new(0),
        };
        let verified = || {
            device_copy_verified(
                &fixture.publication,
                &fixture.workspace(),
                &hasher,
                &record,
                &mut { u64::MAX },
            )
        };
        assert!(!verified(), "the read failed");
        assert!(verified(), "the next listing reads the intact copy again");
        assert_eq!(hasher.streams.get(), 2);
        assert!(verified());
        assert_eq!(hasher.streams.get(), 2, "the verdict is remembered");

        let copy = fixture.device.path().join("asset-roots/main").join(&id);
        let mut other = std::fs::read(&copy).expect("copy");
        other[0] ^= 0xff;
        std::fs::write(&copy, other).expect("overwrite");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&copy)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(3600))
            .expect("set mtime");
        assert!(!verified(), "a mismatch");
        assert!(!verified());
        assert_eq!(hasher.streams.get(), 3, "a mismatch is remembered");
    }

    /// A copy larger than the synchronous budget is not hashed on the
    /// listing: it answers "not verified" at once and is verified in the
    /// background, and a later listing reads the cached verdict.
    #[test]
    fn a_copy_over_the_budget_is_verified_off_the_listing() {
        let fixture = Fixture::new("copy-background");
        fixture.published_through(&ProviderChoice::Local);
        let record = JsonlCatalogStore::open(&fixture.workspace())
            .expect("catalog")
            .list()
            .expect("records")
            .remove(0);
        let counting = Counting {
            inner: Sha2Hasher::new(),
            streams: std::cell::Cell::new(0),
        };
        let verified = |budget: u64| {
            device_copy_verified(
                &fixture.publication,
                &fixture.workspace(),
                &counting,
                &record,
                &mut { budget },
            )
        };

        assert!(!verified(0), "not verified yet");
        assert_eq!(counting.streams.get(), 0, "the listing did not hash");
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !verified(0) {
            assert!(
                std::time::Instant::now() < deadline,
                "the background verification finished"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(counting.streams.get(), 0, "the listing never hashed");
    }

    /// The synchronous budget belongs to the whole listing (issue #364):
    /// three observed copies against a budget that covers the first two
    /// hash those on the request path and defer the third; a second listing
    /// hashes nothing more, and the deferred copy is `local` once its
    /// background verification lands. Later listings get no synchronous
    /// budget, so only the worker can verify the third, however slow it is.
    #[test]
    fn the_listing_shares_one_budget_across_its_copies() {
        let fixture = Fixture::new("copy-budget");
        let mut third = PNG.to_vec();
        third.extend_from_slice(&[9, 9, 9, 9]);
        let forgotten = fixture.outbox_dir().join("run-old");
        std::fs::create_dir(&forgotten).expect("a subdirectory the table never remembered");
        std::fs::write(forgotten.join("other.png"), &third).expect("entry");
        let approvals = [
            fixture.approve("report.pdf", PDF).expect("approved"),
            fixture.approve("stray.png", PNG).expect("approved"),
            fixture
                .approve_unattributed("run-old/other.png", &hex(&third))
                .expect("approved"),
        ];
        for approval in approvals {
            fixture
                .publish_with(&ProviderChoice::Local, &approval.approval_id)
                .0
                .expect("published");
        }
        let counting = Counting {
            inner: Sha2Hasher::new(),
            streams: std::cell::Cell::new(0),
        };
        let list = |budget: u64| {
            publications_listing(
                &fixture.outbox,
                &fixture.workspace(),
                &fixture.publication,
                &mut || Ok(ProviderChoice::Local),
                &counting,
                budget,
            )
            .expect("list")
        };
        let locals = |listed: &[PublicationDto]| {
            listed
                .iter()
                .filter(|row| row.availability == AvailabilityTag::Local)
                .count()
        };

        let gate = fixture.publication.copy_verdicts.worker_gate();
        let held = gate.lock().expect("gate");
        let first = list((PDF.len() + PNG.len()) as u64);
        assert_eq!(
            counting.streams.get(),
            2,
            "two copies fit the budget, the third is deferred"
        );
        assert_eq!(locals(&first), 2);
        let second = list(0);
        assert_eq!(counting.streams.get(), 2, "the verdicts are cached");
        assert_eq!(locals(&second), 2);
        drop(held);

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while locals(&list(0)) < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the deferred copy was verified in the background"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(counting.streams.get(), 2, "the worker hashed the third");
    }

    /// A device with the bytes but no observation of them verified is not
    /// `local` whatever they hash to, so the listing does not read them.
    #[test]
    fn a_copy_without_an_observation_is_not_hashed() {
        let fixture = Fixture::new("copy-unobserved");
        let (_, id) = fixture.published_through(&proton());
        let second = TempDir::new("copy-unobserved-second");
        let other = PublicationState::under(second.path());
        std::fs::create_dir_all(second.path().join("asset-roots/main")).expect("root");
        std::fs::copy(
            fixture.device.path().join("asset-roots/main").join(&id),
            second.path().join("asset-roots/main").join(&id),
        )
        .expect("the bytes arrive without a hydrate");
        copy_dir(&fake_dir(fixture.device.path()), &fake_dir(second.path()));
        let listed =
            publications_for_with(&fixture.outbox, &fixture.workspace(), &other, &mut || {
                Ok(proton())
            })
            .expect("list");
        assert_eq!(listed[0].availability, AvailabilityTag::RemoteOnly);
        assert!(other.copy_verdicts.is_empty(), "nothing was hashed");
    }

    /// A removed copy and a copy whose bytes changed -- by a different
    /// length, or by the same length under a new modification time -- are
    /// not `local`, even after the unchanged copy was listed `local` (and
    /// its verdict cached).
    #[test]
    fn a_removed_or_changed_device_copy_is_not_local() {
        let fixture = Fixture::new("copy-changed");
        let (_, id) = fixture.published_through(&ProviderChoice::Local);
        let copy = fixture.device.path().join("asset-roots/main").join(&id);
        let original = std::fs::read(&copy).expect("copy");
        let availability = || listed(&fixture, &ProviderChoice::Local)[0].availability;
        assert_eq!(availability(), AvailabilityTag::Local);

        let later = SystemTime::now() + Duration::from_secs(3600);
        let touch = |at: SystemTime| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&copy)
                .expect("open")
                .set_modified(at)
                .expect("set mtime");
        };

        let mut same_length = original.clone();
        same_length[0] ^= 0xff;
        std::fs::write(&copy, &same_length).expect("overwrite");
        touch(later);
        assert_eq!(
            availability(),
            AvailabilityTag::Unknown,
            "same length, other bytes"
        );

        std::fs::write(&copy, b"truncated").expect("overwrite");
        assert_eq!(availability(), AvailabilityTag::Unknown, "other length");

        std::fs::write(&copy, &original).expect("restore");
        touch(later + Duration::from_secs(60));
        assert_eq!(availability(), AvailabilityTag::Local, "the original bytes");

        std::fs::remove_file(&copy).expect("remove");
        assert_eq!(availability(), AvailabilityTag::Unknown, "the copy is gone");
    }

    /// A hydrate is refused unless the record is synced, with no provider,
    /// a stale one, or an id that names nothing; nothing is written.
    #[test]
    fn a_hydrate_is_refused_unless_the_record_is_synced() {
        let fixture = Fixture::new("hydrate-refused");
        let (_, id) = fixture.published_through(&ProviderChoice::Local);
        let hydrate = |choice: &ProviderChoice, id: &str| {
            hydrate_publication(&fixture.workspace(), &fixture.publication, choice, id)
                .expect_err("refused")
                .code
        };
        assert_eq!(hydrate(&proton(), &id), ShellErrorCode::Refused);
        assert_eq!(
            hydrate(&ProviderChoice::Local, &id),
            ShellErrorCode::ProviderNotConfigured
        );
        assert_eq!(
            hydrate(&ProviderChoice::Stale, &id),
            ShellErrorCode::ProviderApprovalStale
        );
        assert_eq!(hydrate(&proton(), "xyz"), ShellErrorCode::InvalidRequest);
        assert_eq!(
            hydrate(&proton(), &"cd".repeat(32)),
            ShellErrorCode::InvalidRequest
        );
        assert!(
            fixture
                .publication
                .verified_copies
                .load()
                .expect("loads")
                .is_empty()
        );
        assert!(!fake_dir(fixture.device.path()).exists(), "no CLI call");
    }

    /// Each way a hydrate can fail has its own code, and none of them makes
    /// anything visible or remembers a copy: signed out, the provider
    /// failing, the object gone, and bytes that do not match the digest.
    #[test]
    fn each_hydrate_failure_has_its_own_code_and_keeps_nothing() {
        let fixture = Fixture::new("hydrate-failures");
        let (_, id) = fixture.published_through(&proton());
        let second = TempDir::new("hydrate-failures-second");
        let other = PublicationState::under(second.path());
        let remote = |root: &Path| fake_dir(root).join("remote/Omnifrons/main").join(&id);
        copy_dir(&fake_dir(fixture.device.path()), &fake_dir(second.path()));
        let hydrate = || hydrate_publication(&fixture.workspace(), &other, &proton(), &id);
        let visible = || second.path().join("asset-roots/main").join(&id).exists();

        set_fake_mode(second.path(), &["logged-out"]);
        let error = hydrate().expect_err("signed out");
        assert_eq!(error.code, ShellErrorCode::ProviderUnprovisioned);
        assert!(error.message.contains("proton-drive auth login"));
        assert!(!error.message.contains('/'));

        set_fake_mode(second.path(), &["network-error"]);
        assert_eq!(
            hydrate().expect_err("network").code,
            ShellErrorCode::ProviderUnavailable
        );

        set_fake_mode(second.path(), &[]);
        let object = std::fs::read(remote(second.path())).expect("remote object");
        let mut tampered = object.clone();
        tampered[0] ^= 0xff;
        std::fs::write(remote(second.path()), &tampered).expect("tampered");
        assert_eq!(
            hydrate().expect_err("mismatch").code,
            ShellErrorCode::IntegrityMismatch
        );

        std::fs::remove_file(remote(second.path())).expect("object gone");
        assert_eq!(
            hydrate().expect_err("missing").code,
            ShellErrorCode::ProviderObjectMissing
        );

        assert!(!visible(), "nothing became visible");
        assert!(other.verified_copies.load().expect("loads").is_empty());
        let hex_parts: Vec<_> = std::fs::read_dir(second.path().join("asset-roots/main"))
            .expect("asset root")
            .flatten()
            .collect();
        assert!(hex_parts.is_empty(), "no staged leftovers: {hex_parts:?}");
    }

    /// With no provider configured the local-directory publish is what it
    /// was: registered, `pending` for `no remote`, availability `local`,
    /// and no CLI is ever called.
    #[test]
    fn the_local_directory_publish_is_unchanged_with_no_provider() {
        let fixture = Fixture::new("local-unchanged");
        let (dto, id) = fixture.published_through(&ProviderChoice::Local);
        assert_eq!(dto.state, ArtifactStateTag::Registered);
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Pending));
        assert_eq!(dto.provider_reason, Some(ProviderReasonTag::NoRemote));
        assert_eq!(dto.availability, AvailabilityTag::Local);
        assert_eq!(fixture.copies(), 1);
        assert!(!fake_dir(fixture.device.path()).exists());
        let listed = fixture.list_with(&ProviderChoice::Local);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].publication_id, id);
        assert_eq!(listed[0].provider_reason, Some(ProviderReasonTag::NoRemote));
        assert_eq!(listed[0].availability, AvailabilityTag::Local);
    }

    /// The list asks for the provider only when a registration is waiting
    /// (resolving it re-hashes the approved binary), and a stale approval
    /// skips the replay without failing the list.
    #[test]
    fn the_list_resolves_the_provider_only_for_a_waiting_registration() {
        let fixture = Fixture::new("list-lazy");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        fixture
            .publish(&approval.approval_id)
            .0
            .expect("registered");
        let mut asked = 0;
        let listed = publications_for_with(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &mut || {
                asked += 1;
                Ok(ProviderChoice::Stale)
            },
        )
        .expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(asked, 0, "nothing was waiting");

        // The crash between publish and register: a waiting registration.
        let journal_path = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");
        let journal = std::fs::read_to_string(&journal_path).expect("journal");
        let kept: Vec<&str> = journal
            .lines()
            .filter(|line| {
                !line.contains("\"step\":\"registered\"") && !line.contains("\"step\":\"cleanup\"")
            })
            .collect();
        std::fs::write(&journal_path, format!("{}\n", kept.join("\n"))).expect("truncate");
        std::fs::remove_file(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("erase the record");
        let listed = publications_for_with(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &mut || {
                asked += 1;
                Ok(ProviderChoice::Stale)
            },
        )
        .expect("a stale provider does not fail the list");
        assert_eq!(asked, 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state, ArtifactStateTag::RegistrationPending);
        assert_eq!(listed[0].availability, AvailabilityTag::Local);
        assert!(fixture.catalog_text().is_empty(), "nothing was registered");
    }

    // -- transfers outside the surface lock (issue #269, review s4a R4-002) --

    /// A `proton-drive` stand-in that holds every call until released and
    /// then runs the real fake, so a transfer can be kept in flight while
    /// the test drives the other commands. It lives beside the device's
    /// work area; the marker files are in the CLI's cache directory.
    #[cfg(unix)]
    struct HeldCli {
        binary: PathBuf,
        started: PathBuf,
        release: PathBuf,
    }

    #[cfg(unix)]
    impl HeldCli {
        fn install(device: &Path) -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let cache = device.join("work-area/proton-drive-cache");
            std::fs::create_dir_all(&cache).expect("cache dir");
            let binary = device.join("held-proton-drive");
            let script = format!(
                "#!/bin/sh\n: > \"$PROTON_DRIVE_CACHE_DIR/started\"\n\
                 while [ ! -e \"$PROTON_DRIVE_CACHE_DIR/release\" ]; do /bin/sleep 0.01; done\n\
                 exec '{}' \"$@\"\n",
                fake_proton_drive().display()
            );
            std::fs::write(&binary, script).expect("script");
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
                .expect("mode");
            Self {
                binary,
                started: cache.join("started"),
                release: cache.join("release"),
            }
        }

        fn choice(&self) -> ProviderChoice {
            proton_at(self.binary.clone())
        }

        /// Wait until a held call is running (bounded).
        fn wait_until_held(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while !self.started.exists() {
                assert!(std::time::Instant::now() < deadline, "no call was held");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Releases the held calls when dropped, so a failing assertion
        /// never leaves a transfer thread waiting.
        fn release_on_drop(&self) -> ReleaseGuard {
            ReleaseGuard(self.release.clone())
        }
    }

    #[cfg(unix)]
    struct ReleaseGuard(PathBuf);

    #[cfg(unix)]
    impl Drop for ReleaseGuard {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, b"");
        }
    }

    /// How many provider-state lines the Catalog holds.
    #[cfg(unix)]
    fn provider_state_lines(fixture: &Fixture) -> usize {
        fixture
            .catalog_text()
            .matches("\"event\":\"provider-state\"")
            .count()
    }

    /// A provider over the device's local copies whose bounded read or
    /// upload answers a scripted error, so the publish path's mapping of
    /// each refusal can be driven.
    struct Scripted<'a> {
        inner: &'a dyn omnifrons_app::blob_store::BlobStorePort,
        open_error: Option<omnifrons_app::blob_store::BlobStoreError>,
        upload_error: Option<omnifrons_app::blob_store::BlobStoreError>,
    }

    impl omnifrons_app::blob_store::BlobStorePort for Scripted<'_> {
        fn capabilities(&self) -> omnifrons_app::blob_store::ProviderCapabilities {
            self.inner.capabilities()
        }

        fn stage(
            &self,
            identity: &PublicationIdentity,
        ) -> Result<
            Box<dyn omnifrons_app::blob_store::StagedObject + '_>,
            omnifrons_app::blob_store::BlobStoreError,
        > {
            self.inner.stage(identity)
        }

        fn open_published(
            &self,
            locator: &omnifrons_domain::publication::ProviderLocator,
        ) -> Result<Box<dyn std::io::Read + '_>, omnifrons_app::blob_store::BlobStoreError>
        {
            self.inner.open_published(locator)
        }

        fn open_published_within(
            &self,
            locator: &omnifrons_domain::publication::ProviderLocator,
            max_size: u64,
        ) -> Result<Box<dyn std::io::Read + '_>, omnifrons_app::blob_store::BlobStoreError>
        {
            match self.open_error {
                Some(error) => Err(error),
                None => self.inner.open_published_within(locator, max_size),
            }
        }

        fn discard(
            &self,
            locator: &omnifrons_domain::publication::ProviderLocator,
        ) -> Result<(), omnifrons_app::blob_store::BlobStoreError> {
            self.inner.discard(locator)
        }

        fn upload(
            &self,
            locator: &omnifrons_domain::publication::ProviderLocator,
        ) -> Result<(), omnifrons_app::blob_store::BlobStoreError> {
            match self.upload_error {
                Some(error) => Err(error),
                None => self.inner.upload(locator),
            }
        }

        fn confirm(
            &self,
            locator: &omnifrons_domain::publication::ProviderLocator,
        ) -> Result<
            Option<omnifrons_app::blob_store::ProviderConfirmation>,
            omnifrons_app::blob_store::BlobStoreError,
        > {
            self.inner.confirm(locator)
        }
    }

    /// The publish path's step 9 maps a copy that vanished after the
    /// registration (no device copy to read, or none to upload) to
    /// `provider-unavailable`: never failed here, the explicit retry decides (#279). A copy that
    /// no longer verifies, or an object larger than the record, is
    /// `provider-failed`.
    #[test]
    fn a_vanished_copy_ends_the_publish_unavailable_and_a_bad_one_failed() {
        use omnifrons_app::blob_store::BlobStoreError;
        use omnifrons_app::catalog_store::CatalogStore as _;

        let fixture = Fixture::new("publish-vanished");
        fixture.published_through(&ProviderChoice::Local);
        let record = omnifrons_adapters::JsonlCatalogStore::open(&fixture.workspace())
            .expect("catalog")
            .list()
            .expect("list")
            .remove(0);
        let device_path = omnifrons_app::blob_store::DeviceAssetPath::open(
            &fixture.device.path().join("asset-roots/main"),
            &[&fixture.workspace()],
        )
        .expect("device path");
        let local = omnifrons_adapters::LocalDirBlobStore::open(
            &device_path,
            record.asset_root_id().clone(),
        );
        let hasher = Sha2Hasher::new();
        let outcome = |open_error, upload_error| {
            super::initial_transfer_outcome(
                &Scripted {
                    inner: &local,
                    open_error,
                    upload_error,
                },
                &hasher,
                &record,
            )
        };

        assert_eq!(
            outcome(Some(BlobStoreError::NotFound), None),
            super::ProviderOutcome::Unavailable,
            "no copy anywhere"
        );
        assert_eq!(
            outcome(None, Some(BlobStoreError::NotFound)),
            super::ProviderOutcome::Unavailable,
            "no copy to upload"
        );
        assert_eq!(
            outcome(Some(BlobStoreError::Refused), None),
            super::ProviderOutcome::Failed,
            "an object larger than the record"
        );
    }

    /// An absent provider session ends step 9 as `pending` with its reason,
    /// and the emitted state events carry that reason: a consumer tells
    /// "sign in" from an ordinary pending upload without re-reading the
    /// Catalog (#275).
    #[test]
    fn the_unprovisioned_state_event_carries_the_provider_reason() {
        let fixture = Fixture::new("event-unprovisioned");
        set_fake_mode(fixture.device.path(), &["logged-out"]);
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let (result, frames) = fixture.publish_with(&proton(), &approval.approval_id);
        result.expect("published");

        let reasons: Vec<Option<ProviderReasonTag>> = frames
            .iter()
            .map(|frame| match frame {
                ArtifactStateFrame::ArtifactState {
                    provider_reason, ..
                } => *provider_reason,
            })
            .collect();
        assert_eq!(
            reasons.last(),
            Some(&Some(ProviderReasonTag::UnprovisionedSecret)),
            "{frames:?}"
        );
    }

    /// A publication left awaiting registration is registered by the
    /// restart replay under the lock, and its upload runs off it (#278):
    /// while the recovered upload is held the list answers, a retry of the
    /// same publication is refused with `transfer-in-flight`, and when the
    /// upload ends the outcome is recorded once.
    #[cfg(unix)]
    #[test]
    fn a_recovered_upload_in_flight_does_not_block_the_list() {
        let fixture = Fixture::new("recover-in-flight");
        let (_, id) = fixture.published_through(&proton());
        // The crash between publish and register: the registration, its
        // cleanup and the upload outcome are gone from journal and Catalog.
        let journal_path = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");
        let journal = std::fs::read_to_string(&journal_path).expect("journal");
        let kept: Vec<&str> = journal
            .lines()
            .filter(|line| {
                !line.contains("\"step\":\"registered\"")
                    && !line.contains("\"step\":\"cleanup\"")
                    && !line.contains("\"step\":\"provider-upload\"")
            })
            .collect();
        std::fs::write(&journal_path, format!("{}\n", kept.join("\n"))).expect("truncate");
        std::fs::remove_file(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("erase the record");
        let held = HeldCli::install(fixture.device.path());
        let choice = held.choice();

        let first = std::thread::scope(|scope| {
            let release = held.release_on_drop();
            let first = scope.spawn(|| fixture.list_with(&choice));
            held.wait_until_held();

            let listed = fixture.list_with(&choice);
            assert_eq!(listed.len(), 1, "the list answered mid-recovery");
            assert_eq!(listed[0].publication_id, id);
            assert_eq!(listed[0].state, ArtifactStateTag::Registered);
            assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Pending));
            assert_eq!(provider_state_lines(&fixture), 0, "nothing recorded yet");

            let retry = fixture.retry(&choice, &id).expect_err("retry mid-upload");
            assert_eq!(retry.code, ShellErrorCode::TransferInFlight);

            drop(release);
            first.join().expect("joined")
        });

        assert_eq!(first.len(), 1);
        assert_eq!(first[0].provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(provider_state_lines(&fixture), 1, "recorded once");
        let again = fixture.list_with(&proton());
        assert_eq!(again[0].provider_state, Some(ProviderStateTag::Synced));
    }

    /// The crash between publish and register, for every publication of the
    /// fixture: each one's registration, cleanup and upload outcome are gone
    /// from the journal and the Catalog.
    fn forget_registrations(fixture: &Fixture) {
        let journal_path = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");
        let journal = std::fs::read_to_string(&journal_path).expect("journal");
        let kept: Vec<&str> = journal
            .lines()
            .filter(|line| {
                !line.contains("\"step\":\"registered\"")
                    && !line.contains("\"step\":\"cleanup\"")
                    && !line.contains("\"step\":\"provider-upload\"")
            })
            .collect();
        std::fs::write(&journal_path, format!("{}\n", kept.join("\n"))).expect("truncate");
        std::fs::remove_file(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("erase the records");
    }

    /// How many provider-state lines the Catalog holds.
    fn catalog_provider_states(fixture: &Fixture) -> usize {
        fixture
            .catalog_text()
            .matches("\"event\":\"provider-state\"")
            .count()
    }

    /// Publish `report.pdf` and `stray.png` through `choice`, then forget
    /// both registrations, as a crash before the register would.
    fn two_publications_awaiting_registration(
        fixture: &Fixture,
        choice: &ProviderChoice,
    ) -> (String, String) {
        let report = fixture.approve("report.pdf", PDF).expect("approved");
        fixture
            .publish_with(choice, &report.approval_id)
            .0
            .expect("published");
        let stray = fixture.approve("stray.png", PNG).expect("approved");
        fixture
            .publish_with(choice, &stray.approval_id)
            .0
            .expect("published");
        forget_registrations(fixture);
        (report.publication_id, stray.publication_id)
    }

    /// Phase 1 of the restart replay through `choice`, run the way the list
    /// runs it.
    fn register_waiting_through<'a>(
        fixture: &'a Fixture,
        choice: &ProviderChoice,
    ) -> super::WaitingTransfers<'a> {
        let workspace = fixture.workspace();
        let project = super::derive_project_identity(&Sha2Hasher::new(), &workspace);
        let _surface = fixture.publication.lock_surface();
        super::register_waiting(
            &fixture.outbox,
            &workspace,
            &fixture.publication,
            &project,
            &mut || Ok(choice.clone()),
        )
        .expect("the replay registers")
        .expect("something is waiting")
    }

    /// Each recovered publication's outcome is recorded as soon as its own
    /// transfer ends, before the next transfer starts (#280): a crash
    /// mid-batch leaves the finished uploads recorded.
    #[test]
    fn each_recovered_outcome_is_recorded_before_the_next_transfer_starts() {
        let fixture = Fixture::new("recover-incremental");
        two_publications_awaiting_registration(&fixture, &ProviderChoice::Local);
        let mut waiting = register_waiting_through(&fixture, &ProviderChoice::Local);
        assert_eq!(waiting.items.len(), 2);
        assert_eq!(catalog_provider_states(&fixture), 0, "nothing recorded yet");
        let hasher = Sha2Hasher::new();
        let mut recorded_when_a_transfer_starts = Vec::new();

        super::settle_waiting_transfers(
            &mut waiting,
            &fixture.workspace(),
            &fixture.publication,
            &hasher,
            &mut |provider, record| {
                recorded_when_a_transfer_starts.push(catalog_provider_states(&fixture));
                // The local provider's own outcome equals the registered
                // state and records nothing; a differing outcome does.
                let real = super::initial_transfer_outcome(provider, &hasher, record);
                assert!(matches!(real, super::ProviderOutcome::Pending { .. }));
                super::ProviderOutcome::Unavailable
            },
        )
        .expect("the outcomes are settled");

        assert_eq!(
            recorded_when_a_transfer_starts,
            vec![0, 1],
            "the second transfer starts with the first outcome already recorded"
        );
        assert_eq!(catalog_provider_states(&fixture), 2);
    }

    /// No transfer of the restart replay runs under the publication surface
    /// lock (#280): the lock is free while each recovered upload runs, and
    /// is taken only to record its outcome.
    #[test]
    fn the_surface_lock_is_free_while_a_recovered_transfer_runs() {
        let fixture = Fixture::new("recover-lock-free");
        two_publications_awaiting_registration(&fixture, &ProviderChoice::Local);
        let mut waiting = register_waiting_through(&fixture, &ProviderChoice::Local);
        let hasher = Sha2Hasher::new();
        let mut free_during_transfer = Vec::new();

        super::settle_waiting_transfers(
            &mut waiting,
            &fixture.workspace(),
            &fixture.publication,
            &hasher,
            &mut |provider, record| {
                free_during_transfer.push(fixture.publication.surface_is_free());
                super::initial_transfer_outcome(provider, &hasher, record)
            },
        )
        .expect("the outcomes are settled");

        assert_eq!(
            free_during_transfer,
            vec![true, true],
            "neither transfer ran under the surface lock"
        );
        assert!(
            fixture.publication.surface_is_free(),
            "and none is left held"
        );
    }

    /// A replay that ended early is surfaced only after the registrations
    /// made before it are settled, and is never dropped; a failure to
    /// settle is what the caller sees instead (#280).
    #[test]
    fn a_replay_error_is_surfaced_after_the_earlier_outcomes_are_settled() {
        let mut settled = false;
        let surfaced = super::settle_then_surface(
            || {
                settled = true;
                Ok(())
            },
            Some(super::invalid("the replay ended early")),
        );
        assert!(settled, "the earlier registrations are settled first");
        assert_eq!(
            surfaced.expect_err("the replay error is surfaced").message,
            "the replay ended early"
        );

        let surfaced = super::settle_then_surface(
            || Err(super::refused("an outcome could not be recorded")),
            Some(super::invalid("the replay ended early")),
        );
        assert_eq!(
            surfaced.expect_err("the settlement failure").code,
            ShellErrorCode::Refused
        );

        assert_eq!(super::settle_then_surface(|| Ok(()), None), Ok(()));
    }

    /// Recovery no longer yields to a hydrate (#280): a hydrate holds the
    /// download slot, and the restart replay still claims the upload slot
    /// and runs step 9.
    #[cfg(unix)]
    #[test]
    fn recovery_proceeds_while_a_hydrate_holds_the_download_slot() {
        use crate::publication_state::TransferKind;

        let fixture = Fixture::new("recover-over-hydrate");
        let (report, _) = two_publications_awaiting_registration(&fixture, &proton());
        let identity = PublicationIdentity(
            omnifrons_domain::executable::Sha256Digest::from_hex(&report).expect("a hex id"),
        );
        let _hydrate = fixture
            .publication
            .begin_transfer(&identity, TransferKind::Download)
            .expect("the hydrate claims its slot");

        let listed = fixture.list_with(&proton());

        assert_eq!(listed.len(), 2);
        assert!(
            listed
                .iter()
                .all(|dto| dto.provider_state == Some(ProviderStateTag::Synced)),
            "step 9 ran for both: {listed:?}"
        );
        assert_eq!(catalog_provider_states(&fixture), 2);
    }

    /// An upload in flight for a publication still makes the recovery leave
    /// it alone: that transfer runs step 9 and records the outcome.
    #[cfg(unix)]
    #[test]
    fn recovery_skips_a_publication_whose_upload_slot_is_held() {
        use crate::publication_state::TransferKind;

        let fixture = Fixture::new("recover-over-upload");
        let (report, _) = two_publications_awaiting_registration(&fixture, &proton());
        let identity = PublicationIdentity(
            omnifrons_domain::executable::Sha256Digest::from_hex(&report).expect("a hex id"),
        );
        let upload = fixture
            .publication
            .begin_transfer(&identity, TransferKind::Upload)
            .expect("the upload claims its slot");

        let waiting = register_waiting_through(&fixture, &proton());
        let claimed: Vec<_> = waiting
            .items
            .iter()
            .map(|(recovered, _)| recovered.published.record.publication_id)
            .collect();

        assert_eq!(claimed.len(), 1, "only the free publication is claimed");
        assert_ne!(claimed[0], identity);
        drop(waiting);
        drop(upload);
    }

    /// While a retry's upload is running, the surface answers: the list
    /// reads the record as it stands, a second retry of the same
    /// publication is refused with `transfer-in-flight` before it touches
    /// the provider, and when the transfer ends it is recorded once and the
    /// slot is free again.
    #[cfg(unix)]
    #[test]
    fn a_retry_in_flight_does_not_block_the_list_and_refuses_a_second_retry() {
        let fixture = Fixture::new("retry-in-flight");
        set_fake_mode(fixture.device.path(), &["logged-out"]);
        let (_, id) = fixture.published_through(&proton());
        set_fake_mode(fixture.device.path(), &[]);
        let held = HeldCli::install(fixture.device.path());
        let choice = held.choice();
        let lines_before = provider_state_lines(&fixture);

        let first = std::thread::scope(|scope| {
            let release = held.release_on_drop();
            let first = scope.spawn(|| fixture.retry(&choice, &id));
            held.wait_until_held();

            let listed = fixture.list_with(&choice);
            assert_eq!(listed.len(), 1, "the list answered mid-transfer");
            assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Pending));

            let second = fixture.retry(&choice, &id).expect_err("second retry");
            assert_eq!(second.code, ShellErrorCode::TransferInFlight);
            assert!(!second.message.contains('/'));

            drop(release);
            first.join().expect("joined")
        });

        let synced = first.expect("the first retry completed");
        assert_eq!(synced.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(
            provider_state_lines(&fixture),
            lines_before + 1,
            "the retry recorded `synced` exactly once"
        );
        let again = fixture.retry(&proton(), &id).expect_err("synced");
        assert_eq!(again.code, ShellErrorCode::Refused, "the slot is free");
    }

    /// While the initial upload runs, the surface answers (review of #273):
    /// the registration is already listed, a retry of the same publication
    /// is refused with `transfer-in-flight`, and when the transfer ends the
    /// outcome is recorded once, emitted, and the publish answers with the
    /// state the list then reports.
    #[cfg(unix)]
    #[test]
    fn an_initial_upload_in_flight_does_not_block_the_surface() {
        let fixture = Fixture::new("publish-in-flight");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        let held = HeldCli::install(fixture.device.path());
        let choice = held.choice();
        let id = approval.publication_id.clone();

        let (result, frames) = std::thread::scope(|scope| {
            let release = held.release_on_drop();
            let first = scope.spawn(|| fixture.publish_with(&choice, &approval.approval_id));
            held.wait_until_held();

            let listed = fixture.list_with(&choice);
            assert_eq!(listed.len(), 1, "the list answered mid-transfer");
            assert_eq!(listed[0].publication_id, id);
            assert_eq!(listed[0].state, ArtifactStateTag::Registered);
            assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Pending));
            assert_eq!(provider_state_lines(&fixture), 0, "nothing recorded yet");

            let retry = fixture.retry(&choice, &id).expect_err("retry mid-upload");
            assert_eq!(retry.code, ShellErrorCode::TransferInFlight);

            drop(release);
            first.join().expect("joined")
        });

        let dto = result.expect("the publish completed");
        assert_eq!(dto.state, ArtifactStateTag::ProviderSynced);
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(
            states(&frames),
            vec![
                ArtifactStateTag::PublishedLocal,
                ArtifactStateTag::Registered,
                ArtifactStateTag::ProviderSynced
            ]
        );
        assert_eq!(provider_state_lines(&fixture), 1, "recorded exactly once");
        assert_eq!(
            std::fs::read(fixture.remote_copy(&id)).expect("remote copy"),
            PDF
        );
        let listed = fixture.list_with(&choice);
        assert_eq!(listed[0], dto, "publish and list report the same state");
        let again = fixture.retry(&choice, &id).expect_err("synced");
        assert_eq!(again.code, ShellErrorCode::Refused, "the slot is free");
    }

    /// A retained copy that changed after registration is refused by the
    /// retry with `integrity-mismatch`: nothing is uploaded, nothing is
    /// recorded, and the record keeps its state.
    #[test]
    fn a_retry_refuses_a_tampered_retained_copy() {
        let fixture = Fixture::new("retry-tampered");
        set_fake_mode(fixture.device.path(), &["logged-out"]);
        let (dto, id) = fixture.published_through(&proton());
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Pending));
        set_fake_mode(fixture.device.path(), &[]);
        let copy = fixture.device.path().join("asset-roots/main").join(&id);
        let mut bytes = std::fs::read(&copy).expect("retained copy");
        bytes[0] ^= 0xff;
        std::fs::write(&copy, &bytes).expect("tampered");
        let lines = fixture.catalog_text().lines().count();

        let error = fixture
            .retry(&proton(), &id)
            .expect_err("a tampered copy is refused");

        assert_eq!(error.code, ShellErrorCode::IntegrityMismatch);
        assert!(!error.message.contains('/'));
        assert!(
            !fixture.remote_copy(&id).exists(),
            "nothing reached the remote"
        );
        assert_eq!(fixture.catalog_text().lines().count(), lines, "no append");
        let listed = fixture.list_with(&proton());
        assert_eq!(listed[0].provider_state, Some(ProviderStateTag::Pending));
        // Put the bytes back: the same retry now syncs.
        bytes[0] ^= 0xff;
        std::fs::write(&copy, &bytes).expect("restored");
        let synced = fixture.retry(&proton(), &id).expect("verified retry");
        assert_eq!(synced.provider_state, Some(ProviderStateTag::Synced));
    }

    /// The same for a hydrate: the list answers mid-download, a second
    /// hydrate of the same publication is refused, and the verified copy
    /// is remembered once when the download ends.
    #[cfg(unix)]
    #[test]
    fn a_hydrate_in_flight_does_not_block_the_list_and_refuses_a_second_hydrate() {
        let fixture = Fixture::new("hydrate-in-flight");
        let (_, id) = fixture.published_through(&proton());
        let second = TempDir::new("hydrate-in-flight-second");
        let other = PublicationState::under(second.path());
        copy_dir(&fake_dir(fixture.device.path()), &fake_dir(second.path()));
        let held = HeldCli::install(second.path());
        let choice = held.choice();

        let first = std::thread::scope(|scope| {
            let release = held.release_on_drop();
            let first =
                scope.spawn(|| hydrate_publication(&fixture.workspace(), &other, &choice, &id));
            held.wait_until_held();

            let listed =
                publications_for_with(&fixture.outbox, &fixture.workspace(), &other, &mut || {
                    Ok(choice.clone())
                })
                .expect("the list answered mid-download");
            assert_eq!(listed[0].availability, AvailabilityTag::RemoteOnly);

            let again = hydrate_publication(&fixture.workspace(), &other, &choice, &id)
                .expect_err("second hydrate");
            assert_eq!(again.code, ShellErrorCode::TransferInFlight);

            drop(release);
            first.join().expect("joined")
        });

        assert_eq!(
            first.expect("the first hydrate completed").availability,
            AvailabilityTag::Local
        );
        assert_eq!(
            other
                .verified_copies
                .load()
                .expect("loads")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![id.clone()],
            "remembered once"
        );
        assert_eq!(
            hydrate_publication(&fixture.workspace(), &other, &proton(), &id)
                .expect("the slot is free; a repeat verifies again")
                .availability,
            AvailabilityTag::Local
        );
    }

    /// Settling a retry tolerates a record that moved while the transfer
    /// ran: an open record takes the change once, a record that already
    /// says it is not appended to again, and a concluded record is never
    /// overwritten by the older answer.
    #[test]
    fn settling_a_retry_tolerates_a_record_that_changed_meanwhile() {
        use omnifrons_adapters::JsonlCatalogStore;
        use omnifrons_app::catalog_store::CatalogStore as _;
        use omnifrons_domain::publication::ProviderStateChange;

        let fixture = Fixture::new("settle");
        let (_, id_hex) = fixture.published_through(&ProviderChoice::Local);
        let id = PublicationIdentity::from_hex(&id_hex).expect("id");
        let catalog = JsonlCatalogStore::open(&fixture.workspace()).expect("catalog");
        let lines = || {
            fixture
                .catalog_text()
                .matches("\"event\":\"provider-state\"")
                .count()
        };
        let synced = || ProviderStateChange {
            state: ProviderState::Synced,
            reason: None,
            confirmation_kind: Some("listed-size".to_string()),
            at: SystemTime::UNIX_EPOCH,
        };

        // No change to apply: nothing is written, the record is returned.
        let before = crate::ipc::provider::settle_retry(&catalog, &id, None).expect("settled");
        assert_eq!(before.provider.state, ProviderState::Pending);
        assert_eq!(lines(), 0);

        // An open record that already says what the change says is not
        // appended to; one that differs takes the change once, and a second
        // settle of the same change finds it already said.
        let says_so = ProviderStateChange {
            state: ProviderState::Pending,
            reason: before.provider.reason.clone(),
            confirmation_kind: None,
            at: SystemTime::UNIX_EPOCH,
        };
        crate::ipc::provider::settle_retry(&catalog, &id, Some(says_so)).expect("settled");
        assert_eq!(
            lines(),
            0,
            "a change the record already says writes nothing"
        );
        let unavailable = || ProviderStateChange {
            state: ProviderState::Unavailable,
            reason: Some("provider-unavailable".to_string()),
            confirmation_kind: None,
            at: SystemTime::UNIX_EPOCH,
        };
        crate::ipc::provider::settle_retry(&catalog, &id, Some(unavailable())).expect("settled");
        assert_eq!(lines(), 1);
        crate::ipc::provider::settle_retry(&catalog, &id, Some(unavailable())).expect("settled");
        assert_eq!(lines(), 1, "not recorded twice");
        crate::ipc::provider::settle_retry(&catalog, &id, Some(synced())).expect("settled");
        assert_eq!(
            lines(),
            2,
            "an unavailable record is still open to the answer"
        );

        // A record concluded as failed meanwhile is not overwritten by an
        // older answer.
        let failed_fixture = Fixture::new("settle-failed");
        let (_, id_hex) = failed_fixture.published_through(&ProviderChoice::Local);
        let id = PublicationIdentity::from_hex(&id_hex).expect("id");
        let catalog = JsonlCatalogStore::open(&failed_fixture.workspace()).expect("catalog");
        catalog
            .record_provider_state(
                &id,
                ProviderStateChange {
                    state: ProviderState::Failed,
                    reason: Some("provider-failed".to_string()),
                    confirmation_kind: None,
                    at: SystemTime::UNIX_EPOCH,
                },
            )
            .expect("failed meanwhile");
        let seen =
            crate::ipc::provider::settle_retry(&catalog, &id, Some(synced())).expect("settled");
        assert_eq!(seen.provider.state, ProviderState::Failed);
        assert_eq!(
            catalog
                .find(&id)
                .expect("find")
                .expect("record")
                .provider
                .state,
            ProviderState::Failed,
            "the older answer did not overwrite the conclusion"
        );
    }

    /// A failure after the outcome was recorded does not turn a completed
    /// upload into an error: with the journal unreadable, the answer is
    /// the recorded outcome and the availability is `unknown`.
    #[cfg(unix)]
    #[test]
    fn a_follow_up_failure_after_a_recorded_upload_keeps_the_success() {
        let fixture = Fixture::new("retry-follow-up");
        set_fake_mode(fixture.device.path(), &["logged-out"]);
        let (_, id) = fixture.published_through(&proton());
        set_fake_mode(fixture.device.path(), &[]);
        let held = HeldCli::install(fixture.device.path());
        let choice = held.choice();
        let lines_before = provider_state_lines(&fixture);
        let journal = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");

        let answer = std::thread::scope(|scope| {
            let release = held.release_on_drop();
            let retry = scope.spawn(|| fixture.retry(&choice, &id));
            held.wait_until_held();
            // The journal the availability reads goes bad while the upload
            // runs; the retry's own steps never read it.
            std::fs::write(&journal, "not a journal line\n").expect("journal spoiled");
            drop(release);
            retry.join().expect("joined")
        });

        let dto = answer.expect("the recorded outcome is the answer");
        assert_eq!(dto.provider_state, Some(ProviderStateTag::Synced));
        assert_eq!(dto.state, ArtifactStateTag::ProviderSynced);
        assert_eq!(dto.availability, AvailabilityTag::Unknown);
        assert_eq!(
            provider_state_lines(&fixture),
            lines_before + 1,
            "the outcome was recorded"
        );
    }

    /// An unreadable provider configuration skips the restart replay like
    /// a stale approval: the list still answers, with the waiting
    /// registration listed as pending.
    #[test]
    fn a_provider_configuration_fault_does_not_fail_the_list() {
        let fixture = Fixture::new("list-config-fault");
        let approval = fixture.approve("report.pdf", PDF).expect("approved");
        fixture
            .publish(&approval.approval_id)
            .0
            .expect("registered");
        let journal_path = fixture
            .publication
            .work_area
            .join("journal/publications.jsonl");
        let journal = std::fs::read_to_string(&journal_path).expect("journal");
        let kept: Vec<&str> = journal
            .lines()
            .filter(|line| {
                !line.contains("\"step\":\"registered\"") && !line.contains("\"step\":\"cleanup\"")
            })
            .collect();
        std::fs::write(&journal_path, format!("{}\n", kept.join("\n"))).expect("truncate");
        std::fs::remove_file(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("erase the record");

        let listed = publications_for_with(
            &fixture.outbox,
            &fixture.workspace(),
            &fixture.publication,
            &mut || {
                Err(ShellError::new(
                    ShellErrorCode::ProviderConfigUnavailable,
                    "the provider configuration could not be read or written",
                ))
            },
        )
        .expect("a configuration fault does not fail the list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state, ArtifactStateTag::RegistrationPending);
        assert!(fixture.catalog_text().is_empty(), "the replay was skipped");
    }

    /// A hydrate checks that the observation can be remembered before it
    /// moves a byte: a corrupt verified-copies file and a full one each
    /// refuse with `observation-unavailable`, and the CLI is never called.
    #[test]
    fn a_hydrate_refuses_before_any_download_when_the_observation_cannot_be_recorded() {
        let fixture = Fixture::new("hydrate-observation");
        let (_, id) = fixture.published_through(&proton());
        let second = TempDir::new("hydrate-observation-second");
        let other = PublicationState::under(second.path());
        copy_dir(&fake_dir(fixture.device.path()), &fake_dir(second.path()));
        let calls = || {
            std::fs::read_to_string(fake_dir(second.path()).join("calls.jsonl"))
                .expect("calls")
                .lines()
                .count()
        };
        let before = calls();
        let file = second
            .path()
            .join(crate::provider_state::VERIFIED_COPIES_FILE);

        std::fs::write(&file, "garbage").expect("corrupt");
        let error = hydrate_publication(&fixture.workspace(), &other, &proton(), &id)
            .expect_err("corrupt observation");
        assert_eq!(error.code, ShellErrorCode::ObservationUnavailable);

        let ids: Vec<String> = (0..10_000_u64).map(|n| format!("{n:064x}")).collect();
        std::fs::write(
            &file,
            serde_json::json!({
                "schema": crate::provider_state::VERIFIED_COPIES_SCHEMA,
                "publicationIds": ids,
            })
            .to_string(),
        )
        .expect("full");
        let error = hydrate_publication(&fixture.workspace(), &other, &proton(), &id)
            .expect_err("full observation");
        assert_eq!(error.code, ShellErrorCode::ObservationUnavailable);

        assert_eq!(calls(), before, "no CLI call before the refusal");
        assert!(
            !second.path().join("asset-roots/main").join(&id).exists(),
            "nothing became visible"
        );
    }
}
