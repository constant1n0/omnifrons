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

use std::cell::Cell;
use std::path::Path;

use omnifrons_adapters::{
    JsonlCatalogStore, LocalDirBlobStore, ProtonDriveCliBlobStore, Sha2Hasher,
};
use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, DeviceAssetPath, ProviderCapabilities, StagedObject,
};
use omnifrons_app::catalog_store::CatalogStore as _;
use omnifrons_app::hydration::{HydrationError, HydrationPorts, hydrate};
use omnifrons_app::publication::{RetryError, RetryPorts, retry_provider_upload};
use omnifrons_app::work_area::WorkAreaRoot;
use omnifrons_app::{ExecutableProber as _, WorkspaceRoot};
use omnifrons_domain::publication::{
    Availability, ProviderLocator, ProviderState, PublicationIdentity,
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
    RunActivity, availability_of, invalid, open_provider, provider_stale, refused,
    remembered_copies, run_active,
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

/// This device's observations for the availability of one publication.
fn availability_for(
    publication: &PublicationState,
    workspace: &WorkspaceRoot,
    id: &PublicationIdentity,
    provider_state: ProviderState,
) -> Result<AvailabilityTag, ShellError> {
    use omnifrons_app::publication_journal::PublicationJournal as _;
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let journal = omnifrons_adapters::JsonlPublicationJournal::open(&work_area)?;
    let entries = journal.replay()?;
    Ok(availability_of(
        &entries,
        id,
        Some(provider_state),
        &remembered_copies(publication),
    ))
}

/// Re-run the provider upload for one registered publication (HAP-001-R30),
/// an explicit user action. The publication surface lock is held for the
/// whole upload, like a publish.
///
/// # Errors
///
/// `run-active`; `invalid-request` for an id that is malformed or names no
/// registered publication; `provider-not-configured` and
/// `provider-approval-stale` when no approved provider can run; `refused`
/// for a record whose provider state is `synced` or `failed` (or that has
/// no locator): nothing ran; `work-area-invalid`, `destination-invalid` and
/// `catalog-unavailable` as the other publication commands answer them.
pub fn retry_upload(
    workspace: &WorkspaceRoot,
    publication: &PublicationState,
    run_activity: &dyn RunActivity,
    choice: &ProviderChoice,
    publication_id: &str,
) -> Result<PublicationDto, ShellError> {
    let _surface = publication.lock_surface();
    if run_activity.any_running() {
        return Err(run_active());
    }
    let id = PublicationIdentity::from_hex(publication_id)
        .ok_or_else(|| invalid("the publication id is not 64 hex characters"))?;
    require_proton(choice)?;
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let catalog = JsonlCatalogStore::open(workspace)?;
    let record = catalog
        .find(&id)?
        .ok_or_else(|| invalid("no registered publication has that id"))?;
    let provider = open_provider(
        publication,
        workspace,
        &work_area,
        record.asset_root_id(),
        choice,
    )?;
    let outcome = retry_provider_upload(
        &RetryPorts {
            provider: provider.port(),
            catalog: &catalog,
        },
        &id,
        &mut |_| {},
    )
    .map_err(|error| match error {
        RetryError::Unknown => invalid("no registered publication has that id"),
        RetryError::NotRetryable(_) => {
            refused("the provider upload is retried only while it is pending or unavailable")
        }
        RetryError::NoLocator => refused("the record has no provider locator to upload from"),
        RetryError::Catalog(error) => ShellError::from(error),
        RetryError::NotRecorded(_) => ShellError::new(
            ShellErrorCode::CatalogUnavailable,
            "the upload ended, but the catalog could not record its outcome",
        ),
    })?;
    let current = catalog.find(&id)?.unwrap_or(record);
    let availability = availability_for(publication, workspace, &id, current.provider.state)?;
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

/// Bring one synced publication's bytes to this device (HAP-001-R27): an
/// explicit user action. The provider streams the object into a staged copy
/// that becomes visible only after its digest and size verify; this device
/// then remembers the verified copy, so the publication is `local` from
/// then on. The publication surface lock is held for the whole download.
///
/// # Errors
///
/// `invalid-request` for an id that is malformed or names no registered
/// publication; `provider-not-configured` and `provider-approval-stale`
/// when no approved provider can run; `refused` unless the record is
/// `synced` (R27); `provider-unprovisioned`, `provider-unavailable`,
/// `provider-refused`, `provider-object-missing`, `integrity-mismatch`
/// (nothing kept), `destination-invalid`; `observation-unavailable` when
/// the copy verified but this device could not remember it; and the
/// work-area and catalog codes of the other publication commands.
pub fn hydrate_publication(
    workspace: &WorkspaceRoot,
    publication: &PublicationState,
    choice: &ProviderChoice,
    publication_id: &str,
) -> Result<PublicationDto, ShellError> {
    let _surface = publication.lock_surface();
    let id = PublicationIdentity::from_hex(publication_id)
        .ok_or_else(|| invalid("the publication id is not 64 hex characters"))?;
    let ProviderChoice::Proton { binary } = choice else {
        return Err(require_proton(choice).expect_err("only a Proton choice passes"));
    };
    let work_area = WorkAreaRoot::open(&publication.work_area, &[workspace])?;
    let catalog = JsonlCatalogStore::open(workspace)?;
    let record = catalog
        .find(&id)?
        .ok_or_else(|| invalid("no registered publication has that id"))?;
    if record.provider.state != ProviderState::Synced {
        return Err(hydration_failure(HydrationError::NotSynced, None));
    }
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
    );
    let destination = LocalDirBlobStore::open(&device_path, asset_root);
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
    publication.verified_copies.record(&id).map_err(|_| {
        ShellError::new(
            ShellErrorCode::ObservationUnavailable,
            "the copy verified, but this device could not remember it",
        )
    })?;
    Ok(PublicationDto::from_record(&record, AvailabilityTag::Local))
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
                        "omnifrons-adapters",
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
    use super::{approve_provider, hydration_failure, probe_candidate, provider_status_of};
    use crate::executable_state::{CandidateId, ExecutableState};
    use crate::ipc::dto::{ProviderStatusTag, ShellErrorCode};
    use crate::provider_state::{ProviderChoice, ProviderSetup};
    use omnifrons_app::blob_store::BlobStoreError;
    use omnifrons_app::hydration::HydrationError;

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
        let target = dir.join("proton-drive");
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
        ];
        for (error, provider, code) in cases {
            let mapped = hydration_failure(error, provider);
            assert_eq!(mapped.code, code, "{error:?} / {provider:?}");
            assert!(!mapped.message.contains('/'), "{}", mapped.message);
        }
    }
}
