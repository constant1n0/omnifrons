//! The heavy-asset provider's commands (issue #269; HAP-001-R27, R30, R37):
//! the Proton Drive CLI's setup (`provider_pick_and_probe`,
//! `provider_approve`, `provider_status`), the explicit upload retry
//! (`artifact_retry_upload`) and the explicit hydration (`artifact_hydrate`).
//!
//! Each command is a thin wrapper over a pure body tested here without a
//! Tauri runtime ([`probe_candidate`], [`retry_upload`], [`hydrate_publication`]);
//! the provider each runs over is a [`ProviderChoice`] the wrapper resolves
//! from the managed state ([`resolve_choice`]).
//!
//! The `proton-drive` binary's path is device configuration (HAP-001-R5): it
//! is never in an IPC payload, an error message or a log line. The binary is
//! the one the shell's executable approval covers -- an absolute path, never
//! a `PATH` lookup -- and a changed, moved or revoked binary refuses the
//! provider (`provider-approval-stale`) instead of falling back to another.

use std::cell::{Cell, RefCell};
use std::path::Path;

use omnifrons_adapters::{
    JsonlCatalogStore, LocalDirBlobStore, ProtonDriveCliBlobStore, Sha2Hasher,
};
use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, DeviceAssetPath, ProviderCapabilities, StagedObject,
};
use omnifrons_app::catalog_store::{CatalogStore, CatalogStoreError};
use omnifrons_app::hydration::{HydrationError, HydrationPorts, hydrate};
use omnifrons_app::publication::{RetryError, RetryPorts, retry_provider_upload};
use omnifrons_app::work_area::WorkAreaRoot;
use omnifrons_app::{ExecutableProber as _, WorkspaceRoot};
use omnifrons_domain::publication::{
    Availability, CatalogRecord, DisplayName, ProviderLocator, ProviderState, ProviderStateChange,
    PublicationIdentity,
};
use omnifrons_supervisor::TokioProcessSupervisor;
use tauri::{AppHandle, Manager as _};
use tauri_plugin_dialog::DialogExt as _;

use crate::executable_state::{CandidateId, ExecutableState};
use crate::ipc::commands::{active_workspace, run_blocking, task_panicked};
use crate::ipc::dto::{
    AvailabilityTag, CandidateIdDto, ProviderProbeDto, ProviderStatusDto, PublicationDto,
    ShellError, ShellErrorCode,
};
use crate::ipc::publication::{
    RunActivity, availability_of, device_copy_verified, invalid, observed_here, open_provider,
    provider_stale, refused, remembered_copies, run_active,
};
use crate::provider_state::{
    ApproveError, DeviceFileError, ProviderChoice, ProviderSetup, ProviderStatus,
};
use crate::publication_state::PublicationState;

/// The refusal for a configuration file that could not be read or written.
fn config_unavailable(_: DeviceFileError) -> ShellError {
    ShellError::new(
        ShellErrorCode::ProviderConfigUnavailable,
        "the provider configuration could not be read or written",
    )
}

/// The provider this device runs now, re-verified against its approval.
/// Blocking: it hashes the approved binary.
///
/// # Errors
///
/// `provider-config-unavailable` when the configuration cannot be read.
pub(crate) fn resolve_choice(app: &AppHandle) -> Result<ProviderChoice, ShellError> {
    let setup = app.state::<ProviderSetup>();
    let executables = app.state::<ExecutableState>();
    setup.resolve(&executables).map_err(config_unavailable)
}

/// The binary a command that needs the real provider runs over, or why it
/// cannot run.
fn require_proton(choice: &ProviderChoice) -> Result<(), ShellError> {
    match choice {
        ProviderChoice::Proton { .. } => Ok(()),
        ProviderChoice::Stale => Err(provider_stale()),
        ProviderChoice::Local => Err(ShellError::new(
            ShellErrorCode::ProviderNotConfigured,
            "no proton-drive binary is approved on this device",
        )),
    }
}

/// Probe the file the user picked and remember it as a candidate to
/// approve. Blocking: it hashes the file. The answer names no path.
///
/// # Errors
///
/// `probe-failed`, `not-executable` or `too-large` as the probe refuses.
pub fn probe_candidate(
    executables: &ExecutableState,
    picked: &Path,
) -> Result<ProviderProbeDto, ShellError> {
    match omnifrons_adapters::FsExecutableProber::new().probe(picked) {
        omnifrons_app::ProbeOutcome::Identity(found) => {
            let identity = found.identity;
            let (size, short) = (identity.size, identity.sha256.short_hex());
            let candidate_id = executables.candidates().insert(identity);
            Ok(ProviderProbeDto {
                candidate_id: CandidateIdDto(candidate_id.raw()),
                sha256_short: short,
                size,
            })
        }
        other => {
            let failure = other
                .as_domain_failure()
                .expect("a non-Identity ProbeOutcome always maps to a domain failure");
            Err(ShellError::from_probe_failure(&failure))
        }
    }
}

/// Approve the probed candidate as the provider's binary and say where the
/// provider stands afterwards.
///
/// # Errors
///
/// `no-candidate` for an id this shell never probed,
/// `approval-store-unavailable`, `provider-config-unavailable`.
pub fn approve_provider(
    setup: &ProviderSetup,
    executables: &ExecutableState,
    candidate: CandidateId,
) -> Result<ProviderStatusDto, ShellError> {
    setup
        .approve(executables, candidate)
        .map_err(|error| match error {
            ApproveError::UnknownCandidate => ShellError::new(
                ShellErrorCode::NoCandidate,
                "no probed candidate with that id is known",
            ),
            ApproveError::ApprovalStore => ShellError::new(
                ShellErrorCode::ApprovalStoreUnavailable,
                "the approval could not be recorded",
            ),
            ApproveError::Config(error) => config_unavailable(error),
        })?;
    provider_status_of(setup, executables)
}

/// Where this device's provider stands now: `not-configured`, `configured`,
/// or `approval-stale`. Blocking: it re-probes the approved binary.
///
/// # Errors
///
/// `provider-config-unavailable`.
pub fn provider_status_of(
    setup: &ProviderSetup,
    executables: &ExecutableState,
) -> Result<ProviderStatusDto, ShellError> {
    let choice = setup.resolve(executables).map_err(config_unavailable)?;
    let status: ProviderStatus = choice.status();
    Ok(ProviderStatusDto::new(status))
}

/// The journal and the hydrate memory this device holds, read for one
/// publication id: whether this device ever observed its bytes verified
/// ([`observed_here`]), not whether they verify now.
fn observation_for(
    publication: &PublicationState,
    workspace: &WorkspaceRoot,
    id: &PublicationIdentity,
) -> Result<bool, ShellError> {
    use omnifrons_app::publication_journal::PublicationJournal as _;
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let journal = omnifrons_adapters::JsonlPublicationJournal::open(&work_area)?;
    let entries = journal.replay()?;
    Ok(observed_here(&entries, id, &remembered_copies(publication)))
}

/// This device's observations for the availability of one publication
/// (HAP-001-R27, issue #364): the observation above, and the bytes at the
/// device asset path verifying by digest now.
fn availability_for(
    publication: &PublicationState,
    workspace: &WorkspaceRoot,
    record: &CatalogRecord,
) -> Result<AvailabilityTag, ShellError> {
    use omnifrons_app::publication_journal::PublicationJournal as _;
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let journal = omnifrons_adapters::JsonlPublicationJournal::open(&work_area)?;
    let entries = journal.replay()?;
    let copy_verified = device_copy_verified(publication, workspace, &Sha2Hasher::new(), record);
    Ok(availability_of(
        &entries,
        &record.publication_id,
        Some(record.provider.state),
        &remembered_copies(publication),
        copy_verified,
    ))
}

/// The refusal for a second transfer of a publication that is already
/// transferring. Nothing ran.
fn transfer_in_flight() -> ShellError {
    ShellError::new(
        ShellErrorCode::TransferInFlight,
        "a transfer of this publication is already running",
    )
}

/// The refusal for a retry whose provider outcome the Catalog could not
/// record.
fn outcome_not_recorded() -> ShellError {
    ShellError::new(
        ShellErrorCode::CatalogUnavailable,
        "the upload ended, but the catalog could not record its outcome",
    )
}

/// A Catalog view of one record that defers the retry's write. The retry
/// runs without the publication surface lock, so it must not touch the
/// Catalog file: it reads the record the preparing phase validated and
/// hands back the one change it would append, for [`settle_retry`] to
/// apply under the lock.
struct DeferredCatalog {
    record: CatalogRecord,
    change: RefCell<Option<ProviderStateChange>>,
}

impl CatalogStore for DeferredCatalog {
    fn list(&self) -> Result<Vec<CatalogRecord>, CatalogStoreError> {
        Ok(vec![self.record.clone()])
    }

    fn register(&mut self, _: CatalogRecord) -> Result<(), CatalogStoreError> {
        Err(CatalogStoreError::WriteFailed)
    }

    fn add_alias(
        &mut self,
        _: &PublicationIdentity,
        _: DisplayName,
    ) -> Result<(), CatalogStoreError> {
        Err(CatalogStoreError::WriteFailed)
    }

    fn record_provider_state(
        &self,
        id: &PublicationIdentity,
        change: ProviderStateChange,
    ) -> Result<(), CatalogStoreError> {
        if id != &self.record.publication_id {
            return Err(CatalogStoreError::Unknown);
        }
        *self.change.borrow_mut() = Some(change);
        Ok(())
    }
}

/// The wire error for a failed [`retry_provider_upload`].
fn retry_failure(error: &RetryError) -> ShellError {
    match error {
        RetryError::Unknown => invalid("no registered publication has that id"),
        RetryError::NotRetryable(_) => {
            refused("the provider upload is retried only while it is pending or unavailable")
        }
        RetryError::NoLocator => refused("the record has no provider locator to upload from"),
        RetryError::IntegrityMismatch => ShellError::new(
            ShellErrorCode::IntegrityMismatch,
            "the retained copy no longer matches its recorded digest and size; nothing was \
             uploaded",
        ),
        RetryError::ObjectTooLarge => ShellError::new(
            ShellErrorCode::IntegrityMismatch,
            "the provider's object is larger than the recorded size; nothing was uploaded",
        ),
        RetryError::NoLocalCopy => ShellError::new(
            ShellErrorCode::ProviderObjectMissing,
            "this device holds no copy of the publication to upload; retry on the device that \
             published it",
        ),
        RetryError::Catalog(error) => ShellError::from(*error),
        RetryError::NotRecorded(_) => outcome_not_recorded(),
    }
}

/// Record a finished retry's `change` in the Catalog, under the surface
/// lock, and return the record as it stands before the append.
///
/// The record may have moved while the transfer ran without the lock, so
/// the change is applied only to a record that is still open (`pending` or
/// `unavailable`) and does not already say what the change says: a record
/// that already matches is not appended to a second time, and one that was
/// concluded meanwhile (`synced` or `failed`) is never overwritten by an
/// older answer.
///
/// # Errors
///
/// `catalog-unavailable` when the record cannot be read or the append
/// fails; `invalid-request` when the record is gone.
pub(crate) fn settle_retry(
    catalog: &dyn CatalogStore,
    id: &PublicationIdentity,
    change: Option<ProviderStateChange>,
) -> Result<CatalogRecord, ShellError> {
    let current = catalog
        .find(id)
        .map_err(|_| outcome_not_recorded())?
        .ok_or_else(|| invalid("no registered publication has that id"))?;
    if let Some(change) = change {
        let open = is_open(&current);
        if open && !change.matches(&current.provider) {
            catalog
                .record_provider_state(id, change)
                .map_err(|_| outcome_not_recorded())?;
        } else if !open {
            tracing::info!(
                "the record concluded while its retry ran; the older outcome was not recorded"
            );
        }
    }
    Ok(current)
}

/// The record the retry answers with: the record re-read after the append
/// or, when that read fails, the record as it stood before the append with
/// the recorded `change` applied to it (state, reason, confirmation kind).
/// Never the stale pre-append state: the change is applied under the same
/// condition [`settle_retry`] appended it under, so a record that was
/// concluded meanwhile, or already said it, keeps what it had.
fn recorded_record(
    catalog: &dyn CatalogStore,
    id: &PublicationIdentity,
    before: CatalogRecord,
    change: Option<&ProviderStateChange>,
) -> CatalogRecord {
    if let Ok(Some(record)) = catalog.find(id) {
        return record;
    }
    tracing::warn!("the record could not be re-read after its retry; answering with the outcome");
    let mut record = before;
    if let Some(change) = change
        && is_open(&record)
        && !change.matches(&record.provider)
    {
        record.apply_provider_state(change);
    }
    record
}

/// Whether a record's provider state still accepts a retry's answer.
const fn is_open(record: &CatalogRecord) -> bool {
    matches!(
        record.provider.state,
        ProviderState::Pending | ProviderState::Unavailable
    )
}

/// Re-run the provider upload for one registered publication (HAP-001-R30),
/// an explicit user action, in three phases so a slow transfer never blocks
/// the other commands:
///
/// 1. **Prepare**, under the publication surface lock: refuse while a run is
///    active, validate the id, the provider and the record, open the
///    provider, and claim the publication's transfer (a second retry or
///    hydrate of the same publication is refused with `transfer-in-flight`).
/// 2. **Transfer**, without the lock: the upload and its confirmation over
///    a [`DeferredCatalog`], which reads the validated record and only
///    remembers the change it would append.
/// 3. **Settle**, under the lock again: [`settle_retry`] appends the change
///    to a record that is still open. A failure in the answer's follow-up
///    (the re-read, the availability) never turns the recorded outcome into
///    an error.
///
/// # Errors
///
/// `run-active`; `invalid-request` for an id that is malformed or names no
/// registered publication; `provider-not-configured` and
/// `provider-approval-stale` when no approved provider can run; `refused`
/// for a record whose provider state is `synced` or `failed` (or that has
/// no locator): nothing ran; `transfer-in-flight`; `work-area-invalid`,
/// `destination-invalid` and `catalog-unavailable` as the other publication
/// commands answer them.
pub fn retry_upload(
    workspace: &WorkspaceRoot,
    publication: &PublicationState,
    run_activity: &dyn RunActivity,
    choice: &ProviderChoice,
    publication_id: &str,
) -> Result<PublicationDto, ShellError> {
    // Phase 1: prepare.
    let (id, deferred, provider, held_here, _transfer) = {
        let _surface = publication.lock_surface();
        if run_activity.any_running() {
            return Err(run_active());
        }
        let id = PublicationIdentity::from_hex(publication_id)
            .ok_or_else(|| invalid("the publication id is not 64 hex characters"))?;
        require_proton(choice)?;
        let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
        let record = JsonlCatalogStore::open(workspace)?
            .find(&id)?
            .ok_or_else(|| invalid("no registered publication has that id"))?;
        let provider = open_provider(
            publication,
            workspace,
            &work_area,
            record.asset_root_id(),
            choice,
        )?;
        let transfer = publication
            .begin_transfer(&id, crate::publication_state::TransferKind::Upload)
            .ok_or_else(transfer_in_flight)?;
        // Whether this device ever held the verified bytes, read under the
        // lock with the record: a copy missing both here and at the remote
        // is a broken locator only for a device that held it (#279). An
        // unreadable journal is no observation.
        let held_here = observation_for(publication, workspace, &id).unwrap_or(false);
        let deferred = DeferredCatalog {
            record,
            change: RefCell::new(None),
        };
        (id, deferred, provider, held_here, transfer)
    };

    // Phase 2: transfer, without the surface lock.
    let outcome = retry_provider_upload(
        &RetryPorts {
            hasher: &Sha2Hasher::new(),
            provider: provider.port(),
            catalog: &deferred,
            held_here,
        },
        &id,
        &mut |_| {},
    )
    .map_err(|error| retry_failure(&error))?;

    // Phase 3: settle, under the lock.
    let _surface = publication.lock_surface();
    let catalog = JsonlCatalogStore::open(workspace).map_err(|_| outcome_not_recorded())?;
    let change = deferred.change.take();
    let before = settle_retry(&catalog, &id, change.clone())?;
    // The outcome is recorded; nothing below may fail the answer.
    let current = recorded_record(&catalog, &id, before, change.as_ref());
    let availability = availability_for(publication, workspace, &current).unwrap_or_else(|error| {
        tracing::warn!(
            code = ?error.code,
            "the availability could not be read after the retry; reported as unknown"
        );
        AvailabilityTag::Unknown
    });
    Ok(PublicationDto::from_record(&current, availability).with_provider_outcome(&outcome))
}

/// A source provider that remembers why its last `open_published` failed:
/// [`HydrationError::ProviderFailed`] folds every provider failure into
/// one, and the surface must tell "sign in" from "retry later".
struct Recording<'a> {
    inner: &'a dyn BlobStorePort,
    last_open_error: Cell<Option<BlobStoreError>>,
}

impl BlobStorePort for Recording<'_> {
    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    fn stage(
        &self,
        identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        self.inner.stage(identity)
    }

    fn open_published(
        &self,
        locator: &ProviderLocator,
    ) -> Result<Box<dyn std::io::Read + '_>, BlobStoreError> {
        self.inner.open_published(locator).inspect_err(|error| {
            self.last_open_error.set(Some(*error));
        })
    }

    /// Forwarded, so the size bound reaches the inner store: the default
    /// would call this wrapper's own `open_published` and drop the bound.
    fn open_published_within(
        &self,
        locator: &ProviderLocator,
        max_size: u64,
    ) -> Result<Box<dyn std::io::Read + '_>, BlobStoreError> {
        self.inner
            .open_published_within(locator, max_size)
            .inspect_err(|error| {
                self.last_open_error.set(Some(*error));
            })
    }

    fn discard(&self, locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        self.inner.discard(locator)
    }

    fn upload(&self, locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        self.inner.upload(locator)
    }

    fn confirm(
        &self,
        locator: &ProviderLocator,
    ) -> Result<Option<omnifrons_app::blob_store::ProviderConfirmation>, BlobStoreError> {
        self.inner.confirm(locator)
    }
}

/// The wire error for a failed hydration; `provider` is why the provider's
/// own `open_published` failed, when it did.
fn hydration_failure(error: HydrationError, provider: Option<BlobStoreError>) -> ShellError {
    match error {
        HydrationError::NotSynced => refused("the provider has not confirmed this asset"),
        HydrationError::BrokenLocator => refused("the record has no usable provider locator"),
        HydrationError::ObjectMissing => ShellError::new(
            ShellErrorCode::ProviderObjectMissing,
            "the provider no longer holds this asset",
        ),
        HydrationError::ProviderFailed => match provider {
            Some(BlobStoreError::Unprovisioned) => ShellError::new(
                ShellErrorCode::ProviderUnprovisioned,
                "no provider session is available; sign in with proton-drive auth login",
            ),
            Some(BlobStoreError::Unapproved) => provider_unapproved(),
            Some(BlobStoreError::Refused) => ShellError::new(
                ShellErrorCode::ProviderRefused,
                "the provider refused to deliver this asset",
            ),
            _ => ShellError::new(
                ShellErrorCode::ProviderUnavailable,
                "the provider could not deliver this asset; try again later",
            ),
        },
        HydrationError::IntegrityMismatch => ShellError::new(
            ShellErrorCode::IntegrityMismatch,
            "the downloaded bytes did not match the recorded digest and size; nothing was kept",
        ),
        HydrationError::DestinationFailed => ShellError::new(
            ShellErrorCode::DestinationInvalid,
            "the asset could not be written on this device",
        ),
    }
}

/// The refusal for a provider binary that no longer matches its approval:
/// nothing ran, and nothing will until the user approves the binary again.
pub(crate) fn provider_unapproved() -> ShellError {
    ShellError::new(
        ShellErrorCode::ProviderUnapproved,
        "the provider binary changed since it was approved; approve it again in the provider \
         settings",
    )
}

/// The refusal for an observation this device could not (or could not have)
/// remembered.
fn observation_unavailable() -> ShellError {
    ShellError::new(
        ShellErrorCode::ObservationUnavailable,
        "this device could not remember the verified copy",
    )
}

/// Bring one synced publication's bytes to this device (HAP-001-R27): an
/// explicit user action. The provider streams the object into a staged copy
/// that becomes visible only after its digest and size verify; this device
/// then remembers the verified copy, so the publication is `local` from
/// then on. Three phases, so a slow download never blocks the other
/// commands:
///
/// 1. **Prepare**, under the publication surface lock: validate the id, the
///    provider and the record (it must be `synced`), check that the
///    observation can be recorded before any byte moves, build the source
///    and destination, and claim the publication's transfer (a second
///    retry or hydrate of the same publication is refused with
///    `transfer-in-flight`).
/// 2. **Transfer**, without the lock: the download, its verification and
///    the staged copy becoming visible. It reads and writes only the
///    device asset path and the CLI's cache.
/// 3. **Record**, under the lock again: the verified copy is remembered.
///    The observation is idempotent per publication and rewritten whole
///    from what the file holds then, so a change meanwhile is tolerated and
///    a copy is never recorded twice.
///
/// # Errors
///
/// `invalid-request` for an id that is malformed or names no registered
/// publication; `provider-not-configured` and `provider-approval-stale`
/// when no approved provider can run; `refused` unless the record is
/// `synced` (R27); `observation-unavailable` when the verified-copies file
/// cannot take the observation (checked before the download) or could not
/// record it after; `transfer-in-flight`; `provider-unprovisioned`,
/// `provider-unapproved` (the binary changed since its approval),
/// `provider-unavailable`, `provider-refused`, `provider-object-missing`,
/// `integrity-mismatch` (nothing kept), `destination-invalid`; and the
/// work-area and catalog codes of the other publication commands.
pub fn hydrate_publication(
    workspace: &WorkspaceRoot,
    publication: &PublicationState,
    choice: &ProviderChoice,
    publication_id: &str,
) -> Result<PublicationDto, ShellError> {
    // Phase 1: prepare.
    let (id, record, source, destination, _transfer) = {
        let _surface = publication.lock_surface();
        let id = PublicationIdentity::from_hex(publication_id)
            .ok_or_else(|| invalid("the publication id is not 64 hex characters"))?;
        let ProviderChoice::Proton { binary, approved } = choice else {
            return Err(require_proton(choice).expect_err("only a Proton choice passes"));
        };
        let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
        let record = JsonlCatalogStore::open(workspace)?
            .find(&id)?
            .ok_or_else(|| invalid("no registered publication has that id"))?;
        if record.provider.state != ProviderState::Synced {
            return Err(hydration_failure(HydrationError::NotSynced, None));
        }
        // Before any byte moves: a download that could not be remembered
        // would repeat in full every time.
        publication
            .verified_copies
            .ensure_recordable(&id)
            .map_err(|_| observation_unavailable())?;
        let asset_root = record.asset_root_id().clone();
        let device_path = DeviceAssetPath::open(
            &publication.asset_roots.join(asset_root.as_str()),
            &[workspace],
        )?;
        let source = ProtonDriveCliBlobStore::new(
            binary.clone(),
            LocalDirBlobStore::open(&device_path, asset_root.clone()),
            &device_path,
            asset_root.clone(),
            work_area
                .path()
                .join(crate::provider_state::PROTON_CACHE_DIR),
            *approved,
        );
        let destination = LocalDirBlobStore::open(&device_path, asset_root);
        let transfer = publication
            .begin_transfer(&id, crate::publication_state::TransferKind::Download)
            .ok_or_else(transfer_in_flight)?;
        (id, record, source, destination, transfer)
    };

    // Phase 2: transfer, without the surface lock.
    let recording = Recording {
        inner: &source,
        last_open_error: Cell::new(None),
    };
    let hasher = Sha2Hasher::new();
    let verified = hydrate(
        &record,
        &HydrationPorts {
            source: &recording,
            destination: &destination,
            hasher: &hasher,
        },
    )
    .map_err(|error| hydration_failure(error, recording.last_open_error.get()))?;
    debug_assert_eq!(verified, Availability::Local);

    // Phase 3: record, under the lock.
    let _surface = publication.lock_surface();
    publication
        .verified_copies
        .record(&id)
        .map_err(|_| observation_unavailable())?;
    let current = JsonlCatalogStore::open(workspace)
        .ok()
        .and_then(|catalog| catalog.find(&id).ok().flatten())
        .unwrap_or(record);
    Ok(PublicationDto::from_record(
        &current,
        AvailabilityTag::Local,
    ))
}

/// Where this device's provider stands.
///
/// # Errors
///
/// `provider-config-unavailable`, or `approval-store-unavailable` when its
/// blocking task panicked.
#[tauri::command]
pub async fn provider_status(app: AppHandle) -> Result<ProviderStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::ProviderConfigUnavailable,
            "the provider status could not be read",
        ),
        move || {
            let setup = app.state::<ProviderSetup>();
            let executables = app.state::<ExecutableState>();
            provider_status_of(&setup, &executables)
        },
    )
    .await?
}

/// Open the native file picker and probe the `proton-drive` binary the user
/// selected; the answer is the candidate to approve, its short digest and
/// its size, never its path.
///
/// # Errors
///
/// `no-candidate` when the dialog returned nothing, `probe-failed` when its
/// task or the probe's panicked or the file could not be read, and the
/// probe's own refusals (`not-executable`, `too-large`).
#[tauri::command]
pub async fn provider_pick_and_probe(app: AppHandle) -> Result<ProviderProbeDto, ShellError> {
    let dialog_app = app.clone();
    let picked = run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the file picker could not be shown",
        ),
        move || dialog_app.dialog().file().blocking_pick_file(),
    )
    .await?;
    let Some(picked) = picked else {
        return Err(ShellError::new(
            ShellErrorCode::NoCandidate,
            "no file was selected",
        ));
    };
    let path = picked.into_path().map_err(|_| {
        ShellError::new(
            ShellErrorCode::NoCandidate,
            "the selected file's path could not be resolved",
        )
    })?;
    run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the executable could not be probed",
        ),
        move || {
            let executables = app.state::<ExecutableState>();
            probe_candidate(&executables, &path)
        },
    )
    .await?
}

/// Approve the probed binary as this device's `proton-drive` provider: the
/// shell's executable approval records it, and the provider configuration
/// names that approval.
///
/// # Errors
///
/// As [`approve_provider`], and `approval-store-unavailable` when its
/// blocking task panicked.
#[tauri::command]
pub async fn provider_approve(
    app: AppHandle,
    candidate_id: CandidateIdDto,
) -> Result<ProviderStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::ApprovalStoreUnavailable,
            "the provider could not be approved",
        ),
        move || {
            let setup = app.state::<ProviderSetup>();
            let executables = app.state::<ExecutableState>();
            approve_provider(&setup, &executables, CandidateId::from_raw(candidate_id.0))
        },
    )
    .await?
}

/// Re-run the provider upload for one registered publication (HAP-001-R30).
///
/// # Errors
///
/// `workspace-unavailable` if no workspace is active, [`retry_upload`]'s
/// errors, and `catalog-unavailable` when its blocking task panicked.
#[tauri::command]
pub async fn artifact_retry_upload(
    app: AppHandle,
    publication_id: String,
) -> Result<PublicationDto, ShellError> {
    let workspace = active_workspace(&app)?;
    run_blocking(
        task_panicked(
            ShellErrorCode::CatalogUnavailable,
            "the upload could not be retried",
        ),
        move || {
            let publication = app.state::<PublicationState>();
            let supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
            let choice = resolve_choice(&app)?;
            retry_upload(
                &workspace,
                &publication,
                &supervisor,
                &choice,
                &publication_id,
            )
        },
    )
    .await?
}

/// Bring one synced publication's bytes to this device (HAP-001-R27).
///
/// # Errors
///
/// `workspace-unavailable` if no workspace is active, [`hydrate_publication`]'s
/// errors, and `catalog-unavailable` when its blocking task panicked.
#[tauri::command]
pub async fn artifact_hydrate(
    app: AppHandle,
    publication_id: String,
) -> Result<PublicationDto, ShellError> {
    let workspace = active_workspace(&app)?;
    run_blocking(
        task_panicked(
            ShellErrorCode::CatalogUnavailable,
            "the asset could not be downloaded",
        ),
        move || {
            let publication = app.state::<PublicationState>();
            let choice = resolve_choice(&app)?;
            hydrate_publication(&workspace, &publication, &choice, &publication_id)
        },
    )
    .await?
}

/// Test support shared by the shell's provider tests: the adapters crate's
/// `fake-proton-drive` binary, built on demand.
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;

    /// The path of the adapters crate's `fake-proton-drive` binary. A
    /// binary of another package has no `CARGO_BIN_EXE_` variable here, so
    /// the build is asked for it once and its artifact path is read from
    /// the build's own JSON messages (correct under any target directory
    /// or profile).
    pub(crate) fn fake_proton_drive() -> PathBuf {
        static BUILT: OnceLock<PathBuf> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                let output = Command::new(env!("CARGO"))
                    .args([
                        "build",
                        "-p",
                        "omnifrons-test-fakes",
                        "--bin",
                        "fake-proton-drive",
                        "--message-format=json",
                        "--quiet",
                    ])
                    .output()
                    .expect("cargo runs");
                assert!(
                    output.status.success(),
                    "the fake proton-drive builds: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .filter(|message| {
                        message["reason"] == "compiler-artifact"
                            && message["target"]["name"] == "fake-proton-drive"
                    })
                    .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
                    .next_back()
                    .expect("the build reports the fake's executable")
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::test_support::fake_proton_drive;
    use super::{
        approve_provider, hydration_failure, probe_candidate, provider_status_of, recorded_record,
    };
    use crate::executable_state::{CandidateId, ExecutableState};
    use crate::ipc::dto::{ProviderStatusTag, ShellErrorCode};
    use crate::provider_state::{ProviderChoice, ProviderSetup};
    use omnifrons_app::blob_store::BlobStoreError;
    use omnifrons_app::catalog_store::{CatalogStore, CatalogStoreError};
    use omnifrons_app::hydration::HydrationError;
    use omnifrons_domain::executable::Sha256Digest;
    use omnifrons_domain::outbox::{ArtifactClass, DetectedType, RunId};
    use omnifrons_domain::publication::{
        ArtifactState, AssetRootId, CatalogId, CatalogRecord, DisplayName, Producer,
        ProjectIdentity, Provenance, ProviderLocator, ProviderRecord, ProviderState,
        ProviderStateChange, PublicationIdentity, RECORD_VERSION,
    };
    use std::time::{Duration, SystemTime};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-shell-provider-test-{}-{label}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A copy of the fake CLI the test may change after approving it.
    fn copy_of_the_fake(dir: &Path) -> PathBuf {
        // Windows recognizes an executable by its extension.
        let target = dir.join(format!("proton-drive{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(fake_proton_drive(), &target).expect("copy of the fake");
        target
    }

    fn setup(dir: &Path) -> (ProviderSetup, ExecutableState) {
        (
            ProviderSetup::under(dir),
            ExecutableState::open(dir.join("approvals")).expect("approval store"),
        )
    }

    /// The setup, end to end through the pure bodies: nothing configured,
    /// pick and probe (an answer with a short digest and a size, no path),
    /// approve, configured; the binary changes, stale; approving the new
    /// one configures again.
    #[test]
    fn picking_and_approving_the_binary_walks_the_three_statuses() {
        let dir = TempDir::new("walk");
        let (setup, executables) = setup(dir.path());
        let binary = copy_of_the_fake(dir.path());
        let status = |setup: &ProviderSetup, ex: &ExecutableState| {
            provider_status_of(setup, ex).expect("status").state
        };
        assert_eq!(
            status(&setup, &executables),
            ProviderStatusTag::NotConfigured
        );

        let probed = probe_candidate(&executables, &binary).expect("probed");
        let wire = serde_json::to_string(&probed).expect("json");
        assert!(!wire.contains(dir.path().to_str().expect("utf-8 path")));
        assert_eq!(probed.sha256_short.len(), 8);
        assert!(probed.size > 0);

        let approved = approve_provider(
            &setup,
            &executables,
            CandidateId::from_raw(probed.candidate_id.0),
        )
        .expect("approved");
        assert_eq!(approved.state, ProviderStatusTag::Configured);
        assert!(matches!(
            setup.resolve(&executables),
            Ok(ProviderChoice::Proton { .. })
        ));

        // A changed file needs re-approval (S4).
        let mut bytes = std::fs::read(&binary).expect("read");
        bytes.push(0);
        std::fs::write(&binary, bytes).expect("changed");
        assert_eq!(
            status(&setup, &executables),
            ProviderStatusTag::ApprovalStale
        );

        let again = probe_candidate(&executables, &binary).expect("probed again");
        let approved = approve_provider(
            &setup,
            &executables,
            CandidateId::from_raw(again.candidate_id.0),
        )
        .expect("approved again");
        assert_eq!(approved.state, ProviderStatusTag::Configured);
    }

    /// A candidate the shell never probed approves nothing, and a file
    /// that is not an executable is refused at the probe with its own
    /// code; neither configures a provider.
    #[test]
    fn an_unknown_candidate_or_a_non_executable_file_configures_nothing() {
        let dir = TempDir::new("refusals");
        let (setup, executables) = setup(dir.path());
        let error = approve_provider(&setup, &executables, CandidateId::from_raw(404))
            .expect_err("unknown");
        assert_eq!(error.code, ShellErrorCode::NoCandidate);
        let plain = dir.path().join("notes.txt");
        std::fs::write(&plain, "text").expect("file");
        let refused = probe_candidate(&executables, &plain).expect_err("not executable");
        assert_eq!(refused.code, ShellErrorCode::NotExecutable);
        assert_eq!(
            provider_status_of(&setup, &executables)
                .expect("status")
                .state,
            ProviderStatusTag::NotConfigured
        );
        assert!(!dir.path().join("provider.json").exists());
    }

    /// Every hydration failure maps to a closed code with a path-free
    /// message; a provider failure is told apart by why the provider's own
    /// open failed.
    #[test]
    fn hydration_failures_map_to_closed_codes_with_slash_free_messages() {
        use BlobStoreError as B;
        use HydrationError as H;
        let cases = [
            (H::NotSynced, None, ShellErrorCode::Refused),
            (H::BrokenLocator, None, ShellErrorCode::Refused),
            (
                H::ObjectMissing,
                None,
                ShellErrorCode::ProviderObjectMissing,
            ),
            (
                H::IntegrityMismatch,
                None,
                ShellErrorCode::IntegrityMismatch,
            ),
            (
                H::DestinationFailed,
                None,
                ShellErrorCode::DestinationInvalid,
            ),
            (H::ProviderFailed, None, ShellErrorCode::ProviderUnavailable),
            (
                H::ProviderFailed,
                Some(B::Unavailable),
                ShellErrorCode::ProviderUnavailable,
            ),
            (
                H::ProviderFailed,
                Some(B::Unprovisioned),
                ShellErrorCode::ProviderUnprovisioned,
            ),
            (
                H::ProviderFailed,
                Some(B::Refused),
                ShellErrorCode::ProviderRefused,
            ),
            (
                H::ProviderFailed,
                Some(B::Unapproved),
                ShellErrorCode::ProviderUnapproved,
            ),
        ];
        for (error, provider, code) in cases {
            let mapped = hydration_failure(error, provider);
            assert_eq!(mapped.code, code, "{error:?} / {provider:?}");
            assert!(!mapped.message.contains('/'), "{}", mapped.message);
        }
    }

    /// A catalog whose every read fails, as when the file goes away between
    /// the append and the re-read.
    struct Unreadable;

    impl CatalogStore for Unreadable {
        fn list(&self) -> Result<Vec<CatalogRecord>, CatalogStoreError> {
            Err(CatalogStoreError::Unreadable)
        }

        fn register(&mut self, _: CatalogRecord) -> Result<(), CatalogStoreError> {
            Err(CatalogStoreError::WriteFailed)
        }

        fn add_alias(
            &mut self,
            _: &PublicationIdentity,
            _: DisplayName,
        ) -> Result<(), CatalogStoreError> {
            Err(CatalogStoreError::WriteFailed)
        }

        fn record_provider_state(
            &self,
            _: &PublicationIdentity,
            _: ProviderStateChange,
        ) -> Result<(), CatalogStoreError> {
            Err(CatalogStoreError::WriteFailed)
        }
    }

    fn pending_record(state: ProviderState) -> CatalogRecord {
        let id = PublicationIdentity(Sha256Digest([3; 32]));
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401);
        let mut record = CatalogRecord {
            publication_id: id,
            catalog_id: CatalogId {
                asset_root_id: AssetRootId::new("root-1").expect("root"),
                publication_id: id,
            },
            class: ArtifactClass::GeneratedHeavy,
            detected_type: DetectedType::Pdf,
            size: 33,
            digest: Sha256Digest([0xab; 32]),
            names: vec![DisplayName::sanitize("report.pdf")],
            relationships: Vec::new(),
            provenance: Provenance {
                scope_id: ProjectIdentity(Sha256Digest([7; 32])),
                producer: Producer::Run {
                    run_id: RunId::new("run-1").expect("run"),
                    adapter_id: None,
                    executable_approval: None,
                },
                transitions: Vec::new(),
            },
            provider: ProviderRecord {
                adapter_id: "proton-drive-cli".to_string(),
                locator: Some(ProviderLocator::new("proton:x")),
                confirmation_kind: None,
                state,
                reason: Some("unavailable".to_string()),
            },
            state: ArtifactState::Candidate,
            record_version: RECORD_VERSION,
        };
        record.transition(ArtifactState::PublishedLocal, at);
        record.transition(ArtifactState::Registered, at);
        record
    }

    fn synced() -> ProviderStateChange {
        ProviderStateChange {
            state: ProviderState::Synced,
            reason: None,
            confirmation_kind: Some("list-with-size".to_string()),
            at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_500),
        }
    }

    /// When the post-settle re-read fails, the retry answers with the
    /// pre-append record with the recorded outcome applied: the provider
    /// state, reason and confirmation kind of the change, and the artifact
    /// moved to `provider-synced`, never the stale `unavailable`.
    #[test]
    fn a_failed_re_read_answers_with_the_recorded_outcome() {
        let before = pending_record(ProviderState::Unavailable);
        let id = before.publication_id;

        let answered = recorded_record(&Unreadable, &id, before, Some(&synced()));

        assert_eq!(answered.provider.state, ProviderState::Synced);
        assert_eq!(answered.provider.reason, None);
        assert_eq!(
            answered.provider.confirmation_kind.as_deref(),
            Some("list-with-size")
        );
        assert_eq!(answered.state, ArtifactState::ProviderSynced);
    }

    /// The same answer rule as the append: a record concluded meanwhile
    /// keeps what it has, and no change leaves the record as it was.
    #[test]
    fn a_failed_re_read_never_overwrites_a_concluded_record() {
        let concluded = pending_record(ProviderState::Failed);
        let id = concluded.publication_id;

        let answered = recorded_record(&Unreadable, &id, concluded.clone(), Some(&synced()));
        assert_eq!(answered, concluded);

        let open = pending_record(ProviderState::Unavailable);
        let answered = recorded_record(&Unreadable, &id, open.clone(), None);
        assert_eq!(answered, open);
    }

    /// A store that only records the bound it was opened with.
    struct BoundProbe {
        bound: std::cell::Cell<Option<u64>>,
    }

    impl omnifrons_app::blob_store::BlobStorePort for BoundProbe {
        fn capabilities(&self) -> omnifrons_app::blob_store::ProviderCapabilities {
            unreachable!("not used")
        }

        fn stage(
            &self,
            _: &PublicationIdentity,
        ) -> Result<Box<dyn omnifrons_app::blob_store::StagedObject + '_>, BlobStoreError> {
            unreachable!("not used")
        }

        fn open_published(
            &self,
            _: &ProviderLocator,
        ) -> Result<Box<dyn std::io::Read + '_>, BlobStoreError> {
            Err(BlobStoreError::Unavailable)
        }

        fn open_published_within(
            &self,
            _: &ProviderLocator,
            max_size: u64,
        ) -> Result<Box<dyn std::io::Read + '_>, BlobStoreError> {
            self.bound.set(Some(max_size));
            Err(BlobStoreError::Refused)
        }

        fn discard(&self, _: &ProviderLocator) -> Result<(), BlobStoreError> {
            unreachable!("not used")
        }

        fn upload(&self, _: &ProviderLocator) -> Result<(), BlobStoreError> {
            unreachable!("not used")
        }

        fn confirm(
            &self,
            _: &ProviderLocator,
        ) -> Result<Option<omnifrons_app::blob_store::ProviderConfirmation>, BlobStoreError>
        {
            unreachable!("not used")
        }
    }

    /// The size bound a hydration passes reaches the inner store through
    /// the recording wrapper, and its refusal is remembered for the wire
    /// mapping.
    #[test]
    fn the_recording_wrapper_forwards_the_size_bound() {
        use omnifrons_app::blob_store::BlobStorePort as _;
        let probe = BoundProbe {
            bound: std::cell::Cell::new(None),
        };
        let recording = super::Recording {
            inner: &probe,
            last_open_error: std::cell::Cell::new(None),
        };

        let result = recording.open_published_within(&ProviderLocator::new("l".to_string()), 42);

        assert!(matches!(result, Err(BlobStoreError::Refused)));
        assert_eq!(probe.bound.get(), Some(42), "the bound reached the store");
        assert_eq!(
            recording.last_open_error.get(),
            Some(BlobStoreError::Refused)
        );
    }

    /// No supervised process is running.
    struct Idle;

    impl super::RunActivity for Idle {
        fn any_running(&self) -> bool {
            false
        }
    }

    /// #280, S3d: a retry on a device that never held the verified bytes
    /// (its journal says nothing) finds the copy missing here and at the
    /// remote. That is "another device has not uploaded yet", not a broken
    /// locator: the answer is the device-local refusal, and the shared
    /// record is left exactly as it was (never `failed`/`locator-broken`).
    #[test]
    fn a_retry_on_a_device_that_never_held_the_copy_is_a_local_refusal() {
        use omnifrons_app::content_hasher::ContentHasher as _;
        let project = TempDir::new("held-here-project");
        let device = TempDir::new("held-here-device");
        let workspace = omnifrons_app::WorkspaceRoot::new(project.path()).expect("workspace");
        let publication = crate::publication_state::PublicationState::under(device.path());
        let binary = fake_proton_drive();
        let approved = std::fs::File::open(&binary)
            .and_then(|mut file| omnifrons_adapters::Sha2Hasher::new().digest_reader(&mut file))
            .expect("the binary hashes")
            .0;
        let choice = ProviderChoice::Proton { binary, approved };

        // A record another device registered and left pending: its locator
        // names this adapter and asset root, and nothing is on this device.
        let mut record = pending_record(ProviderState::Pending);
        let id = record.publication_id;
        record.provider.locator = Some(ProviderLocator::new(format!(
            "local-dir:root-1/{}",
            id.to_hex()
        )));
        let mut catalog = omnifrons_adapters::JsonlCatalogStore::open(&workspace).expect("catalog");
        catalog.register(record.clone()).expect("registered");
        let catalog_file = project
            .path()
            .join(omnifrons_adapters::JsonlCatalogStore::FILE_PATH);
        let before = std::fs::read(&catalog_file).expect("the catalog bytes");

        let error = super::retry_upload(&workspace, &publication, &Idle, &choice, &id.to_hex())
            .expect_err("the retry is refused on this device");

        assert_eq!(error.code, ShellErrorCode::ProviderObjectMissing);
        assert!(
            error
                .message
                .contains("retry on the device that published it"),
            "{}",
            error.message
        );
        assert_eq!(
            std::fs::read(&catalog_file).expect("the catalog bytes"),
            before,
            "the shared record is unchanged"
        );
        let stored = omnifrons_adapters::JsonlCatalogStore::open(&workspace)
            .expect("catalog")
            .find(&id)
            .expect("read")
            .expect("the record");
        assert_eq!(stored.provider.state, ProviderState::Pending);
        assert_ne!(
            stored.provider.reason.as_deref(),
            Some("locator-broken"),
            "never marked broken from a device that never held the copy"
        );
        // The fake must have run (its call log exists and shows the remote
        // lookup), so "no upload" below is an observation, not a log that
        // was never written.
        let calls = std::fs::read_to_string(
            device
                .path()
                .join("work-area/proton-drive-cache/fake/calls.jsonl"),
        )
        .expect("the fake's call log: the retry consulted the remote");
        assert!(
            calls.contains("\"list\""),
            "the retry looked the object up at the remote: {calls}"
        );
        assert!(
            !calls.contains("\"upload\""),
            "nothing was uploaded: {calls}"
        );
    }
}
