//! The publication transaction (spike slice 5b, HAP-001 § Publication
//! transaction) against the in-memory fakes: the fixed step order, the
//! bytes taken from the held handle (never the path), the recovery entry
//! on an identity mismatch, the published copy re-verified, idempotent
//! retry, registration resumed from the journal after an interruption,
//! the entry removed only after both publication and registration, and the
//! `artifact.state` transitions in order.
//!
//! Only compiled with `--features contract-tests`: the fakes live behind
//! that feature.

#![cfg(feature = "contract-tests")]

use std::ffi::OsString;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::blob_store::{BlobStoreError, BlobStorePort, ProviderConfirmation};
use omnifrons_app::catalog_store::{CatalogStore, CatalogStoreError};
use omnifrons_app::content_hasher::{
    ContentHasher, derive_artifact_approval_id, derive_publication_identity,
};
use omnifrons_app::contract::approval_store::FixedClock;
use omnifrons_app::contract::publication::{
    FakeHasher, InMemoryBlobStore, InMemoryCatalogStore, InMemoryJournal, ScriptedEntryOps,
};
use omnifrons_app::outbox_entry_ops::EntryIdentity;
use omnifrons_app::publication::{
    CandidateSource, CleanupOutcome, ProviderOutcome, PublishError, PublishPorts, Published,
    RetryError, RetryPorts, StateEvent, TransferRefusal, publish, publish_registered, recover,
    recover_registered, retry_provider_upload, settle_provider_step,
    settle_recovered_provider_step, transfer_retained_copy,
};
use omnifrons_app::publication_journal::{JournalError, PublicationJournal};
use omnifrons_app::run_outbox::DirectoryHandle;
use omnifrons_app::work_area::WorkAreaRoot;
use omnifrons_domain::executable::{DeviceLocalUser, Sha256Digest};
use omnifrons_domain::outbox::{ArtifactClass, Attribution, DetectedType, RunId};
use omnifrons_domain::publication::{
    ApprovalSource, ArtifactApproval, ArtifactState, AssetRootId, CatalogRecord, DisplayName,
    JournalEntry, JournalStep, PortableReference, Producer, ProjectIdentity, ProviderState,
    ProviderStateChange, PublicationIdentity, RECORD_VERSION, StepOutcome,
};

/// Open a directory handle for a fixture. Windows refuses a plain
/// `File::open` on a directory: `FILE_FLAG_BACKUP_SEMANTICS` is required.
#[cfg(unix)]
fn open_directory(path: &Path) -> File {
    File::open(path).expect("open the directory")
}

#[cfg(windows)]
fn open_directory(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .expect("open the directory")
}

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-publication-test-{}-{label}-{n}",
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

const PDF: &[u8] = b"%PDF-1.7\nomnifrons fake artifact\n";

/// The fixture: a project with a run subdirectory holding one PDF, a
/// work area beside it, and the ports.
struct Fixture {
    project: TempDir,
    work_base: TempDir,
    work_area: WorkAreaRoot,
    run_dir: PathBuf,
    hasher: FakeHasher,
    provider: InMemoryBlobStore,
    catalog: InMemoryCatalogStore,
    journal: InMemoryJournal,
    clock: FixedClock,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let project = TempDir::new(label);
        let work_base = TempDir::new(&format!("{label}-work"));
        let work_area = WorkAreaRoot::open(&work_base.path().join("wa"), &[&project.workspace()])
            .expect("the work area opens outside the project");
        let run_dir = project.path().join(".omnifrons/outbox/run-1");
        std::fs::create_dir_all(&run_dir).expect("run dir");
        std::fs::write(run_dir.join("report.pdf"), PDF).expect("fixture file");
        Self {
            project,
            work_base,
            work_area,
            run_dir,
            hasher: FakeHasher,
            provider: InMemoryBlobStore::new("fake"),
            catalog: InMemoryCatalogStore::new(),
            journal: InMemoryJournal::new(),
            clock: FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401)),
        }
    }

    fn workspace(&self) -> WorkspaceRoot {
        self.project.workspace()
    }

    /// Open the held handle for `name` in the run subdirectory: the one
    /// handle every fact and every published byte comes from.
    fn source(&self, name: &str) -> CandidateSource {
        let dir = open_directory(&self.run_dir);
        let handle = File::open(self.run_dir.join(name)).expect("open the entry");
        CandidateSource {
            dir: DirectoryHandle::new(dir),
            dir_path: self.run_dir.clone(),
            file_name: OsString::from(name),
            handle,
        }
    }

    fn digest_of(&self, bytes: &[u8]) -> Sha256Digest {
        self.hasher.sha256(bytes)
    }

    /// An explicit per-artifact approval for `name` with `bytes` as the
    /// approved content (HAP-001-R22).
    fn approval(&self, name: &str, bytes: &[u8]) -> ArtifactApproval {
        let project = ProjectIdentity(Sha256Digest([7; 32]));
        let digest = self.digest_of(bytes);
        let publication_id = derive_publication_identity(&self.hasher, &project, &digest);
        let approved_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_399);
        let run_id = RunId::new("run-1").expect("valid");
        ArtifactApproval {
            approval_id: derive_artifact_approval_id(&self.hasher, &publication_id, approved_at),
            publication_id,
            project,
            run_id: Some(run_id.clone()),
            name: format!("run-1/{name}"),
            display_name: DisplayName::sanitize(name),
            digest,
            size: bytes.len() as u64,
            detected_type: DetectedType::Pdf,
            class: ArtifactClass::GeneratedHeavy,
            attribution: Attribution::Run(run_id),
            asset_root_id: AssetRootId::new("main").expect("valid"),
            adapter_id: None,
            executable_approval: None,
            approver: DeviceLocalUser,
            approved_at,
            source: ApprovalSource::Outbox,
        }
    }

    fn ports<'a>(
        &'a mut self,
        entry_ops: &'a ScriptedEntryOps,
        workspaces: &'a [&'a WorkspaceRoot],
    ) -> PublishPorts<'a> {
        PublishPorts {
            hasher: &self.hasher,
            provider: &self.provider,
            catalog: &mut self.catalog,
            journal: &mut self.journal,
            entry_ops,
            clock: &self.clock,
            work_area: &self.work_area,
            workspaces,
        }
    }

    fn steps(&self) -> Vec<(JournalStep, StepOutcome)> {
        self.journal
            .replay()
            .expect("in-memory replay")
            .into_iter()
            .filter_map(|entry| match entry {
                JournalEntry::Step(step) => Some((step.step, step.outcome)),
                JournalEntry::Approved(_) => None,
            })
            .collect()
    }
}

fn states(events: &[StateEvent]) -> Vec<ArtifactState> {
    events.iter().map(|event| event.state).collect()
}

/// The happy path: approved bytes copied from the held handle into the
/// provider, re-verified, registered, the reference issued only then, the
/// entry removed only after both, and the transitions in HAP-001's order.
#[test]
fn a_publication_copies_verifies_registers_and_removes_the_entry_in_order() {
    let mut fixture = Fixture::new("happy");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();

    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect("the publication succeeds");

    assert_eq!(published.state, ArtifactState::Registered);
    let record = &published.record;
    assert_eq!(record.publication_id, approval.publication_id);
    assert_eq!(
        record.catalog_id.to_string(),
        format!("main/{}", approval.publication_id)
    );
    assert_eq!(record.digest, approval.digest);
    assert_eq!(record.size, PDF.len() as u64);
    assert_eq!(record.class, ArtifactClass::GeneratedHeavy);
    assert_eq!(record.detected_type, DetectedType::Pdf);
    assert_eq!(record.names, vec![DisplayName::sanitize("report.pdf")]);
    assert_eq!(record.provider.adapter_id, "fake");
    assert_eq!(record.provider.state, ProviderState::Pending);
    assert_eq!(record.record_version, RECORD_VERSION);
    assert_eq!(
        record.provenance.producer,
        Producer::Run {
            run_id: RunId::new("run-1").expect("valid"),
            adapter_id: None,
            executable_approval: None,
        }
    );
    assert_eq!(
        record
            .provenance
            .transitions
            .iter()
            .map(|transition| transition.state)
            .collect::<Vec<_>>(),
        vec![ArtifactState::PublishedLocal, ArtifactState::Registered]
    );
    assert_eq!(
        published.reference,
        Some(PortableReference::new(record.catalog_id.clone()))
    );
    assert_eq!(published.cleanup, CleanupOutcome::Removed);

    // The provider holds exactly the approved bytes, once.
    assert_eq!(fixture.provider.stage_count(), 1);
    let locator = record
        .provider
        .locator
        .clone()
        .expect("a locator once placed");
    let mut copy = Vec::new();
    fixture
        .provider
        .open_published(&locator)
        .expect("the copy exists")
        .read_to_end(&mut copy)
        .expect("read");
    assert_eq!(copy, PDF);

    // The Catalog holds one record; the entry is gone from the outbox.
    assert_eq!(fixture.catalog.list().expect("list").len(), 1);
    assert_eq!(entry_ops.unlinked(), vec![OsString::from("report.pdf")]);

    // HAP-001-R29: one journal entry per step, in order.
    assert_eq!(
        fixture.steps(),
        vec![
            (JournalStep::PublishedLocal, StepOutcome::Ok),
            (JournalStep::Registered, StepOutcome::Ok),
            (JournalStep::ProviderUpload, StepOutcome::Deferred),
            (JournalStep::Cleanup, StepOutcome::Ok),
        ]
    );

    // HAP-001-R35: `artifact.state` on every transition, in order.
    assert_eq!(
        states(&events),
        vec![ArtifactState::PublishedLocal, ArtifactState::Registered]
    );
    assert_eq!(events[0].provider_state, None);
    assert_eq!(events[1].provider_state, Some(ProviderState::Pending));
    assert!(
        events
            .iter()
            .all(|event| event.publication_id == approval.publication_id)
    );
}

/// HAP-001-R17: the published bytes come from the held handle. With the
/// identity check unverifiable (the Windows residual, scripted here), a
/// file swapped at the path after approval changes nothing: the copy still
/// equals the approved digest, because the path is never re-read.
#[test]
fn the_copy_comes_from_the_held_handle_even_when_the_path_was_swapped() {
    let mut fixture = Fixture::new("swap-unverifiable");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    // Swap: a different file now sits at the path the handle was opened at.
    // The original is renamed away rather than deleted: Windows keeps a
    // deleted-but-open name pending and refuses a new file there.
    std::fs::rename(
        fixture.run_dir.join("report.pdf"),
        fixture.run_dir.join("report.pdf.orig"),
    )
    .expect("rename the original away");
    std::fs::write(
        fixture.run_dir.join("report.pdf"),
        b"%PDF-1.7\nsomething else\n",
    )
    .expect("swap in");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::Unverifiable);
    let workspace = fixture.workspace();

    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("the publication succeeds from the handle");

    assert_eq!(published.record.digest, approval.digest);
    let locator = published.record.provider.locator.expect("placed");
    let mut copy = Vec::new();
    fixture
        .provider
        .open_published(&locator)
        .expect("copy")
        .read_to_end(&mut copy)
        .expect("read");
    assert_eq!(copy, PDF, "the approved bytes, never the swapped file's");
    // Without an identity check the entry is never unlinked: cleanup is
    // deferred and says why.
    assert_eq!(
        published.cleanup,
        CleanupOutcome::Deferred("identity-check-unavailable".to_string())
    );
    assert!(entry_ops.unlinked().is_empty());
}

/// HAP-001-R18: when the path no longer names the handle's file at
/// publish time, the outcome is `outbox-escape`, nothing is published, and
/// the held handle's bytes survive as a recovery entry in the work area,
/// named by their digest.
#[test]
fn a_path_that_no_longer_names_the_handle_is_outbox_escape_with_a_recovery_entry() {
    let mut fixture = Fixture::new("escape");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::DifferentFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("an identity mismatch ends the transaction");

    let recovery = match error {
        PublishError::OutboxEscape { recovery } => recovery.expect("a recovery entry was written"),
        other => panic!("expected outbox-escape, got {other:?}"),
    };
    assert_eq!(recovery, approval.digest);
    let recovered = fixture.work_area.recovery_dir().join(recovery.to_hex());
    assert_eq!(std::fs::read(&recovered).expect("recovery entry"), PDF);
    assert_eq!(fixture.provider.stage_count(), 0, "nothing was published");
    assert!(fixture.catalog.list().expect("list").is_empty());
    assert!(entry_ops.unlinked().is_empty());
    assert_eq!(states(&events), vec![ArtifactState::OutboxEscape]);
    assert_eq!(
        fixture.steps(),
        vec![(JournalStep::OutboxEscape, StepOutcome::Failed)]
    );
}

/// A recovery entry is owner-only on unix (the work area's discipline).
#[cfg(unix)]
#[test]
fn a_recovery_entry_is_owner_only_on_unix() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut fixture = Fixture::new("escape-mode");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::Missing);
    let workspace = fixture.workspace();
    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("missing at the path");
    let PublishError::OutboxEscape {
        recovery: Some(digest),
    } = error
    else {
        panic!("expected outbox-escape with a recovery entry, got {error:?}");
    };
    let mode = std::fs::metadata(fixture.work_area.recovery_dir().join(digest.to_hex()))
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

/// HAP-001-R21: the published copy is re-read and its digest compared;
/// a copy the provider corrupted renders `integrity-mismatch`, the copy is
/// discarded, no record is written, and the entry is preserved.
#[test]
fn a_corrupted_published_copy_is_integrity_mismatch_and_discarded() {
    let mut fixture = Fixture::new("corrupt");
    fixture.provider.corrupt_next_commit();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("a corrupt copy ends the transaction");

    assert!(
        matches!(error, PublishError::IntegrityMismatch { .. }),
        "got {error:?}"
    );
    assert_eq!(
        fixture.provider.discarded().len(),
        1,
        "the copy is discarded"
    );
    assert!(
        fixture.provider.objects().is_empty(),
        "nothing remains in the provider"
    );
    assert!(
        fixture.catalog.list().expect("list").is_empty(),
        "no record"
    );
    assert!(entry_ops.unlinked().is_empty(), "the entry is preserved");
    assert!(fixture.run_dir.join("report.pdf").is_file());
    assert_eq!(states(&events), vec![ArtifactState::IntegrityMismatch]);
    assert_eq!(
        fixture.steps(),
        vec![(JournalStep::IntegrityMismatch, StepOutcome::Failed)]
    );
}

/// The digest is re-verified on the bytes leaving the held handle: a file
/// rewritten in place after approval (same inode, new content) renders
/// `integrity-mismatch` before anything is committed.
#[test]
fn a_source_rewritten_in_place_after_approval_is_integrity_mismatch() {
    let mut fixture = Fixture::new("rewritten");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    {
        // Rewrite in place through a second handle: the inode is the same,
        // the bytes are not.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(fixture.run_dir.join("report.pdf"))
            .expect("reopen for writing");
        file.write_all(b"%PDF-1.7\nrewritten\n").expect("rewrite");
    }
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("the rewritten source ends the transaction");

    assert!(
        matches!(error, PublishError::IntegrityMismatch { .. }),
        "got {error:?}"
    );
    assert_eq!(
        fixture.provider.aborted(),
        1,
        "the staged copy is aborted, never committed"
    );
    assert!(fixture.provider.objects().is_empty());
    assert!(fixture.catalog.list().expect("list").is_empty());
}

/// HAP-001-R23: a second request for the same publication identity is
/// `duplicate-publication`: the existing record is acknowledged, the new
/// display name becomes an alias, and neither a second copy nor a second
/// record is written.
#[test]
fn a_repeated_publication_is_duplicate_publication_with_an_alias_and_no_second_copy() {
    let mut fixture = Fixture::new("duplicate");
    let approval = fixture.approval("report.pdf", PDF);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let source = fixture.source("report.pdf");
    publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("first publication");

    // The same bytes again under another name (a second run, say).
    std::fs::write(fixture.run_dir.join("report-copy.pdf"), PDF).expect("second file");
    let mut again = fixture.approval("report-copy.pdf", PDF);
    again.approved_at += Duration::from_secs(1);
    again.approval_id =
        derive_artifact_approval_id(&fixture.hasher, &again.publication_id, again.approved_at);
    let source = fixture.source("report-copy.pdf");
    let mut events = Vec::new();
    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &again,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("a duplicate ends the transaction with nothing new published");

    let existing = match error {
        PublishError::DuplicatePublication { existing } => existing,
        other => panic!("expected duplicate-publication, got {other:?}"),
    };
    assert_eq!(existing.publication_id, approval.publication_id);
    assert_eq!(fixture.provider.stage_count(), 1, "no second copy");
    let records = fixture.catalog.list().expect("list");
    assert_eq!(records.len(), 1, "no second record");
    assert_eq!(
        records[0].names,
        vec![
            DisplayName::sanitize("report.pdf"),
            DisplayName::sanitize("report-copy.pdf")
        ],
        "the new display name is an alias"
    );
    assert_eq!(states(&events), vec![ArtifactState::DuplicatePublication]);
    assert_eq!(events[0].provider_state, Some(ProviderState::Pending));
    assert_eq!(
        entry_ops.unlinked(),
        vec![OsString::from("report.pdf")],
        "the duplicate's entry is not removed by this slice"
    );
}

/// HAP-001-R29: a failure between `published-local` and registration
/// leaves `registration-pending` with no reference; `recover` replays the
/// journal and registers from the record it carries -- one copy, one
/// record, no second publish.
#[test]
fn registration_resumes_from_the_journal_after_a_failure_with_no_second_copy() {
    let mut fixture = Fixture::new("resume");
    fixture.catalog.fail_next_register();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();

    let pending = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect("a registration failure is a recoverable state, not an error");
    assert_eq!(pending.state, ArtifactState::RegistrationPending);
    assert_eq!(pending.reference, None, "no reference before registration");
    assert_eq!(
        pending.cleanup,
        CleanupOutcome::Deferred("registration-pending".to_string()),
        "the entry stays until both steps are verified (HAP-001-R28)"
    );
    assert!(entry_ops.unlinked().is_empty());
    assert_eq!(
        states(&events),
        vec![
            ArtifactState::PublishedLocal,
            ArtifactState::RegistrationPending
        ]
    );
    assert_eq!(
        fixture.steps(),
        vec![
            (JournalStep::PublishedLocal, StepOutcome::Ok),
            (JournalStep::RegistrationPending, StepOutcome::Failed),
        ]
    );

    // "Restart": replay the journal and resume.
    let mut recovered_events = Vec::new();
    let recovered = recover(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval.project,
        &mut |event| recovered_events.push(event),
    )
    .expect("recovery runs");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, ArtifactState::Registered);
    assert!(recovered[0].reference.is_some());
    assert_eq!(
        recovered[0].cleanup,
        CleanupOutcome::Deferred("no-handle-after-restart".to_string())
    );
    assert_eq!(fixture.provider.stage_count(), 1, "no second copy");
    assert_eq!(
        fixture.catalog.list().expect("list").len(),
        1,
        "exactly one record"
    );
    assert_eq!(states(&recovered_events), vec![ArtifactState::Registered]);

    // A second recovery finds nothing left to resume.
    let again = recover(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval.project,
        &mut |_| {},
    )
    .expect("recovery runs");
    assert!(again.is_empty(), "a completed step is never repeated");
}

/// `recover` resumes only the active project's publications: another
/// project's pending registration is left alone.
#[test]
fn recovery_leaves_another_projects_pending_publication_alone() {
    let mut fixture = Fixture::new("resume-other");
    fixture.catalog.fail_next_register();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("pending");
    let other = ProjectIdentity(Sha256Digest([0xee; 32]));
    let recovered = recover(
        fixture.ports(&entry_ops, &[&workspace]),
        &other,
        &mut |_| {},
    )
    .expect("recovery runs");
    assert!(recovered.is_empty());
    assert!(fixture.catalog.list().expect("list").is_empty());
}

/// HAP-001-R28: the entry is removed only after publication *and*
/// registration are verified, and only while the path still names the
/// handle's file: an entry swapped after registration is left in place
/// and the deferral is journaled, never silent.
#[test]
fn cleanup_is_deferred_when_the_entry_changed_after_registration() {
    let mut fixture = Fixture::new("cleanup-deferred");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    // Same file at publish time, a different one when cleanup looks.
    let entry_ops =
        ScriptedEntryOps::scripted([EntryIdentity::SameFile, EntryIdentity::DifferentFile]);
    let workspace = fixture.workspace();

    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("registered");
    assert_eq!(published.state, ArtifactState::Registered);
    assert_eq!(
        published.cleanup,
        CleanupOutcome::Deferred("entry-changed-after-publication".to_string())
    );
    assert!(entry_ops.unlinked().is_empty());
    assert_eq!(
        fixture.steps().last(),
        Some(&(JournalStep::Cleanup, StepOutcome::Deferred))
    );
}

/// HAP-001-R7: the work area is re-checked at every use -- a workspace
/// registered over it makes the publication refuse with
/// `work-area-invalid` before any journal write, and nothing is published.
#[test]
fn a_work_area_inside_a_registered_workspace_refuses_the_publication() {
    let mut fixture = Fixture::new("work-area-invalid");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let over = WorkspaceRoot::new(fixture.work_base.path()).expect("valid workspace");

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace, &over]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("refused");
    assert!(
        matches!(error, PublishError::WorkAreaInvalid),
        "got {error:?}"
    );
    assert_eq!(fixture.provider.stage_count(), 0);
    assert!(
        fixture.journal.replay().expect("replay").is_empty(),
        "nothing journaled"
    );
}

/// HAP-001-R20 at publish time: a handle whose link count rose above one
/// since validation is refused as `outbox-linked`, never
/// `integrity-mismatch`.
#[cfg(unix)] // a hard link fixture; the link count is not read on Windows (disclosed)
#[test]
fn a_hard_link_added_after_approval_is_outbox_linked() {
    let mut fixture = Fixture::new("linked");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    std::fs::hard_link(
        fixture.run_dir.join("report.pdf"),
        fixture.run_dir.join("report-link.pdf"),
    )
    .expect("hard link");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();
    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("refused");
    assert!(
        matches!(error, PublishError::OutboxLinked { link_count: 2 }),
        "got {error:?}"
    );
    assert_eq!(fixture.provider.stage_count(), 0);
    assert_eq!(states(&events), vec![ArtifactState::OutboxLinked]);
}

/// R3-002: a registration that fails leaves no `registered` transition on
/// the returned record -- the record says `registration-pending` and its
/// provenance ends at `published-local`.
#[test]
fn a_failed_registration_leaves_no_registered_transition_on_the_record() {
    let mut fixture = Fixture::new("pending-record");
    fixture.catalog.fail_next_register();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let pending = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("a recoverable state");
    assert_eq!(pending.state, ArtifactState::RegistrationPending);
    assert_eq!(pending.record.state, ArtifactState::RegistrationPending);
    assert_eq!(
        pending
            .record
            .provenance
            .transitions
            .iter()
            .map(|transition| transition.state)
            .collect::<Vec<_>>(),
        vec![ArtifactState::PublishedLocal],
        "no transition to a state that was never reached"
    );
}

/// R3-003: the crash window between `commit` and the `published-local`
/// journal line. The copy exists, nothing is journaled, and a retry with a
/// fresh handle stages the same identity again -- the store replaces the
/// copy, so one object and one record result, never two.
#[test]
fn a_crash_between_commit_and_the_journal_line_is_recovered_by_a_retry_with_one_copy() {
    let mut fixture = Fixture::new("crash-after-commit");
    fixture.journal.fail_next_append();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("the journal write after the commit failed");
    assert!(
        matches!(error, PublishError::Journal(JournalError::WriteFailed)),
        "got {error:?}"
    );
    assert_eq!(fixture.provider.stage_count(), 1);
    assert_eq!(
        fixture.provider.objects().len(),
        1,
        "the copy was committed before the journal line"
    );
    assert!(fixture.catalog.list().expect("list").is_empty());
    assert!(
        fixture.journal.replay().expect("replay").is_empty(),
        "nothing journaled: the resume point is the start"
    );

    let retry_source = fixture.source("report.pdf");
    let retried = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        retry_source,
        &mut |_| {},
    )
    .expect("the retry registers");
    assert_eq!(retried.state, ArtifactState::Registered);
    assert_eq!(
        fixture.provider.stage_count(),
        2,
        "the same identity is staged again"
    );
    assert_eq!(
        fixture.provider.objects().len(),
        1,
        "the re-staged copy replaced the orphan: one object"
    );
    assert_eq!(fixture.catalog.list().expect("list").len(), 1, "one record");
}

/// R3-007: a held handle that is not a regular file -- a directory here --
/// is refused as `outbox-escape` before any byte moves, with no recovery
/// entry (there are no regular bytes to preserve).
#[test]
fn a_held_handle_that_is_not_a_regular_file_is_outbox_escape_with_nothing_staged() {
    let mut fixture = Fixture::new("not-regular");
    let approval = fixture.approval("report.pdf", PDF);
    let mut source = fixture.source("report.pdf");
    source.handle = open_directory(&fixture.run_dir);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();
    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("refused");
    assert!(
        matches!(error, PublishError::OutboxEscape { recovery: None }),
        "got {error:?}"
    );
    assert_eq!(fixture.provider.stage_count(), 0);
    assert_eq!(states(&events), vec![ArtifactState::OutboxEscape]);
    assert_eq!(
        fixture.steps(),
        vec![(JournalStep::OutboxEscape, StepOutcome::Failed)]
    );
    assert!(
        std::fs::read_dir(fixture.work_area.recovery_dir())
            .expect("list")
            .next()
            .is_none(),
        "no recovery entry"
    );
}

/// Spike slice 5c (HAP-001-R11, R36): an approval made from the
/// whole-outbox inventory -- no listing run -- publishes with
/// `producer: unattributed`; the run subdirectory the entry was found
/// under, when there was one, rides the record as a location fact only,
/// and an outbox-root entry was found under none.
#[test]
fn an_unattributed_approval_records_the_location_fact_and_no_provenance() {
    const DROPPED: &[u8] = b"%PDF-1.7\ndropped at the root\n";
    let mut fixture = Fixture::new("unattributed");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();

    // Under a run subdirectory no remembered run's inventory covers: the
    // location fact is the run id the outbox-relative name carries.
    let mut under_run = fixture.approval("report.pdf", PDF);
    under_run.run_id = None;
    under_run.attribution = Attribution::Unattributed;
    let source = fixture.source("report.pdf");
    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &under_run,
        source,
        &mut |_| {},
    )
    .expect("registered");
    assert_eq!(
        published.record.provenance.producer,
        Producer::Unattributed {
            found_under: Some(RunId::new("run-1").expect("valid")),
        }
    );

    // At the outbox root: found under no run at all.
    let outbox_dir = fixture.project.path().join(".omnifrons/outbox");
    std::fs::write(outbox_dir.join("dropped.pdf"), DROPPED).expect("root entry");
    let mut root = fixture.approval("dropped.pdf", DROPPED);
    root.run_id = None;
    root.name = "dropped.pdf".to_string();
    root.attribution = Attribution::Unattributed;
    let source = CandidateSource {
        dir: DirectoryHandle::new(open_directory(&outbox_dir)),
        dir_path: outbox_dir.clone(),
        file_name: OsString::from("dropped.pdf"),
        handle: File::open(outbox_dir.join("dropped.pdf")).expect("open the entry"),
    };
    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &root,
        source,
        &mut |_| {},
    )
    .expect("registered");
    assert_eq!(
        published.record.provenance.producer,
        Producer::Unattributed { found_under: None }
    );
}

/// HAP-001-R18, R28: a recovery entry is the preserved copy of what was
/// digested and approved. Publishing it registers those bytes and leaves
/// the entry exactly where it is -- this contract defines no deletion path
/// for one, and HAP-001-R39 makes MRP-001's tombstone the only way a
/// registered artifact goes away. Without this the transaction's step 10
/// would unlink the recovery entry the way it unlinks an outbox entry, and
/// the one copy of an `outbox-escape`'s bytes would be gone (spike slice
/// 5e).
///
/// **The bytes here sit in the fixture's outbox, not in a work area's
/// `recovery/`**, and the name says so: what the transaction branches on
/// is `ApprovalSource`, not where the file is, and this is the test of
/// that branch. The real recovery layout -- a digest-named entry under
/// the work area, re-opened through the recovery directory's own handle
/// -- is built and published by the shell's
/// `publishing_a_recovery_approval_registers_it_and_keeps_the_entry`.
#[test]
fn an_approval_sourced_from_recovery_is_published_without_removing_its_entry() {
    let mut fixture = Fixture::new("recovery-retained");
    let mut approval = fixture.approval("report.pdf", PDF);
    approval.run_id = None;
    approval.attribution = Attribution::Unattributed;
    approval.source = ApprovalSource::Recovery {
        recovered_from: omnifrons_domain::publication::PublicationIdentity(Sha256Digest(
            [0x99; 32],
        )),
    };
    let source = fixture.source("report.pdf");
    let entry_path = source.dir_path.join(&source.file_name);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();

    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("the publication succeeds");

    assert_eq!(published.state, ArtifactState::Registered);
    assert_eq!(
        published.cleanup,
        CleanupOutcome::Deferred("recovery-entry-retained".to_string()),
        "the entry is kept, and the journal says why",
    );
    assert!(
        entry_path.exists(),
        "the recovery entry is still there after a successful publication",
    );
    assert_eq!(
        fixture.steps().last().copied(),
        Some((JournalStep::Cleanup, StepOutcome::Deferred)),
        "and the deferral is journaled, never silent",
    );
}

// ---------------------------------------------------------------------
// Step 9 (HAP-001-R25, R30, R31, R37): the explicit provider upload and
// its confirmation, the over-limit refusal, and the explicit retry.
// ---------------------------------------------------------------------

/// Publish `report.pdf` through the fixture and return what the
/// transaction returned and the events it emitted.
fn publish_report(fixture: &mut Fixture) -> (Published, Vec<StateEvent>) {
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();
    let published = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect("the publication succeeds");
    (published, events)
}

/// The steps a registered publication journals: step 9 adds
/// `provider-upload` between registration and cleanup, with `upload` as
/// its outcome.
fn registered_steps(upload: StepOutcome) -> Vec<(JournalStep, StepOutcome)> {
    vec![
        (JournalStep::PublishedLocal, StepOutcome::Ok),
        (JournalStep::Registered, StepOutcome::Ok),
        (JournalStep::ProviderUpload, upload),
        (JournalStep::Cleanup, StepOutcome::Ok),
    ]
}

/// HAP-001-R25: the declared confirmation, and only it, gives
/// `provider-synced`; upload ran first, then confirm, once each.
#[test]
fn a_declared_confirmation_gives_provider_synced() {
    let mut fixture = Fixture::new("step9-synced");
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(
        published.provider,
        Some(ProviderOutcome::Synced {
            kind: "listing-size".to_string()
        })
    );
    assert_eq!(published.state, ArtifactState::ProviderSynced);
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(fixture.provider.upload_count(), 1);
    assert_eq!(fixture.provider.confirm_count(), 1);
    assert_eq!(
        states(&events),
        vec![
            ArtifactState::PublishedLocal,
            ArtifactState::Registered,
            ArtifactState::ProviderSynced
        ]
    );
    assert_eq!(events[2].provider_state, Some(ProviderState::Synced));
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Ok));
}

/// An upload that succeeded is never a confirmation: no observation means
/// `pending` with the declared reason, and nothing new is emitted. This is
/// also the local-directory path, unchanged.
#[test]
fn no_confirmation_leaves_the_record_pending_with_the_declared_reason() {
    let mut fixture = Fixture::new("step9-pending");

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(
        published.provider,
        Some(ProviderOutcome::Pending {
            reason: "no remote".to_string()
        })
    );
    assert_eq!(published.record.provider.state, ProviderState::Pending);
    assert_eq!(
        published.record.provider.reason.as_deref(),
        Some("no remote")
    );
    assert_eq!(fixture.provider.upload_count(), 1);
    assert_eq!(fixture.provider.confirm_count(), 1);
    assert_eq!(
        states(&events),
        vec![ArtifactState::PublishedLocal, ArtifactState::Registered]
    );
    assert_eq!(events[1].provider_state, Some(ProviderState::Pending));
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Deferred));
}

/// HAP-001-R30: an unreachable provider never blocks the local copy or the
/// record; the outcome is `unavailable`, with no automatic retry.
#[test]
fn an_unavailable_provider_renders_unavailable_and_is_not_retried() {
    let mut fixture = Fixture::new("step9-unavailable");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unavailable));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Unavailable));
    assert_eq!(
        published
            .provider
            .as_ref()
            .and_then(ProviderOutcome::reason),
        Some("provider-unavailable")
    );
    assert_eq!(published.state, ArtifactState::Registered);
    assert!(published.reference.is_some());
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(fixture.provider.upload_count(), 1, "no automatic retry");
    assert_eq!(fixture.provider.confirm_count(), 0);
    assert_eq!(fixture.catalog.list().expect("list").len(), 1);
    assert_eq!(
        states(&events),
        vec![
            ArtifactState::PublishedLocal,
            ArtifactState::Registered,
            ArtifactState::Registered
        ]
    );
    assert_eq!(events[2].provider_state, Some(ProviderState::Unavailable));
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Failed));
}

/// A failed confirmation observation is the same retryable condition.
#[test]
fn an_unavailable_confirmation_renders_unavailable() {
    let mut fixture = Fixture::new("step9-confirm-unavailable");
    fixture
        .provider
        .script_confirm(Err(BlobStoreError::Unavailable));

    let (published, _) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Unavailable));
    assert_eq!(fixture.provider.upload_count(), 1);
    assert_eq!(fixture.provider.confirm_count(), 1);
}

/// HAP-001-R37: an absent session renders `unprovisioned-secret` and
/// blocks the upload only; the local copy and the record stand.
#[test]
fn an_absent_session_renders_unprovisioned_and_blocks_only_the_upload() {
    let mut fixture = Fixture::new("step9-unprovisioned");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unprovisioned));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Unprovisioned));
    assert_eq!(
        published
            .provider
            .as_ref()
            .and_then(ProviderOutcome::reason),
        Some("unprovisioned-secret")
    );
    assert_eq!(
        published
            .provider
            .as_ref()
            .map(ProviderOutcome::provider_state),
        Some(ProviderState::Pending)
    );
    assert_eq!(published.state, ArtifactState::Registered);
    assert!(published.reference.is_some());
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(fixture.catalog.list().expect("list").len(), 1);
    assert_eq!(fixture.provider.confirm_count(), 0);
    assert_eq!(states(&events).last(), Some(&ArtifactState::Registered));
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Deferred));
}

/// #280: a provider binary that changed since its approval renders
/// `provider-unapproved`. Like an absent session it blocks only the upload
/// and waits on the user (`pending`, the step `deferred`), so a retry after
/// the binary is approved again can still upload it. The Catalog keeps the
/// reason the renderer turns into its advice.
#[test]
fn a_changed_provider_binary_renders_unapproved_and_blocks_only_the_upload() {
    let mut fixture = Fixture::new("step9-unapproved");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unapproved));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Unapproved));
    assert_eq!(
        published
            .provider
            .as_ref()
            .and_then(ProviderOutcome::reason),
        Some("provider-unapproved")
    );
    assert_eq!(published.state, ArtifactState::Registered);
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(fixture.provider.confirm_count(), 0);
    let last = events.last().expect("a state event");
    assert_eq!(last.provider_state, Some(ProviderState::Pending));
    assert_eq!(last.provider_reason.as_deref(), Some("provider-unapproved"));
    let record = fixture
        .catalog
        .find(&published.record.publication_id)
        .expect("find")
        .expect("the record");
    assert_eq!(record.provider.state, ProviderState::Pending);
    assert_eq!(
        record.provider.reason.as_deref(),
        Some("provider-unapproved")
    );
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Deferred));
}

/// HAP-001-R30: `failed` only for a non-retryable refusal.
#[test]
fn a_refusal_renders_provider_failed() {
    let mut fixture = Fixture::new("step9-refused");
    fixture.provider.script_upload(Err(BlobStoreError::Refused));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Failed));
    assert_eq!(published.state, ArtifactState::Registered);
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(fixture.provider.confirm_count(), 0);
    assert_eq!(
        events.last().and_then(|event| event.provider_state),
        Some(ProviderState::Failed)
    );
    assert_eq!(fixture.steps(), registered_steps(StepOutcome::Failed));
}

/// HAP-001-R31: over the adapter's declared object limit is refused before
/// any byte is copied: nothing staged, nothing registered, the entry kept,
/// the refusal journaled with its reason.
#[test]
fn an_entry_over_the_object_limit_is_refused_before_any_byte_is_copied() {
    let mut fixture = Fixture::new("over-limit");
    let limit = PDF.len() as u64 - 1;
    fixture.provider.set_object_limit(limit);
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut events = Vec::new();

    let error = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect_err("over the limit");

    assert_eq!(
        error,
        PublishError::OverLimit {
            limit,
            size: PDF.len() as u64
        }
    );
    assert_eq!(fixture.provider.stage_count(), 0);
    assert!(fixture.provider.objects().is_empty());
    assert_eq!(fixture.provider.upload_count(), 0);
    assert!(fixture.catalog.list().expect("list").is_empty());
    assert!(entry_ops.unlinked().is_empty());
    assert_eq!(
        fixture.steps(),
        vec![(JournalStep::Refused, StepOutcome::Failed)]
    );
    let journaled = fixture.journal.replay().expect("replay");
    let JournalEntry::Step(step) = &journaled[0] else {
        panic!("a step entry");
    };
    assert_eq!(step.reason.as_deref(), Some("over-limit"));
    assert_eq!(states(&events), vec![ArtifactState::Refused]);
}

/// The limit is inclusive: an entry exactly at it publishes.
#[test]
fn an_entry_exactly_at_the_object_limit_publishes() {
    let mut fixture = Fixture::new("at-limit");
    fixture.provider.set_object_limit(PDF.len() as u64);

    let (published, _) = publish_report(&mut fixture);

    assert_eq!(published.state, ArtifactState::Registered);
}

/// A registered record whose persisted provider state is `state` (with
/// `reason`), in a fresh Catalog: what an explicit retry reads.
fn catalog_with(
    published: &Published,
    state: ProviderState,
    reason: Option<&str>,
) -> InMemoryCatalogStore {
    let mut record = published.record.clone();
    record.provider.state = state;
    record.provider.reason = reason.map(str::to_string);
    let mut catalog = InMemoryCatalogStore::new();
    catalog.register(record).expect("register");
    catalog
}

/// HAP-001-R30: an explicit retry re-runs upload and confirm for a record
/// that is `pending`, `unavailable`, or the `unprovisioned-secret` pending,
/// and a confirmation then gives `provider-synced`; nothing runs it
/// automatically (the publish made one upload call, the retry one more).
#[test]
fn an_explicit_retry_confirms_a_record_from_each_retryable_state() {
    let cases = [
        (ProviderState::Pending, Some("no remote")),
        (ProviderState::Unavailable, Some("provider-unavailable")),
        (ProviderState::Pending, Some("unprovisioned-secret")),
    ];
    for (state, reason) in cases {
        let mut fixture = Fixture::new("retry");
        let (published, _) = publish_report(&mut fixture);
        assert_eq!(fixture.provider.upload_count(), 1);
        let catalog = catalog_with(&published, state, reason);
        fixture
            .provider
            .script_confirm(Ok(Some(ProviderConfirmation {
                kind: "listing-size".to_string(),
            })));
        let mut events = Vec::new();

        let outcome = retry_provider_upload(
            &RetryPorts {
                held_here: false,
                hasher: &fixture.hasher,
                provider: &fixture.provider,
                catalog: &catalog,
            },
            &published.record.publication_id,
            &mut |event| events.push(event),
        )
        .expect("the retry runs");

        assert_eq!(
            outcome,
            ProviderOutcome::Synced {
                kind: "listing-size".to_string()
            },
            "{state:?} {reason:?}"
        );
        assert_eq!(fixture.provider.upload_count(), 2);
        assert_eq!(fixture.provider.confirm_count(), 2);
        assert_eq!(states(&events), vec![ArtifactState::ProviderSynced]);
        assert_eq!(events[0].provider_state, Some(ProviderState::Synced));
    }
}

/// A retry that fails again reports the new outcome and emits it.
#[test]
fn an_explicit_retry_that_fails_again_reports_the_new_outcome() {
    let mut fixture = Fixture::new("retry-again");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(
        &published,
        ProviderState::Unavailable,
        Some("provider-unavailable"),
    );
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unprovisioned));
    let mut events = Vec::new();

    let outcome = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    )
    .expect("the retry runs");

    assert_eq!(outcome, ProviderOutcome::Unprovisioned);
    assert_eq!(events.len(), 1);
}

/// A `synced` or `failed` record is not retried, an unknown id is
/// reported, and nothing reaches the provider.
#[test]
fn a_retry_refuses_synced_failed_and_unknown_records() {
    let mut fixture = Fixture::new("retry-refused");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let id = published.record.publication_id;
    for state in [ProviderState::Synced, ProviderState::Failed] {
        let catalog = catalog_with(&published, state, None);
        let result = retry_provider_upload(
            &RetryPorts {
                held_here: false,
                hasher: &fixture.hasher,
                provider: &fixture.provider,
                catalog: &catalog,
            },
            &id,
            &mut |_| {},
        );
        assert_eq!(result, Err(RetryError::NotRetryable(state)));
    }
    let empty = InMemoryCatalogStore::new();
    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &empty,
        },
        &id,
        &mut |_| {},
    );
    assert_eq!(result, Err(RetryError::Unknown));
    assert_eq!(fixture.provider.upload_count(), uploads);
}

// -- step 9 persistence (L8): the provider state after registration --

/// The one record the Catalog holds, as a reader sees it.
fn only_record(fixture: &Fixture) -> omnifrons_domain::publication::CatalogRecord {
    let mut records = fixture.catalog.list().expect("list");
    assert_eq!(records.len(), 1);
    records.remove(0)
}

/// The journaled `provider-upload` entry: its outcome and reason.
fn upload_entry(fixture: &Fixture) -> (StepOutcome, Option<String>) {
    fixture
        .journal
        .replay()
        .expect("replay")
        .into_iter()
        .find_map(|entry| match entry {
            JournalEntry::Step(step) if step.step == JournalStep::ProviderUpload => {
                Some((step.outcome, step.reason.clone()))
            }
            _ => None,
        })
        .expect("a provider-upload step was journaled")
}

/// A confirmation is persisted: the Catalog then reads `synced` with its
/// confirmation kind, the record is `provider-synced`, and the returned
/// record says the same.
#[test]
fn step_9_persists_a_synced_state() {
    let mut fixture = Fixture::new("persist-synced");
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));

    let (published, _) = publish_report(&mut fixture);

    let stored = only_record(&fixture);
    assert_eq!(stored.provider.state, ProviderState::Synced);
    assert_eq!(stored.provider.reason, None);
    assert_eq!(
        stored.provider.confirmation_kind.as_deref(),
        Some("listing-size")
    );
    assert_eq!(stored.state, ArtifactState::ProviderSynced);
    assert_eq!(published.record, stored);
    assert!(published.provider_recorded);
    assert_eq!(upload_entry(&fixture), (StepOutcome::Ok, None));
}

/// `unavailable` is persisted with its reason.
#[test]
fn step_9_persists_an_unavailable_state() {
    let mut fixture = Fixture::new("persist-unavailable");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unavailable));

    let (published, _) = publish_report(&mut fixture);

    let stored = only_record(&fixture);
    assert_eq!(stored.provider.state, ProviderState::Unavailable);
    assert_eq!(
        stored.provider.reason.as_deref(),
        Some("provider-unavailable")
    );
    assert_eq!(stored.state, ArtifactState::Registered);
    assert_eq!(published.record, stored);
    assert_eq!(
        upload_entry(&fixture),
        (
            StepOutcome::Failed,
            Some("provider-unavailable".to_string())
        )
    );
}

/// An absent session is persisted as `pending` with the
/// `unprovisioned-secret` reason: the closed state set does not change.
#[test]
fn step_9_persists_unprovisioned_as_pending_with_its_reason() {
    let mut fixture = Fixture::new("persist-unprovisioned");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unprovisioned));

    let _ = publish_report(&mut fixture);

    let stored = only_record(&fixture);
    assert_eq!(stored.provider.state, ProviderState::Pending);
    assert_eq!(
        stored.provider.reason.as_deref(),
        Some("unprovisioned-secret")
    );
    assert_eq!(
        upload_entry(&fixture),
        (
            StepOutcome::Deferred,
            Some("unprovisioned-secret".to_string())
        )
    );
}

/// A refusal is persisted as `failed`.
#[test]
fn step_9_persists_a_failed_state() {
    let mut fixture = Fixture::new("persist-failed");
    fixture.provider.script_upload(Err(BlobStoreError::Refused));

    let _ = publish_report(&mut fixture);

    let stored = only_record(&fixture);
    assert_eq!(stored.provider.state, ProviderState::Failed);
    assert_eq!(stored.provider.reason.as_deref(), Some("provider-failed"));
}

/// An outcome the record already says is not appended: the default
/// local-directory `pending` writes nothing (the append knob proves it).
#[test]
fn step_9_appends_nothing_when_the_state_is_unchanged() {
    let mut fixture = Fixture::new("persist-unchanged");
    fixture.catalog.fail_next_record_provider_state();

    let (published, _) = publish_report(&mut fixture);

    assert!(published.provider_recorded, "nothing needed writing");
    assert_eq!(only_record(&fixture).provider.state, ProviderState::Pending);
    assert_eq!(
        upload_entry(&fixture),
        (StepOutcome::Deferred, Some("no remote".to_string()))
    );
}

/// A failed append is reported, never an undo: the copy, the record, the
/// reference, and the cleanup stand, and the Catalog still reads the
/// state the record was registered with.
#[test]
fn a_failed_provider_state_append_is_reported_without_undoing_the_publication() {
    let mut fixture = Fixture::new("persist-append-fails");
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));
    fixture.catalog.fail_next_record_provider_state();

    let (published, _) = publish_report(&mut fixture);

    assert!(!published.provider_recorded);
    assert_eq!(
        published.provider,
        Some(ProviderOutcome::Synced {
            kind: "listing-size".to_string()
        })
    );
    assert_eq!(published.state, ArtifactState::Registered);
    assert!(published.reference.is_some());
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(only_record(&fixture).provider.state, ProviderState::Pending);
    assert!(fixture.provider.objects().len() == 1, "the copy stands");
}

/// An explicit retry persists its outcome through the Catalog it holds.
#[test]
fn a_retry_persists_its_outcome() {
    let mut fixture = Fixture::new("retry-persists");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(
        &published,
        ProviderState::Unavailable,
        Some("provider-unavailable"),
    );
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));

    retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |_| {},
    )
    .expect("the retry runs");

    let stored = catalog
        .find(&published.record.publication_id)
        .expect("find")
        .expect("record");
    assert_eq!(stored.provider.state, ProviderState::Synced);
    assert_eq!(stored.state, ArtifactState::ProviderSynced);
}

/// A retry whose append fails still reports the outcome it observed, and
/// emits it, inside the error: the upload ran, the Catalog was not
/// updated.
#[test]
fn a_retry_whose_append_fails_reports_the_observed_outcome() {
    let mut fixture = Fixture::new("retry-append-fails");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(
        &published,
        ProviderState::Unavailable,
        Some("provider-unavailable"),
    );
    catalog.fail_next_record_provider_state();
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));
    let mut events = Vec::new();

    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(
        result,
        Err(RetryError::NotRecorded(ProviderOutcome::Synced {
            kind: "listing-size".to_string()
        }))
    );
    assert_eq!(states(&events), vec![ArtifactState::ProviderSynced]);
    let stored = catalog
        .find(&published.record.publication_id)
        .expect("find")
        .expect("record");
    assert_eq!(stored.provider.state, ProviderState::Unavailable);
}

/// Recovery resumes a registration and runs step 9 for it: the journal
/// carries `provider-upload` and the Catalog the state.
#[test]
fn recovery_runs_step_9_and_journals_it() {
    let mut fixture = Fixture::new("recover-step-9");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    // The registration write is lost once: the publication stops at
    // `registration-pending`, then the restart resumes it.
    fixture.catalog.fail_next_register();
    let pending = publish(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("registration-pending is not an error");
    assert_eq!(pending.state, ArtifactState::RegistrationPending);
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));

    let resumed = recover(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval.project,
        &mut |_| {},
    )
    .expect("recover");

    assert_eq!(resumed.len(), 1);
    assert_eq!(only_record(&fixture).provider.state, ProviderState::Synced);
    assert_eq!(upload_entry(&fixture), (StepOutcome::Ok, None));
}

/// Recovery runs step 9 for each provider outcome, with its events, its
/// Catalog state and its journal: a resumed registration is treated as a
/// fresh one. Each outcome's event carries the provider reason, so the
/// unprovisioned outcome (`registered`, `pending`, `unprovisioned-secret`)
/// is told from an ordinary pending upload without reading the Catalog
/// (#275).
#[test]
fn recovery_step_9_covers_synced_unavailable_and_unprovisioned() {
    struct Case {
        label: &'static str,
        upload: Result<(), BlobStoreError>,
        confirms: bool,
        journaled: StepOutcome,
        state: ProviderState,
        reason: Option<&'static str>,
    }
    let cases = [
        Case {
            label: "synced",
            upload: Ok(()),
            confirms: true,
            journaled: StepOutcome::Ok,
            state: ProviderState::Synced,
            reason: None,
        },
        Case {
            label: "unavailable",
            upload: Err(BlobStoreError::Unavailable),
            confirms: false,
            journaled: StepOutcome::Failed,
            state: ProviderState::Unavailable,
            reason: Some("provider-unavailable"),
        },
        Case {
            label: "unprovisioned",
            upload: Err(BlobStoreError::Unprovisioned),
            confirms: false,
            journaled: StepOutcome::Deferred,
            state: ProviderState::Pending,
            reason: Some("unprovisioned-secret"),
        },
    ];
    for Case {
        label,
        upload,
        confirms,
        journaled,
        state,
        reason,
    } in cases
    {
        let mut fixture = Fixture::new(&format!("recover-9-{label}"));
        let approval = fixture.approval("report.pdf", PDF);
        let source = fixture.source("report.pdf");
        let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
        let workspace = fixture.workspace();
        fixture.catalog.fail_next_register();
        publish(
            fixture.ports(&entry_ops, &[&workspace]),
            &approval,
            source,
            &mut |_| {},
        )
        .expect("registration-pending is not an error");
        fixture.provider.script_upload(upload);
        if confirms {
            fixture
                .provider
                .script_confirm(Ok(Some(ProviderConfirmation {
                    kind: "listing-size".to_string(),
                })));
        }
        let mut events = Vec::new();

        let resumed = recover(
            fixture.ports(&entry_ops, &[&workspace]),
            &approval.project,
            &mut |event| events.push(event),
        )
        .expect("recover");

        assert_eq!(resumed.len(), 1, "{label}");
        assert_eq!(events.len(), 2, "{label}: {events:?}");
        assert_eq!(events[0].state, ArtifactState::Registered, "{label}");
        assert_eq!(
            events[0].provider_reason.as_deref(),
            Some("no remote"),
            "{label}: the registration event carries the record's own reason"
        );
        let last = &events[1];
        assert_eq!(last.provider_state, Some(state), "{label}");
        assert_eq!(last.provider_reason.as_deref(), reason, "{label}");
        let stored = only_record(&fixture);
        assert_eq!(stored.provider.state, state, "{label}");
        assert_eq!(stored.provider.reason.as_deref(), reason, "{label}");
        assert_eq!(resumed[0].record, stored, "{label}");
        assert!(resumed[0].provider_recorded, "{label}");
        assert_eq!(
            fixture.steps(),
            vec![
                (JournalStep::PublishedLocal, StepOutcome::Ok),
                (JournalStep::RegistrationPending, StepOutcome::Failed),
                (JournalStep::Registered, StepOutcome::Ok),
                (JournalStep::ProviderUpload, journaled),
                (JournalStep::Cleanup, StepOutcome::Deferred),
            ],
            "{label}"
        );
        assert_eq!(fixture.provider.upload_count(), 1, "{label}");
    }
}

/// A Catalog that cannot be read: every read fails.
struct UnreadableCatalog;

impl CatalogStore for UnreadableCatalog {
    fn list(&self) -> Result<Vec<CatalogRecord>, CatalogStoreError> {
        Err(CatalogStoreError::Unreadable)
    }

    fn register(&mut self, _record: CatalogRecord) -> Result<(), CatalogStoreError> {
        Err(CatalogStoreError::WriteFailed)
    }

    fn add_alias(
        &mut self,
        _id: &PublicationIdentity,
        _name: DisplayName,
    ) -> Result<(), CatalogStoreError> {
        Err(CatalogStoreError::WriteFailed)
    }

    fn record_provider_state(
        &self,
        _id: &PublicationIdentity,
        _change: ProviderStateChange,
    ) -> Result<(), CatalogStoreError> {
        Err(CatalogStoreError::WriteFailed)
    }
}

/// A retry for a record with no provider locator is `NoLocator` and calls
/// nothing; a Catalog that cannot be read is `Catalog`, also before any
/// provider call.
#[test]
fn a_retry_without_a_locator_or_with_an_unreadable_catalog_calls_nothing() {
    let mut fixture = Fixture::new("retry-no-locator");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let id = published.record.publication_id;

    let mut record = published.record.clone();
    record.provider.locator = None;
    let mut catalog = InMemoryCatalogStore::new();
    catalog.register(record).expect("register");
    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &id,
        &mut |_| {},
    );
    assert_eq!(result, Err(RetryError::NoLocator));

    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &UnreadableCatalog,
        },
        &id,
        &mut |_| {},
    );
    assert_eq!(
        result,
        Err(RetryError::Catalog(CatalogStoreError::Unreadable))
    );
    assert_eq!(fixture.provider.upload_count(), uploads, "nothing ran");
}

/// A lost `provider-upload` journal line is dropped on purpose (the
/// Catalog is the truth and the retry is the recovery): the publication
/// still persists the provider state, emits its event, and runs the
/// cleanup, which is journaled right after.
#[test]
fn a_failed_provider_upload_journal_append_still_persists_and_cleans_up() {
    let mut fixture = Fixture::new("persist-journal-fails");
    fixture
        .provider
        .script_upload(Err(BlobStoreError::Unavailable));
    fixture
        .journal
        .fail_next_append_of(JournalStep::ProviderUpload);

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.provider, Some(ProviderOutcome::Unavailable));
    assert!(published.provider_recorded);
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(
        only_record(&fixture).provider.state,
        ProviderState::Unavailable,
        "the Catalog still holds the state"
    );
    assert_eq!(
        events.last().and_then(|e| e.provider_state),
        Some(ProviderState::Unavailable)
    );
    assert_eq!(
        fixture.steps(),
        vec![
            (JournalStep::PublishedLocal, StepOutcome::Ok),
            (JournalStep::Registered, StepOutcome::Ok),
            (JournalStep::Cleanup, StepOutcome::Ok),
        ],
        "no provider-upload line, and the cleanup line follows"
    );
}

// -- review fixes (Codex P2s on PRs #270, #272, #273) --

fn synced_confirmation() -> ProviderConfirmation {
    ProviderConfirmation {
        kind: "listing-size".to_string(),
    }
}

/// A retry that ends `pending` for a record that was `unavailable` is a
/// transition the surface has not seen: it is emitted, with the provider
/// state it entered. A `pending` record that stays `pending` emits nothing
/// (the registered event already carried it).
#[test]
fn a_retry_from_unavailable_to_pending_emits_the_transition() {
    let mut fixture = Fixture::new("retry-unavailable-pending");
    let (published, _) = publish_report(&mut fixture);
    let id = published.record.publication_id;
    let cases = [
        (ProviderState::Unavailable, Some("provider-unavailable"), 1),
        (ProviderState::Pending, Some("no remote"), 0),
    ];
    for (state, reason, expected) in cases {
        let catalog = catalog_with(&published, state, reason);
        let mut events = Vec::new();

        let outcome = retry_provider_upload(
            &RetryPorts {
                held_here: false,
                hasher: &fixture.hasher,
                provider: &fixture.provider,
                catalog: &catalog,
            },
            &id,
            &mut |event| events.push(event),
        )
        .expect("the retry runs");

        assert!(matches!(outcome, ProviderOutcome::Pending { .. }));
        assert_eq!(events.len(), expected, "{state:?}");
        if expected == 1 {
            assert_eq!(events[0].state, ArtifactState::Registered);
            assert_eq!(events[0].provider_state, Some(ProviderState::Pending));
        }
    }
}

/// After a confirmation is recorded, the returned result says what its own
/// record says: `provider-synced`.
#[test]
fn a_confirmed_publish_returns_the_state_its_record_holds() {
    let mut fixture = Fixture::new("state-agrees");
    fixture
        .provider
        .script_confirm(Ok(Some(synced_confirmation())));

    let (published, events) = publish_report(&mut fixture);

    assert_eq!(published.record.state, ArtifactState::ProviderSynced);
    assert_eq!(published.state, published.record.state);
    assert!(published.reference.is_some());
    assert_eq!(states(&events).last(), Some(&ArtifactState::ProviderSynced));
}

/// The retained copy is reverified before the retry uploads it: a copy
/// that changed after registration (same length, other bytes) is refused,
/// nothing is uploaded and nothing is recorded.
#[test]
fn a_retry_refuses_a_retained_copy_that_no_longer_matches_the_record() {
    let mut fixture = Fixture::new("retry-tampered");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let catalog = catalog_with(
        &published,
        ProviderState::Unavailable,
        Some("provider-unavailable"),
    );
    fixture
        .provider
        .script_confirm(Ok(Some(synced_confirmation())));
    fixture.provider.replace_objects(&vec![b'x'; PDF.len()]);
    let mut events = Vec::new();

    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(result, Err(RetryError::IntegrityMismatch));
    assert_eq!(fixture.provider.upload_count(), uploads, "nothing uploaded");
    assert!(events.is_empty(), "nothing emitted");
    let stored = catalog
        .find(&published.record.publication_id)
        .expect("find")
        .expect("record");
    assert_eq!(stored.provider.state, ProviderState::Unavailable);
}

/// A copy of another size is refused too, even when it is a prefix of
/// the registered bytes.
#[test]
fn a_retry_refuses_a_retained_copy_of_another_size() {
    let mut fixture = Fixture::new("retry-truncated");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    fixture.provider.replace_objects(&PDF[..PDF.len() - 1]);

    let result = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |_| {},
    );

    assert_eq!(result, Err(RetryError::IntegrityMismatch));
}

/// A copy that is gone from this device is refused on this device only:
/// the retry never uploads what it could not verify, and it records
/// nothing, so the record stays retryable where the copy still exists.
#[test]
fn a_retry_whose_copy_is_gone_is_refused_on_this_device() {
    let mut fixture = Fixture::new("retry-gone");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    let locator = published.record.provider.locator.clone().expect("locator");
    fixture.provider.discard(&locator).expect("discard");

    let outcome = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |_| {},
    );

    assert_eq!(outcome, Err(RetryError::NoLocalCopy));
    assert_eq!(fixture.provider.upload_count(), uploads);
}

/// `publish_registered` stops after registration: nothing is uploaded, the
/// record still reads its registered provider state, and the outbox entry
/// is cleaned up. The caller's transfer and `settle_provider_step` then do
/// what the inline step 9 does: the same journal lines, the same Catalog
/// state and the same events, with the result agreeing with its record.
#[test]
fn a_deferred_step_9_records_what_the_inline_one_does() {
    let mut inline = Fixture::new("deferred-inline");
    inline
        .provider
        .script_confirm(Ok(Some(synced_confirmation())));
    let (inline_published, inline_events) = publish_report(&mut inline);

    let mut deferred = Fixture::new("deferred-split");
    deferred
        .provider
        .script_confirm(Ok(Some(synced_confirmation())));
    let approval = deferred.approval("report.pdf", PDF);
    let source = deferred.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = deferred.workspace();
    let mut events = Vec::new();
    let mut published = publish_registered(
        deferred.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |event| events.push(event),
    )
    .expect("registered");

    assert_eq!(deferred.provider.upload_count(), 0, "no transfer yet");
    assert_eq!(published.state, ArtifactState::Registered);
    assert!(published.provider.is_none());
    assert_eq!(published.cleanup, CleanupOutcome::Removed);
    assert_eq!(
        only_record(&deferred).provider.state,
        ProviderState::Pending
    );
    assert_eq!(
        states(&events),
        vec![ArtifactState::PublishedLocal, ArtifactState::Registered]
    );

    let outcome = transfer_retained_copy(&deferred.provider, &deferred.hasher, &published.record)
        .expect("the copy verifies");
    settle_provider_step(
        deferred.ports(&entry_ops, &[&workspace]),
        &approval,
        &mut published,
        outcome,
        &mut |event| events.push(event),
    );

    assert_eq!(deferred.provider.upload_count(), 1);
    assert_eq!(published.state, ArtifactState::ProviderSynced);
    assert_eq!(published.state, published.record.state);
    assert!(published.provider_recorded);
    assert_eq!(only_record(&deferred).state, ArtifactState::ProviderSynced);
    assert_eq!(states(&events), states(&inline_events));
    assert_eq!(
        upload_entry(&deferred),
        upload_entry(&inline),
        "the same provider-upload line"
    );
    assert_eq!(inline_published.state, published.state);
}

/// A deferred transfer reverifies the copy too: a tampered one is refused
/// before any upload.
#[test]
fn a_deferred_transfer_refuses_a_tampered_copy() {
    let mut fixture = Fixture::new("deferred-tampered");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    fixture.provider.replace_objects(&vec![b'x'; PDF.len()]);

    let result = transfer_retained_copy(&fixture.provider, &fixture.hasher, &published.record);

    assert_eq!(result, Err(TransferRefusal::IntegrityMismatch));
    assert_eq!(fixture.provider.upload_count(), uploads);
}

/// A provider that refuses every bounded open as too large and records the
/// bound it was given; everything else goes to the wrapped store.
struct RefusesBoundedOpen<'a> {
    inner: &'a dyn omnifrons_app::blob_store::BlobStorePort,
    bound: std::cell::Cell<Option<u64>>,
    error: omnifrons_app::blob_store::BlobStoreError,
}

impl omnifrons_app::blob_store::BlobStorePort for RefusesBoundedOpen<'_> {
    fn capabilities(&self) -> omnifrons_app::blob_store::ProviderCapabilities {
        self.inner.capabilities()
    }

    fn stage(
        &self,
        identity: &omnifrons_domain::publication::PublicationIdentity,
    ) -> Result<
        Box<dyn omnifrons_app::blob_store::StagedObject + '_>,
        omnifrons_app::blob_store::BlobStoreError,
    > {
        self.inner.stage(identity)
    }

    fn open_published(
        &self,
        _locator: &omnifrons_domain::publication::ProviderLocator,
    ) -> Result<Box<dyn std::io::Read + '_>, omnifrons_app::blob_store::BlobStoreError> {
        panic!("the retained copy must be opened within the record's size");
    }

    fn open_published_within(
        &self,
        _locator: &omnifrons_domain::publication::ProviderLocator,
        max_size: u64,
    ) -> Result<Box<dyn std::io::Read + '_>, omnifrons_app::blob_store::BlobStoreError> {
        self.bound.set(Some(max_size));
        Err(self.error)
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
        self.inner.upload(locator)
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

/// The reverification opens the retained copy within the record's size, so
/// a remote adapter never downloads an oversized object whole, and an
/// object refused as too large is refused with its own error (not an
/// integrity mismatch of a copy read in full), never uploaded.
#[test]
fn a_transfer_opens_the_retained_copy_within_the_records_size() {
    let mut fixture = Fixture::new("deferred-bounded");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let provider = RefusesBoundedOpen {
        inner: &fixture.provider,
        bound: std::cell::Cell::new(None),
        error: BlobStoreError::Refused,
    };

    let result = transfer_retained_copy(&provider, &fixture.hasher, &published.record);

    assert_eq!(result, Err(TransferRefusal::ObjectTooLarge));
    assert_eq!(provider.bound.get(), Some(published.record.size));
    assert_eq!(fixture.provider.upload_count(), uploads);
}

/// A device that never held the copy (another device registered the record
/// and has not uploaded it) refuses the retry on this device only: nothing
/// is uploaded, and a retry records nothing, so the shared Catalog keeps
/// the record retryable for the device that holds the copy.
#[test]
fn a_device_without_the_copy_refuses_without_failing_the_record() {
    let mut fixture = Fixture::new("deferred-no-copy");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let provider = RefusesBoundedOpen {
        inner: &fixture.provider,
        bound: std::cell::Cell::new(None),
        error: BlobStoreError::NotFound,
    };

    let transfer = transfer_retained_copy(&provider, &fixture.hasher, &published.record);
    assert_eq!(transfer, Err(TransferRefusal::CopyGone));

    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    let mut events = Vec::new();
    let retry = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(retry, Err(RetryError::NoLocalCopy));
    assert!(events.is_empty(), "nothing is emitted");
    assert_eq!(
        fixture.provider.upload_count(),
        uploads,
        "nothing is uploaded"
    );
    let kept = omnifrons_app::catalog_store::CatalogStore::find(
        &catalog,
        &published.record.publication_id,
    )
    .expect("the catalog reads")
    .expect("the record stands");
    assert_eq!(kept.provider.state, ProviderState::Pending, "never failed");
}

/// A device that verified only the remote object (its own copy is gone)
/// has nothing to upload: the upload's `NotFound` is a device-local
/// refusal, and nothing is recorded (Codex 4888958599).
#[test]
fn an_upload_without_a_local_copy_is_refused_and_records_nothing() {
    let mut fixture = Fixture::new("retry-remote-only");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    fixture
        .provider
        .script_upload(Err(BlobStoreError::NotFound));
    let mut events = Vec::new();

    let retry = retry_provider_upload(
        &RetryPorts {
            held_here: false,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(retry, Err(RetryError::NoLocalCopy));
    assert!(events.is_empty(), "nothing is emitted");
    let kept = omnifrons_app::catalog_store::CatalogStore::find(
        &catalog,
        &published.record.publication_id,
    )
    .expect("the catalog reads")
    .expect("the record stands");
    assert_eq!(kept.provider.state, ProviderState::Pending, "never failed");
}

/// Settling a result that never registered does nothing.
#[test]
fn settling_an_unregistered_result_does_nothing() {
    let mut fixture = Fixture::new("settle-unregistered");
    fixture.catalog.fail_next_register();
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut published = publish_registered(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        source,
        &mut |_| {},
    )
    .expect("registration-pending");
    assert_eq!(published.state, ArtifactState::RegistrationPending);
    let mut events = Vec::new();

    settle_provider_step(
        fixture.ports(&entry_ops, &[&workspace]),
        &approval,
        &mut published,
        ProviderOutcome::Failed,
        &mut |event| events.push(event),
    );

    assert!(events.is_empty());
    assert!(published.provider.is_none());
}

/// A copy this device held, now gone here and at the remote, is terminal
/// (#279): the retry ends the record `provider-failed` with the
/// `locator-broken` reason, emits it, records it, uploads nothing, and the
/// record is then no longer retryable.
#[test]
fn a_retry_whose_copy_is_gone_everywhere_ends_locator_broken() {
    let mut fixture = Fixture::new("retry-gone-everywhere");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    let locator = published.record.provider.locator.clone().expect("locator");
    fixture.provider.discard(&locator).expect("discard");
    let mut events = Vec::new();

    let outcome = retry_provider_upload(
        &RetryPorts {
            held_here: true,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(outcome, Ok(ProviderOutcome::LocatorBroken));
    assert_eq!(fixture.provider.upload_count(), uploads, "nothing uploaded");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].provider_state, Some(ProviderState::Failed));
    assert_eq!(events[0].provider_reason.as_deref(), Some("locator-broken"));
    let stored = omnifrons_app::catalog_store::CatalogStore::find(
        &catalog,
        &published.record.publication_id,
    )
    .expect("the catalog reads")
    .expect("the record stands");
    assert_eq!(stored.provider.state, ProviderState::Failed);
    assert_eq!(stored.provider.reason.as_deref(), Some("locator-broken"));

    let again = retry_provider_upload(
        &RetryPorts {
            held_here: true,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |_| {},
    );
    assert_eq!(again, Err(RetryError::NotRetryable(ProviderState::Failed)));
}

/// An object larger than the record's size is refused with its own error,
/// distinct from a copy that fails its digest and from a provider refusal
/// of the upload; nothing is uploaded or recorded.
#[test]
fn a_retry_refuses_an_oversize_object_with_its_own_error() {
    let mut fixture = Fixture::new("retry-oversize");
    let (published, _) = publish_report(&mut fixture);
    let uploads = fixture.provider.upload_count();
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    let provider = RefusesBoundedOpen {
        inner: &fixture.provider,
        bound: std::cell::Cell::new(None),
        error: BlobStoreError::Refused,
    };
    let mut events = Vec::new();

    let retry = retry_provider_upload(
        &RetryPorts {
            held_here: true,
            hasher: &fixture.hasher,
            provider: &provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |event| events.push(event),
    );

    assert_eq!(retry, Err(RetryError::ObjectTooLarge));
    assert_ne!(retry, Err(RetryError::IntegrityMismatch));
    assert!(events.is_empty(), "nothing is emitted");
    assert_eq!(fixture.provider.upload_count(), uploads);
    let kept = omnifrons_app::catalog_store::CatalogStore::find(
        &catalog,
        &published.record.publication_id,
    )
    .expect("the catalog reads")
    .expect("the record stands");
    assert_eq!(kept.provider.state, ProviderState::Pending, "not recorded");
}

/// A provider that refuses the upload itself still ends `provider-failed`
/// (`provider-failed`, not `locator-broken`): the oversize error is only
/// the bounded read's.
#[test]
fn a_refused_upload_is_still_a_provider_failure() {
    let mut fixture = Fixture::new("retry-refused-upload");
    let (published, _) = publish_report(&mut fixture);
    let catalog = catalog_with(&published, ProviderState::Pending, Some("no remote"));
    fixture.provider.script_upload(Err(BlobStoreError::Refused));

    let outcome = retry_provider_upload(
        &RetryPorts {
            held_here: true,
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &catalog,
        },
        &published.record.publication_id,
        &mut |_| {},
    );

    assert_eq!(outcome, Ok(ProviderOutcome::Failed));
}

/// `recover_registered` registers every waiting publication and stops
/// there: nothing is uploaded and the record still reads its registered
/// state. The caller's transfer and `settle_recovered_provider_step` then
/// leave the same Catalog record, events and `provider-upload` outcome as
/// the inline `recover` (#278).
#[test]
fn a_recovery_that_registers_only_settles_like_the_inline_one() {
    let mut inline = Fixture::new("recover-inline");
    let mut split = Fixture::new("recover-split");
    let mut inline_events = Vec::new();
    for fixture in [&mut inline, &mut split] {
        let approval = fixture.approval("report.pdf", PDF);
        let source = fixture.source("report.pdf");
        let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
        let workspace = fixture.workspace();
        fixture.catalog.fail_next_register();
        publish(
            fixture.ports(&entry_ops, &[&workspace]),
            &approval,
            source,
            &mut |_| {},
        )
        .expect("registration-pending is not an error");
        fixture
            .provider
            .script_upload(Err(BlobStoreError::Unprovisioned));
    }
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let inline_workspace = inline.workspace();
    let project = inline.approval("report.pdf", PDF).project;
    let inline_resumed = recover(
        inline.ports(&entry_ops, &[&inline_workspace]),
        &project,
        &mut |event| inline_events.push(event),
    )
    .expect("recover");

    let workspace = split.workspace();
    let mut events = Vec::new();
    let recovered = recover_registered(
        split.ports(&entry_ops, &[&workspace]),
        &project,
        &mut |event| events.push(event),
    )
    .expect("recover");
    assert!(recovered.error.is_none());
    let mut recovered = recovered.registered;

    assert_eq!(recovered.len(), 1);
    assert_eq!(split.provider.upload_count(), 0, "no transfer yet");
    assert_eq!(recovered[0].published.state, ArtifactState::Registered);
    assert!(recovered[0].published.provider.is_none());
    assert_eq!(only_record(&split).provider.state, ProviderState::Pending);
    assert_eq!(
        only_record(&split).provider.reason.as_deref(),
        Some("no remote")
    );
    assert_eq!(states(&events), vec![ArtifactState::Registered]);

    let outcome = transfer_retained_copy(
        &split.provider,
        &split.hasher,
        &recovered[0].published.record,
    )
    .expect("the copy verifies");
    settle_recovered_provider_step(
        split.ports(&entry_ops, &[&workspace]),
        &mut recovered[0],
        outcome,
        &mut |event| events.push(event),
    );

    assert_eq!(split.provider.upload_count(), 1);
    assert_eq!(states(&events), states(&inline_events));
    assert_eq!(events.last(), inline_events.last());
    assert_eq!(
        events
            .last()
            .and_then(|event| event.provider_reason.as_deref()),
        Some("unprovisioned-secret")
    );
    assert_eq!(only_record(&split), only_record(&inline));
    assert_eq!(upload_entry(&split), upload_entry(&inline));
    assert_eq!(recovered[0].published.record, only_record(&split));
    assert!(recovered[0].published.provider_recorded);
    assert_eq!(inline_resumed.len(), 1);
}

/// A journal that refuses the `skip`-th (zero-based) append of `step` and
/// forwards everything else, so a failure can land on one publication of a
/// recovery pass.
struct FailingNthJournal<'a> {
    inner: &'a mut InMemoryJournal,
    step: JournalStep,
    skip: usize,
}

impl PublicationJournal for FailingNthJournal<'_> {
    fn append(&mut self, entry: &JournalEntry) -> Result<(), JournalError> {
        if let JournalEntry::Step(written) = entry
            && written.step == self.step
        {
            if self.skip == 0 {
                return Err(JournalError::WriteFailed);
            }
            self.skip -= 1;
        }
        self.inner.append(entry)
    }

    fn replay(&self) -> Result<Vec<JournalEntry>, JournalError> {
        self.inner.replay()
    }
}

/// Leave three publications `registration-pending` (published local, the
/// registration failed) and return their approvals, in journal order.
fn three_pending_registrations(fixture: &mut Fixture) -> Vec<ArtifactApproval> {
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let mut approvals = Vec::new();
    for (name, bytes) in [
        ("one.pdf", &b"%PDF-1.7\none\n"[..]),
        ("two.pdf", &b"%PDF-1.7\ntwo\n"[..]),
        ("three.pdf", &b"%PDF-1.7\nthree\n"[..]),
    ] {
        std::fs::write(fixture.run_dir.join(name), bytes).expect("fixture file");
        let approval = fixture.approval(name, bytes);
        let source = fixture.source(name);
        fixture.catalog.fail_next_register();
        publish(
            fixture.ports(&entry_ops, &[&workspace]),
            &approval,
            source,
            &mut |_| {},
        )
        .expect("registration-pending is not an error");
        approvals.push(approval);
    }
    approvals
}

/// #280: an error for one publication of the pass does not discard the
/// publications already registered in it. The pass returns them with the
/// error, and each still gets step 9 recorded.
#[test]
fn an_error_for_a_later_publication_keeps_the_registered_ones_for_step_9() {
    let mut fixture = Fixture::new("recover-partial");
    let approvals = three_pending_registrations(&mut fixture);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let project = approvals[0].project;
    // The second publication's `registered` line cannot be written.
    let mut journal = FailingNthJournal {
        inner: &mut fixture.journal,
        step: JournalStep::Registered,
        skip: 1,
    };
    let mut events = Vec::new();

    let mut pass = recover_registered(
        PublishPorts {
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &mut fixture.catalog,
            journal: &mut journal,
            entry_ops: &entry_ops,
            clock: &fixture.clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &project,
        &mut |event| events.push(event),
    )
    .expect("the pass starts");

    assert!(
        matches!(
            pass.error,
            Some(PublishError::Journal(JournalError::WriteFailed))
        ),
        "the error is surfaced, not swallowed: {:?}",
        pass.error
    );
    assert_eq!(pass.registered.len(), 1, "the first publication survives");
    assert_eq!(
        pass.registered[0].published.record.publication_id,
        approvals[0].publication_id
    );
    assert_eq!(
        pass.registered[0].published.state,
        ArtifactState::Registered
    );
    assert_eq!(fixture.provider.upload_count(), 0, "step 9 has not run");

    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));
    let outcome = transfer_retained_copy(
        &fixture.provider,
        &fixture.hasher,
        &pass.registered[0].published.record,
    )
    .expect("the copy verifies");
    settle_recovered_provider_step(
        fixture.ports(&entry_ops, &[&workspace]),
        &mut pass.registered[0],
        outcome,
        &mut |event| events.push(event),
    );

    let first = fixture
        .catalog
        .find(&approvals[0].publication_id)
        .expect("find")
        .expect("the first publication is in the Catalog");
    assert_eq!(first.provider.state, ProviderState::Synced);
    assert!(pass.registered[0].published.provider_recorded);
    assert_eq!(upload_entry(&fixture).0, StepOutcome::Ok);
}

/// #280: a publication whose registration stands but whose deferred
/// cleanup line cannot be journaled is still returned for step 9, beside
/// the error that ends the pass. The publication after it is left for a
/// later pass.
#[test]
fn a_failed_cleanup_line_still_returns_its_registration_for_step_9() {
    let mut fixture = Fixture::new("recover-cleanup-fails");
    let approvals = three_pending_registrations(&mut fixture);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let project = approvals[0].project;
    // The second publication's deferred-cleanup line cannot be written.
    let mut journal = FailingNthJournal {
        inner: &mut fixture.journal,
        step: JournalStep::Cleanup,
        skip: 1,
    };

    let pass = recover_registered(
        PublishPorts {
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &mut fixture.catalog,
            journal: &mut journal,
            entry_ops: &entry_ops,
            clock: &fixture.clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &project,
        &mut |_| {},
    )
    .expect("the pass starts");

    assert!(
        matches!(
            pass.error,
            Some(PublishError::Journal(JournalError::WriteFailed))
        ),
        "the error is surfaced: {:?}",
        pass.error
    );
    let ids: Vec<_> = pass
        .registered
        .iter()
        .map(|recovered| recovered.published.record.publication_id)
        .collect();
    assert_eq!(
        ids,
        [approvals[0].publication_id, approvals[1].publication_id],
        "the second publication registered before its cleanup line failed"
    );
    assert!(
        pass.registered
            .iter()
            .all(|recovered| recovered.published.state == ArtifactState::Registered)
    );
    assert!(
        fixture
            .catalog
            .find(&approvals[2].publication_id)
            .expect("find")
            .is_none(),
        "the third publication waits for a later pass"
    );
    assert_eq!(fixture.provider.upload_count(), 0, "step 9 has not run");
}

/// The inline `recover` keeps its contract: it runs step 9 for each
/// publication as it registers it, so an error for a later one loses no
/// outcome. Its return value is the only thing the error discards, and it
/// still reports the error.
#[test]
fn the_inline_recovery_has_recorded_step_9_for_the_first_when_a_later_one_fails() {
    let mut fixture = Fixture::new("recover-inline-partial");
    let approvals = three_pending_registrations(&mut fixture);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();
    let project = approvals[0].project;
    fixture
        .provider
        .script_confirm(Ok(Some(ProviderConfirmation {
            kind: "listing-size".to_string(),
        })));
    let mut journal = FailingNthJournal {
        inner: &mut fixture.journal,
        step: JournalStep::Registered,
        skip: 1,
    };

    let error = recover(
        PublishPorts {
            hasher: &fixture.hasher,
            provider: &fixture.provider,
            catalog: &mut fixture.catalog,
            journal: &mut journal,
            entry_ops: &entry_ops,
            clock: &fixture.clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &project,
        &mut |_| {},
    )
    .expect_err("the second publication's journal write failed");

    assert!(matches!(
        error,
        PublishError::Journal(JournalError::WriteFailed)
    ));
    let first = fixture
        .catalog
        .find(&approvals[0].publication_id)
        .expect("find")
        .expect("the first publication is in the Catalog");
    assert_eq!(
        first.provider.state,
        ProviderState::Synced,
        "its step 9 was recorded before the error"
    );
    assert_eq!(fixture.provider.upload_count(), 1);
}

/// A pass over one publication with nothing failing returns it and no
/// error: the previous behavior of `recover_registered`.
#[test]
fn a_pass_without_a_failure_returns_every_registration_and_no_error() {
    let mut fixture = Fixture::new("recover-clean");
    let approvals = three_pending_registrations(&mut fixture);
    let entry_ops = ScriptedEntryOps::always(EntryIdentity::SameFile);
    let workspace = fixture.workspace();

    let pass = recover_registered(
        fixture.ports(&entry_ops, &[&workspace]),
        &approvals[0].project,
        &mut |_| {},
    )
    .expect("recover");

    assert!(pass.error.is_none());
    let ids: Vec<_> = pass
        .registered
        .iter()
        .map(|recovered| recovered.published.record.publication_id)
        .collect();
    assert_eq!(
        ids,
        approvals
            .iter()
            .map(|approval| approval.publication_id)
            .collect::<Vec<_>>(),
        "journal order"
    );
    assert_eq!(fixture.catalog.list().expect("list").len(), 3);
}
