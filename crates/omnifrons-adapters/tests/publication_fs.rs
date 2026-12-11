//! The filesystem publication adapters (spike slice 5b): `Sha2Hasher`
//! (the real SHA-256 behind every identity), `LocalDirBlobStore` (the
//! dev-mode local-directory provider), `JsonlCatalogStore` (the project's
//! `.omnifrons/catalog.jsonl`), `JsonlPublicationJournal` (the work area's
//! `journal/publications.jsonl`, owner-only), and `FsOutboxEntryOps` (file
//! identity by handle, removal relative to the directory handle). The
//! shared port contracts run first; the adapter-specific cases follow,
//! and one end-to-end transaction over the real adapters proves the
//! HAP-001-R18 swap case with a recovery entry.
//!
//! Platform notes: the symbolic-link fixtures are unix only, gated per
//! test (creating one on Windows needs a privilege the CI runner lacks);
//! the by-handle identity comparison is unix only and disclosed as
//! `Unverifiable` elsewhere; owner-only modes are asserted on unix only.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use omnifrons_adapters::{
    FsOutboxEntryOps, JsonlCatalogStore, JsonlPublicationJournal, LocalDirBlobStore, Sha2Hasher,
};
use omnifrons_app::WorkspaceRoot;
use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, DestinationError, DeviceAssetPath, PublishMode,
};
use omnifrons_app::catalog_store::{CatalogStore, CatalogStoreError};
use omnifrons_app::content_hasher::{
    ContentHasher, derive_artifact_approval_id, derive_project_identity,
    derive_publication_identity,
};
use omnifrons_app::contract::approval_store::FixedClock;
use omnifrons_app::contract::publication::{
    blob_store_contract, catalog_store_contract, no_remote_blob_store_contract,
    publication_journal_contract, sample_record,
};
use omnifrons_app::outbox_entry_ops::{EntryIdentity, OutboxEntryOps};
#[cfg(unix)] // only the unix swap test matches on the error
use omnifrons_app::publication::PublishError;
use omnifrons_app::publication::{CandidateSource, PublishPorts, publish};
use omnifrons_app::publication_journal::{JournalError, PublicationJournal};
use omnifrons_app::run_outbox::DirectoryHandle;
use omnifrons_app::work_area::WorkAreaRoot;
use omnifrons_domain::executable::{DeviceLocalUser, Sha256Digest};
use omnifrons_domain::outbox::{ArtifactClass, Attribution, DetectedType, RunId};
use omnifrons_domain::publication::{
    ApprovalSource, ArtifactApproval, ArtifactState, AssetRootId, DisplayName, JournalEntry,
    Producer, ProviderLocator, PublicationIdentity,
};
use sha2::{Digest as _, Sha256};

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-publication-fs-test-{}-{label}-{n}",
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

fn asset_root() -> AssetRootId {
    AssetRootId::new("main").expect("valid")
}

fn open_provider(base: &TempDir, project: &TempDir) -> LocalDirBlobStore {
    let device_path =
        DeviceAssetPath::open(&base.path().join("roots/main"), &[&project.workspace()])
            .expect("the device asset path opens outside the project");
    LocalDirBlobStore::open(&device_path, asset_root())
}

// -- the hasher --

#[test]
fn sha2_hasher_matches_sha2_over_bytes_and_streams() {
    let hasher = Sha2Hasher::new();
    let bytes = b"%PDF-1.7\nomnifrons\n";
    let expected: [u8; 32] = Sha256::digest(bytes).into();
    assert_eq!(hasher.sha256(bytes), Sha256Digest(expected));
    let (streamed, size) = hasher
        .digest_reader(&mut std::io::Cursor::new(bytes))
        .expect("in-memory");
    assert_eq!(streamed, Sha256Digest(expected));
    assert_eq!(size, bytes.len() as u64);
    let empty: [u8; 32] = Sha256::digest(b"").into();
    assert_eq!(hasher.sha256(b""), Sha256Digest(empty));
}

// -- the shared contracts --

#[test]
fn local_dir_blob_store_satisfies_the_blob_store_contract() {
    let base = TempDir::new("blob-contract");
    let project = TempDir::new("blob-contract-project");
    blob_store_contract(|| open_provider(&base, &project));
}

#[test]
fn local_dir_upload_is_a_no_op_with_no_confirmation() {
    let base = TempDir::new("upload-noop");
    let project = TempDir::new("upload-noop-project");
    no_remote_blob_store_contract(|| open_provider(&base, &project));
}

/// The port's documented errors: a locator the adapter did not issue is
/// foreign, and a committed copy that is gone is not found; a present copy
/// stays a no-op success.
#[test]
fn local_dir_upload_reports_a_foreign_locator_and_a_missing_copy() {
    let base = TempDir::new("upload-errors");
    let project = TempDir::new("upload-errors-project");
    let provider = open_provider(&base, &project);
    let mut staged = provider
        .stage(&PublicationIdentity(Sha256Digest([0x44; 32])))
        .expect("stage");
    staged.write_all(b"%PDF-1.7\nlocal\n").expect("write");
    let locator = staged.commit().expect("commit");

    assert_eq!(provider.upload(&locator), Ok(()));
    assert_eq!(
        provider.upload(&ProviderLocator::new("elsewhere:not-ours".to_string())),
        Err(BlobStoreError::ForeignLocator)
    );
    provider.discard(&locator).expect("discard");
    assert_eq!(provider.upload(&locator), Err(BlobStoreError::NotFound));
}

#[test]
fn jsonl_catalog_store_satisfies_the_catalog_store_contract() {
    let project = TempDir::new("catalog-contract");
    catalog_store_contract(|| JsonlCatalogStore::open(&project.workspace()).expect("opens"));
}

#[test]
fn jsonl_journal_satisfies_the_publication_journal_contract() {
    let base = TempDir::new("journal-contract");
    let project = TempDir::new("journal-contract-project");
    let work_area =
        WorkAreaRoot::open(&base.path().join("wa"), &[&project.workspace()]).expect("opens");
    publication_journal_contract(|| JsonlPublicationJournal::open(&work_area).expect("opens"));
}

// -- the local-directory provider (dev-mode only) --

/// The adapter's declared capabilities: `copy` only, confirmation kind
/// `no remote` (it never observes one), no object limit, quota unknown,
/// no native placeholder.
#[test]
fn local_dir_capabilities_are_copy_only_with_no_remote() {
    let base = TempDir::new("caps");
    let project = TempDir::new("caps-project");
    let provider = open_provider(&base, &project);
    let capabilities = provider.capabilities();
    assert_eq!(capabilities.adapter_id, LocalDirBlobStore::ADAPTER_ID);
    assert_eq!(LocalDirBlobStore::ADAPTER_ID, "local-dir");
    assert_eq!(capabilities.publish_mode, PublishMode::Copy);
    assert_eq!(capabilities.confirmation_kind, "no remote");
    assert_eq!(capabilities.object_limit, None);
    assert!(!capabilities.native_placeholder);
    let locator = omnifrons_domain::publication::ProviderLocator::new(format!(
        "local-dir:main/{}",
        "ab".repeat(32)
    ));
    assert_eq!(
        provider.confirm(&locator).expect("confirm runs"),
        None,
        "never provider-synced: there is no remote"
    );
}

/// Batch2c: the public inspection entry delegates to the inert retain-first
/// walker. Exact and excluded names are counted, but neither is mutated.
#[cfg(unix)]
#[test]
fn local_dir_inspection_retains_staging_and_excluded_entries() {
    use std::os::unix::fs::PermissionsExt as _;

    let base = TempDir::new("inspection-retains");
    let project = TempDir::new("inspection-retains-project");
    let provider = open_provider(&base, &project);
    let root = base.path().join("roots/main");
    let staging = root.join(format!(".{}.42-7.part", "ab".repeat(32)));
    let excluded = root.join(".outbox.42-7.part");
    std::fs::write(&staging, b"staging").expect("staging fixture");
    std::fs::write(&excluded, b"outbox").expect("excluded fixture");
    for path in [&staging, &excluded] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .expect("owner-only fixture");
    }

    let report = provider.inspect_abandoned_staging();

    assert_eq!(report.inspected, 2);
    assert_eq!(report.retained, 2);
    assert_eq!(report.removed, 0);
    assert!(!report.truncated);
    assert_eq!(report.failures, 0);
    assert_eq!(
        std::fs::read(&staging).expect("staging remains"),
        b"staging"
    );
    assert_eq!(
        std::fs::read(&excluded).expect("excluded remains"),
        b"outbox"
    );

    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755))
        .expect("make root ineligible");
    let failed = provider.inspect_abandoned_staging();
    assert_eq!(failed.inspected, 0);
    assert_eq!(failed.retained, 0);
    assert_eq!(failed.removed, 0);
    assert_eq!(failed.failures, 1);
}

/// Public inspection reports a bounded incomplete scan rather than silently
/// claiming the remaining names were considered.
#[cfg(unix)]
#[test]
fn local_dir_inspection_reports_the_inspection_bound_without_mutation() {
    let base = TempDir::new("inspection-bound");
    let project = TempDir::new("inspection-bound-project");
    let provider = open_provider(&base, &project);
    let root = base.path().join("roots/main");
    for sequence in 0..=256 {
        std::fs::write(root.join(format!("foreign-{sequence}")), b"retained")
            .expect("foreign fixture");
    }

    let report = provider.inspect_abandoned_staging();

    assert_eq!(report.inspected, 256);
    assert_eq!(report.retained, 256);
    assert_eq!(report.removed, 0);
    assert!(report.truncated);
    assert_eq!(report.failures, 0);
    assert_eq!(
        std::fs::read(root.join("foreign-256")).expect("uninspected entry remains"),
        b"retained"
    );
}

/// Batch3c: the bound cleanup entry uses the provider's validated root, but
/// remains dormant until a later shell activation slice composes it.
#[cfg(unix)]
#[test]
fn local_dir_cleanup_removes_an_owned_old_candidate_with_a_dead_creator() {
    use std::os::unix::fs::PermissionsExt as _;

    let base = TempDir::new("cleanup-removes");
    let project = TempDir::new("cleanup-removes-project");
    let provider = open_provider(&base, &project);
    let candidate = base.path().join("roots/main").join(format!(
        ".{}.{}-7.part",
        "ab".repeat(32),
        exited_child_pid()
    ));
    std::fs::write(&candidate, b"abandoned staging").expect("candidate fixture");
    std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o600))
        .expect("owner-only fixture");
    File::open(&candidate)
        .expect("open fixture")
        .set_times(std::fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
        .expect("old fixture time");

    let report = provider.cleanup_abandoned_staging();

    assert_eq!(report.inspected, 1);
    assert_eq!(report.retained, 0);
    assert_eq!(report.removed, 1);
    assert!(!report.truncated);
    assert!(report.supported);
    assert_eq!(report.failures, 0);
    assert!(!candidate.exists(), "only the owned fixture was removed");
}

#[cfg(unix)]
fn exited_child_pid() -> u32 {
    let mut child = std::process::Command::new("true")
        .spawn()
        .expect("owned child");
    let pid = child.id();
    child.wait().expect("owned child exits");
    pid
}

/// Platforms without handle-relative inspection expose an inert unsupported
/// report and leave the provider root untouched.
#[cfg(not(unix))]
#[test]
fn local_dir_inspection_is_unsupported_without_mutation() {
    let base = TempDir::new("inspection-unsupported");
    let project = TempDir::new("inspection-unsupported-project");
    let provider = open_provider(&base, &project);
    let root = base.path().join("roots/main");
    let marker = root.join("foreign");
    std::fs::write(&marker, b"retained").expect("fixture");

    let report = provider.inspect_abandoned_staging();

    assert!(!report.supported);
    assert_eq!(report.inspected, 0);
    assert_eq!(report.retained, 0);
    assert_eq!(report.removed, 0);
    assert_eq!(report.failures, 0);
    assert_eq!(std::fs::read(marker).expect("marker remains"), b"retained");
}

#[cfg(not(unix))]
#[test]
fn local_dir_cleanup_is_unsupported_without_mutation() {
    let base = TempDir::new("cleanup-unsupported");
    let project = TempDir::new("cleanup-unsupported-project");
    let provider = open_provider(&base, &project);
    let root = base.path().join("roots/main");
    let marker = root.join("foreign");
    std::fs::write(&marker, b"retained").expect("fixture");

    let report = provider.cleanup_abandoned_staging();

    assert!(!report.supported);
    assert_eq!(report.inspected, 0);
    assert_eq!(report.retained, 0);
    assert_eq!(report.removed, 0);
    assert_eq!(report.failures, 0);
    assert_eq!(std::fs::read(marker).expect("marker remains"), b"retained");
}

/// A committed copy lands at `<root>/<publication hex>` with the locator
/// `local-dir:<asset root id>/<publication hex>`, is owner-only on unix,
/// and nothing is visible at the final name before `commit`.
#[test]
fn local_dir_commit_places_the_copy_at_the_publication_hex_with_the_documented_locator() {
    let base = TempDir::new("commit");
    let project = TempDir::new("commit-project");
    let provider = open_provider(&base, &project);
    let identity = PublicationIdentity(Sha256Digest([0xab; 32]));
    let final_path = base.path().join("roots/main").join("ab".repeat(32));

    let mut staged = provider.stage(&identity).expect("stage");
    staged.write_all(b"%PDF-1.7\nbytes\n").expect("write");
    assert!(
        !final_path.exists(),
        "nothing at the final name before commit"
    );
    let locator = staged.commit().expect("commit");
    assert_eq!(
        locator.as_str(),
        format!("local-dir:main/{}", "ab".repeat(32))
    );
    assert_eq!(
        std::fs::read(&final_path).expect("the copy"),
        b"%PDF-1.7\nbytes\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&final_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the copy is owner-only");
    }
    assert!(
        std::fs::read_dir(base.path().join("roots/main"))
            .expect("list")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .ends_with(".part")),
        "no staging file is left behind"
    );
}

/// An aborted stage leaves nothing behind, at the final name or as a
/// staging file.
#[test]
fn local_dir_abort_leaves_nothing_behind() {
    let base = TempDir::new("abort");
    let project = TempDir::new("abort-project");
    let provider = open_provider(&base, &project);
    let identity = PublicationIdentity(Sha256Digest([0xcd; 32]));
    let mut staged = provider.stage(&identity).expect("stage");
    staged.write_all(b"never").expect("write");
    staged.abort();
    let entries: Vec<OsString> = std::fs::read_dir(base.path().join("roots/main"))
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(entries.is_empty(), "got {entries:?}");
}

/// A locator another adapter issued -- or one naming another asset root
/// -- is refused, never resolved to a path.
#[test]
fn local_dir_refuses_a_foreign_locator() {
    let base = TempDir::new("foreign");
    let project = TempDir::new("foreign-project");
    let provider = open_provider(&base, &project);
    for text in [
        "proton:main/abcd",
        &format!("local-dir:other/{}", "ab".repeat(32)),
        "local-dir:main/../escape",
        "local-dir:main/abcd",
    ] {
        let locator = omnifrons_domain::publication::ProviderLocator::new(text);
        assert!(
            matches!(
                provider.open_published(&locator).map(|_| ()),
                Err(BlobStoreError::ForeignLocator)
            ),
            "{text} must be refused as foreign"
        );
        assert_eq!(
            provider.discard(&locator),
            Err(BlobStoreError::ForeignLocator)
        );
    }
}

/// HAP-001-R14 at the adapter: a device asset path inside a registered
/// workspace root is refused before the provider exists.
#[test]
fn a_device_asset_path_inside_the_project_cannot_back_a_provider() {
    let project = TempDir::new("inside");
    let result = DeviceAssetPath::open(&project.path().join("assets"), &[&project.workspace()]);
    assert_eq!(result.err(), Some(DestinationError::InsideWorkspace));
}

// -- the JSONL catalog (D9: under the project's `.omnifrons/`) --

/// The catalog lives at `.omnifrons/catalog.jsonl`; an absent file is an
/// empty catalog, and nothing is created by a read.
#[test]
fn the_catalog_lives_under_the_projects_omnifrons_namespace() {
    let project = TempDir::new("catalog-path");
    let mut store = JsonlCatalogStore::open(&project.workspace()).expect("opens");
    assert_eq!(JsonlCatalogStore::FILE_PATH, ".omnifrons/catalog.jsonl");
    assert!(store.list().expect("empty").is_empty());
    assert!(
        !project.path().join(".omnifrons/catalog.jsonl").exists(),
        "a read creates nothing"
    );
    let publication = PublicationIdentity(Sha256Digest([0x11; 32]));
    store
        .register(sample_record(publication, "main", "report.pdf"))
        .expect("register");
    let text = std::fs::read_to_string(project.path().join(".omnifrons/catalog.jsonl"))
        .expect("the catalog file now exists");
    assert_eq!(text.lines().count(), 1, "one line per record");
    let line: serde_json::Value =
        serde_json::from_str(text.lines().next().expect("line")).expect("json");
    assert_eq!(line["schema"], 1);
    assert_eq!(line["event"], "record");
    assert_eq!(line["record"]["publicationId"], "11".repeat(32));
    assert_eq!(
        line["record"]["catalogId"],
        format!("main/{}", "11".repeat(32))
    );
    assert_eq!(line["record"]["digest"]["algorithm"], "sha256");
    assert_eq!(line["record"]["digest"]["hex"], "ab".repeat(32));
    assert_eq!(line["record"]["provider"]["state"], "pending");
    assert_eq!(line["record"]["provider"]["reason"], "no remote");
    assert_eq!(line["record"]["state"], "registered");
    assert_eq!(line["record"]["recordVersion"], 1);
    assert_eq!(line["record"]["provenance"]["producer"]["kind"], "run");
    assert_eq!(line["record"]["provenance"]["producer"]["runId"], "run-1");
    let dumped = text.to_lowercase();
    assert!(
        !dumped.contains(&project.path().to_string_lossy().to_lowercase()),
        "a record carries no device path"
    );
}

/// A truncated or malformed line, or one of another schema, fails the
/// whole read as `Corrupt`; never a partial result.
#[test]
fn a_corrupt_catalog_line_fails_the_whole_read() {
    let project = TempDir::new("catalog-corrupt");
    let mut store = JsonlCatalogStore::open(&project.workspace()).expect("opens");
    let publication = PublicationIdentity(Sha256Digest([0x11; 32]));
    store
        .register(sample_record(publication, "main", "report.pdf"))
        .expect("register");
    let path = project.path().join(".omnifrons/catalog.jsonl");
    let good = std::fs::read_to_string(&path).expect("read");

    std::fs::write(&path, format!("{good}{{\"schema\":1,\"event\":\"rec")).expect("truncate");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));

    std::fs::write(&path, good.replace("\"schema\":1", "\"schema\":2")).expect("reschema");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));

    std::fs::write(&path, format!("{good}not json\n")).expect("garbage");
    assert_eq!(store.find(&publication), Err(CatalogStoreError::Corrupt));
}

// -- the JSONL journal (the work area's `journal/publications.jsonl`) --

/// The journal file is created owner-only under the work area's
/// `journal/` directory on unix (the slice-2 store's discipline).
#[cfg(unix)]
#[test]
fn the_journal_file_is_owner_only_under_the_work_areas_journal_directory() {
    use std::os::unix::fs::PermissionsExt as _;
    let base = TempDir::new("journal-mode");
    let project = TempDir::new("journal-mode-project");
    let work_area =
        WorkAreaRoot::open(&base.path().join("wa"), &[&project.workspace()]).expect("opens");
    let _journal = JsonlPublicationJournal::open(&work_area).expect("opens");
    let path = work_area
        .journal_dir()
        .join(JsonlPublicationJournal::FILE_NAME);
    assert_eq!(JsonlPublicationJournal::FILE_NAME, "publications.jsonl");
    let mode = std::fs::metadata(&path)
        .expect("created on open")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

/// A corrupt journal line fails the whole replay.
#[test]
fn a_corrupt_journal_line_fails_the_whole_replay() {
    let base = TempDir::new("journal-corrupt");
    let project = TempDir::new("journal-corrupt-project");
    let work_area =
        WorkAreaRoot::open(&base.path().join("wa"), &[&project.workspace()]).expect("opens");
    let journal = JsonlPublicationJournal::open(&work_area).expect("opens");
    let path = work_area
        .journal_dir()
        .join(JsonlPublicationJournal::FILE_NAME);
    std::fs::write(&path, "{\"schema\":1,\"event\":\"appro\n").expect("truncated line");
    assert_eq!(journal.replay(), Err(JournalError::Corrupt));
    std::fs::write(&path, "{\"schema\":7,\"event\":\"approved\"}\n").expect("other schema");
    assert_eq!(journal.replay(), Err(JournalError::Corrupt));
}

// -- entry ops: identity by handle, removal relative to the directory --

/// Open a directory handle for a fixture. Windows refuses a plain
/// `File::open` on a directory: `FILE_FLAG_BACKUP_SEMANTICS` is required,
/// as the production preparer documents.
#[cfg(unix)]
fn open_dir(path: &Path) -> DirectoryHandle {
    DirectoryHandle::new(File::open(path).expect("open dir"))
}

#[cfg(windows)]
fn open_dir(path: &Path) -> DirectoryHandle {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .expect("open dir");
    DirectoryHandle::new(file)
}

/// Unix: the path names the handle's file -> `SameFile`; a different file
/// swapped in -> `DifferentFile`; a symbolic link planted at the name is
/// the link's own identity, never followed -> `DifferentFile`; nothing at
/// the name -> `Missing`. Windows: `Unverifiable` (disclosed).
#[test]
fn entry_identity_follows_the_handle_not_the_name() {
    let dir = TempDir::new("identity");
    std::fs::write(dir.path().join("a.pdf"), b"a").expect("write a");
    let handle = File::open(dir.path().join("a.pdf")).expect("open a");
    let ops = FsOutboxEntryOps::new();
    let dir_handle = open_dir(dir.path());
    let name = OsStr::new("a.pdf");

    let same = ops.identity(&dir_handle, dir.path(), name, &handle);
    #[cfg(unix)]
    assert_eq!(same, EntryIdentity::SameFile);
    #[cfg(not(unix))]
    assert_eq!(same, EntryIdentity::Unverifiable);

    #[cfg(unix)]
    {
        std::fs::remove_file(dir.path().join("a.pdf")).expect("unlink");
        assert_eq!(
            ops.identity(&dir_handle, dir.path(), name, &handle),
            EntryIdentity::Missing
        );
        std::fs::write(dir.path().join("a.pdf"), b"a").expect("a different file, same bytes");
        assert_eq!(
            ops.identity(&dir_handle, dir.path(), name, &handle),
            EntryIdentity::DifferentFile,
            "same bytes at the name is still a different file"
        );
        std::fs::remove_file(dir.path().join("a.pdf")).expect("unlink");
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), dir.path().join("a.pdf"))
            .expect("plant a link");
        assert_eq!(
            ops.identity(&dir_handle, dir.path(), name, &handle),
            EntryIdentity::DifferentFile,
            "a link at the name is never followed"
        );
    }
}

/// Unix: `unlink` removes the entry through the directory handle and
/// refuses a directory.
#[cfg(unix)]
#[test]
fn entry_unlink_removes_the_named_file_relative_to_the_directory_handle() {
    let dir = TempDir::new("unlink");
    std::fs::write(dir.path().join("a.pdf"), b"a").expect("write");
    std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
    let ops = FsOutboxEntryOps::new();
    let dir_handle = open_dir(dir.path());
    ops.unlink(&dir_handle, dir.path(), OsStr::new("a.pdf"))
        .expect("unlink");
    assert!(!dir.path().join("a.pdf").exists());
    assert!(
        ops.unlink(&dir_handle, dir.path(), OsStr::new("sub"))
            .is_err(),
        "a directory is never removed as an entry"
    );
    assert!(dir.path().join("sub").is_dir());
}

// -- end to end over the real adapters --

struct RealFixture {
    project: TempDir,
    base: TempDir,
    work_area: WorkAreaRoot,
    run_dir: PathBuf,
}

impl RealFixture {
    fn new(label: &str) -> Self {
        let project = TempDir::new(label);
        let base = TempDir::new(&format!("{label}-device"));
        let work_area = WorkAreaRoot::open(&base.path().join("wa"), &[&project.workspace()])
            .expect("work area");
        let run_dir = project.path().join(".omnifrons/outbox/run-1");
        std::fs::create_dir_all(&run_dir).expect("run dir");
        Self {
            project,
            base,
            work_area,
            run_dir,
        }
    }

    fn approval(&self, name: &str, bytes: &[u8]) -> ArtifactApproval {
        let hasher = Sha2Hasher::new();
        let project = derive_project_identity(&hasher, &self.project.workspace());
        let digest = hasher.sha256(bytes);
        let publication_id = derive_publication_identity(&hasher, &project, &digest);
        let approved_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_399);
        let run_id = RunId::new("run-1").expect("valid");
        ArtifactApproval {
            approval_id: derive_artifact_approval_id(&hasher, &publication_id, approved_at),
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
            asset_root_id: asset_root(),
            adapter_id: None,
            executable_approval: None,
            approver: DeviceLocalUser,
            approved_at,
            source: ApprovalSource::Outbox,
        }
    }

    fn source(&self, name: &str) -> CandidateSource {
        CandidateSource {
            dir: open_dir(&self.run_dir),
            dir_path: self.run_dir.clone(),
            file_name: OsString::from(name),
            handle: File::open(self.run_dir.join(name)).expect("open entry"),
        }
    }
}

const PDF: &[u8] = b"%PDF-1.7\nomnifrons real adapters\n";

/// The whole transaction over the real adapters: the copy lands in the
/// device asset path, the record in `.omnifrons/catalog.jsonl`, the journal
/// under the work area, and the entry is removed from the outbox only at
/// the end.
#[test]
fn a_publication_over_the_real_adapters_registers_and_removes_the_entry() {
    let fixture = RealFixture::new("real-happy");
    std::fs::write(fixture.run_dir.join("report.pdf"), PDF).expect("entry");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    let workspace = fixture.project.workspace();
    let provider = open_provider(&fixture.base, &fixture.project);
    let mut catalog = JsonlCatalogStore::open(&workspace).expect("catalog");
    let mut journal = JsonlPublicationJournal::open(&fixture.work_area).expect("journal");
    let hasher = Sha2Hasher::new();
    let ops = FsOutboxEntryOps::new();
    let clock = FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401));
    let mut states = Vec::new();

    let published = publish(
        PublishPorts {
            hasher: &hasher,
            provider: &provider,
            catalog: &mut catalog,
            journal: &mut journal,
            entry_ops: &ops,
            clock: &clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &approval,
        source,
        &mut |event| states.push(event.state),
    )
    .expect("registered");

    assert_eq!(published.state, ArtifactState::Registered);
    let copy = fixture
        .base
        .path()
        .join("roots/main")
        .join(approval.publication_id.to_hex());
    assert_eq!(std::fs::read(&copy).expect("the copy"), PDF);
    assert_eq!(catalog.list().expect("list").len(), 1);
    assert!(
        fixture
            .project
            .path()
            .join(".omnifrons/catalog.jsonl")
            .is_file()
    );
    assert_eq!(
        states,
        vec![ArtifactState::PublishedLocal, ArtifactState::Registered]
    );
    // Unix removes the entry through the directory handle; elsewhere the
    // identity check is unverifiable and the entry stays (disclosed).
    #[cfg(unix)]
    assert!(
        !fixture.run_dir.join("report.pdf").exists(),
        "removed only after both steps"
    );
    #[cfg(not(unix))]
    assert!(fixture.run_dir.join("report.pdf").exists());
    let journal_text = std::fs::read_to_string(
        fixture
            .work_area
            .journal_dir()
            .join(JsonlPublicationJournal::FILE_NAME),
    )
    .expect("journal");
    assert_eq!(
        journal_text.lines().count(),
        4,
        "published-local, registered, provider-upload, cleanup"
    );
}

/// HAP-001-R18 over the real adapters (unix, where identity is compared by
/// handle): a file swapped at the path after the handle was opened renders
/// `outbox-escape`, nothing reaches the device asset path, and the held
/// bytes survive as a recovery entry outside the project.
#[cfg(unix)]
#[test]
fn a_swapped_entry_is_outbox_escape_with_the_approved_bytes_recovered() {
    let fixture = RealFixture::new("real-swap");
    std::fs::write(fixture.run_dir.join("report.pdf"), PDF).expect("entry");
    let approval = fixture.approval("report.pdf", PDF);
    let source = fixture.source("report.pdf");
    std::fs::remove_file(fixture.run_dir.join("report.pdf")).expect("unlink");
    std::fs::write(fixture.run_dir.join("report.pdf"), b"%PDF-1.7\nswapped\n").expect("swap");
    let workspace = fixture.project.workspace();
    let provider = open_provider(&fixture.base, &fixture.project);
    let mut catalog = JsonlCatalogStore::open(&workspace).expect("catalog");
    let mut journal = JsonlPublicationJournal::open(&fixture.work_area).expect("journal");
    let hasher = Sha2Hasher::new();
    let ops = FsOutboxEntryOps::new();
    let clock = FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401));

    let error = publish(
        PublishPorts {
            hasher: &hasher,
            provider: &provider,
            catalog: &mut catalog,
            journal: &mut journal,
            entry_ops: &ops,
            clock: &clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("outbox-escape");
    let PublishError::OutboxEscape {
        recovery: Some(recovery),
    } = error
    else {
        panic!("expected outbox-escape with a recovery entry, got {error:?}");
    };
    assert_eq!(recovery, approval.digest);
    let recovered = fixture.work_area.recovery_dir().join(recovery.to_hex());
    assert_eq!(std::fs::read(&recovered).expect("recovery entry"), PDF);
    assert!(
        !recovered.starts_with(fixture.project.path()),
        "the recovery entry is outside the project"
    );
    assert!(
        std::fs::read_dir(fixture.base.path().join("roots/main"))
            .expect("list")
            .next()
            .is_none(),
        "nothing reached the device asset path"
    );
    assert!(catalog.list().expect("list").is_empty());
    assert_eq!(
        std::fs::read(fixture.run_dir.join("report.pdf")).expect("the swapped file stays"),
        b"%PDF-1.7\nswapped\n"
    );
}

/// Spike slice 5c (HAP-001-R11, R36) over the real adapters: an approval
/// made from the whole-outbox inventory -- no run -- registers a record
/// whose `producer` is `unattributed`, carrying the run subdirectory the
/// entry sat under as `foundUnderRunId` when there was one and `null` for
/// an outbox-root entry, with no run id, adapter id, or approval reference
/// standing in; the journal's `approved` line carries `runId: null` and
/// replays as such.
/// Run the transaction over the real adapters for `approval` from
/// `source`, expecting it to register.
fn publish_over_real_adapters(
    fixture: &RealFixture,
    provider: &LocalDirBlobStore,
    catalog: &mut JsonlCatalogStore,
    journal: &mut JsonlPublicationJournal,
    approval: &ArtifactApproval,
    source: CandidateSource,
) -> omnifrons_app::publication::Published {
    let workspace = fixture.project.workspace();
    let hasher = Sha2Hasher::new();
    let ops = FsOutboxEntryOps::new();
    let clock = FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401));
    publish(
        PublishPorts {
            hasher: &hasher,
            provider,
            catalog,
            journal,
            entry_ops: &ops,
            clock: &clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        approval,
        source,
        &mut |_| {},
    )
    .expect("registered")
}

/// The two unattributed records the test below registers, checked both
/// ways: the catalog file's own text -- the wire shape HAP-001-R36 names
/// -- and, per R3-006, the same records read back through
/// `JsonlCatalogStore::list()` as typed values, so the location fact is
/// proven to survive the store's own parse and not only its serialization.
fn assert_unattributed_records(
    fixture: &RealFixture,
    catalog: &JsonlCatalogStore,
    under_run: &PublicationIdentity,
    root: &PublicationIdentity,
) {
    let catalog_text =
        std::fs::read_to_string(fixture.project.path().join(".omnifrons/catalog.jsonl"))
            .expect("the catalog file");
    let records: Vec<serde_json::Value> = catalog_text
        .lines()
        .map(|line| serde_json::from_str(line).expect("json"))
        .collect();
    assert_eq!(records.len(), 2, "one record per publication");
    assert_eq!(
        records[0]["record"]["provenance"]["producer"],
        serde_json::json!({"kind": "unattributed", "foundUnderRunId": "run-1"})
    );
    assert_eq!(
        records[1]["record"]["provenance"]["producer"],
        serde_json::json!({"kind": "unattributed", "foundUnderRunId": null})
    );

    let listed = catalog.list().expect("list");
    assert_eq!(listed.len(), 2, "one record per publication");
    let producer_of = |publication: &PublicationIdentity| {
        listed
            .iter()
            .find(|record| record.publication_id == *publication)
            .map(|record| record.provenance.producer.clone())
            .expect("a record for that publication")
    };
    assert_eq!(
        producer_of(under_run),
        Producer::Unattributed {
            found_under: Some(RunId::new("run-1").expect("valid")),
        }
    );
    assert_eq!(
        producer_of(root),
        Producer::Unattributed { found_under: None }
    );
}

#[test]
fn an_unattributed_approval_over_the_real_adapters_registers_producer_unattributed() {
    const DROPPED: &[u8] = b"%PDF-1.7\ndropped at the outbox root\n";
    let fixture = RealFixture::new("real-unattributed");
    let workspace = fixture.project.workspace();
    let provider = open_provider(&fixture.base, &fixture.project);
    let mut catalog = JsonlCatalogStore::open(&workspace).expect("catalog");
    let mut journal = JsonlPublicationJournal::open(&fixture.work_area).expect("journal");

    // Under a run subdirectory no remembered run's inventory covers.
    std::fs::write(fixture.run_dir.join("stray.pdf"), PDF).expect("entry");
    let mut under_run = fixture.approval("stray.pdf", PDF);
    under_run.run_id = None;
    under_run.attribution = Attribution::Unattributed;
    journal
        .append(&JournalEntry::Approved(Box::new(under_run.clone())))
        .expect("the approved line");
    let source = fixture.source("stray.pdf");
    let published = publish_over_real_adapters(
        &fixture,
        &provider,
        &mut catalog,
        &mut journal,
        &under_run,
        source,
    );
    assert_eq!(
        published.record.provenance.producer,
        Producer::Unattributed {
            found_under: Some(RunId::new("run-1").expect("valid")),
        }
    );

    // At the outbox root: found under no run.
    let outbox_dir = fixture.project.path().join(".omnifrons/outbox");
    std::fs::write(outbox_dir.join("dropped.pdf"), DROPPED).expect("root entry");
    let mut root = fixture.approval("dropped.pdf", DROPPED);
    root.run_id = None;
    root.name = "dropped.pdf".to_string();
    root.attribution = Attribution::Unattributed;
    let source = CandidateSource {
        dir: open_dir(&outbox_dir),
        dir_path: outbox_dir.clone(),
        file_name: OsString::from("dropped.pdf"),
        handle: File::open(outbox_dir.join("dropped.pdf")).expect("open the entry"),
    };
    let published = publish_over_real_adapters(
        &fixture,
        &provider,
        &mut catalog,
        &mut journal,
        &root,
        source,
    );
    assert_eq!(
        published.record.provenance.producer,
        Producer::Unattributed { found_under: None }
    );

    assert_unattributed_records(
        &fixture,
        &catalog,
        &under_run.publication_id,
        &root.publication_id,
    );

    let journal_text = std::fs::read_to_string(
        fixture
            .work_area
            .journal_dir()
            .join(JsonlPublicationJournal::FILE_NAME),
    )
    .expect("journal");
    let approved: serde_json::Value =
        serde_json::from_str(journal_text.lines().next().expect("the approved line"))
            .expect("json");
    assert_eq!(approved["event"], "approved");
    assert_eq!(approved["runId"], serde_json::Value::Null);
    assert_eq!(
        approved["attribution"],
        serde_json::json!({"kind": "unattributed"})
    );
    assert_eq!(approved["adapterId"], serde_json::Value::Null);
    let replayed = journal.replay().expect("replay");
    assert!(
        matches!(&replayed[0], JournalEntry::Approved(approval) if approval.run_id.is_none()),
        "the null run replays as no run"
    );
}

// -- the catalog's documented corruption branches (R3-005) --

/// A registered catalog and its file text, for the crafted-line cases.
fn registered_catalog(label: &str) -> (TempDir, JsonlCatalogStore, String) {
    let project = TempDir::new(label);
    let mut store = JsonlCatalogStore::open(&project.workspace()).expect("opens");
    let publication = PublicationIdentity(Sha256Digest([0x11; 32]));
    store
        .register(sample_record(publication, "main", "report.pdf"))
        .expect("register");
    let text = std::fs::read_to_string(project.path().join(".omnifrons/catalog.jsonl"))
        .expect("the catalog file");
    (project, store, text)
}

/// Two record lines carrying the same publication identity are corrupt:
/// one record per identity is the invariant (HAP-001-R23), and a log that
/// breaks it fails closed rather than picking one.
#[test]
fn two_records_with_one_publication_identity_are_corrupt() {
    let (project, store, good) = registered_catalog("catalog-dup-record");
    std::fs::write(
        project.path().join(".omnifrons/catalog.jsonl"),
        format!("{good}{good}"),
    )
    .expect("write");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));
}

/// An alias naming a publication no record line registered is corrupt.
#[test]
fn an_alias_naming_no_record_is_corrupt() {
    let (project, store, good) = registered_catalog("catalog-orphan-alias");
    let orphan = format!(
        "{{\"schema\":1,\"event\":\"alias\",\"publicationId\":\"{}\",\"name\":\"x.pdf\",\"at\":{{\"secs\":1,\"nanos\":0}}}}\n",
        "22".repeat(32)
    );
    std::fs::write(
        project.path().join(".omnifrons/catalog.jsonl"),
        format!("{good}{orphan}"),
    )
    .expect("write");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));
}

/// A record whose `catalogId` disagrees with the identity rebuilt from its
/// `assetRootId` and `publicationId` is corrupt.
#[test]
fn a_record_whose_catalog_id_disagrees_with_its_identity_is_corrupt() {
    let (project, store, good) = registered_catalog("catalog-id-mismatch");
    let edited = good.replace("\"catalogId\":\"main/", "\"catalogId\":\"other/");
    assert_ne!(edited, good, "the fixture line carries the catalogId");
    std::fs::write(project.path().join(".omnifrons/catalog.jsonl"), edited).expect("write");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));
}

// -- the provider-state line (L8) --

/// A `synced` change for the provider-state tests.
fn synced_change() -> omnifrons_domain::publication::ProviderStateChange {
    omnifrons_domain::publication::ProviderStateChange {
        state: omnifrons_domain::publication::ProviderState::Synced,
        reason: None,
        confirmation_kind: Some("listing-size".to_string()),
        // A multiple of 100 ns: Windows keeps `SystemTime` in 100 ns ticks.
        at: SystemTime::UNIX_EPOCH + Duration::new(1_725_782_500, 700),
    }
}

/// The new line kind is an append-only `provider-state` event: schema 1,
/// the publication id, the state, its reason and confirmation kind, and
/// the time in the alias line's own shape. No path, and the earlier lines
/// are byte-identical afterwards.
#[test]
fn a_provider_state_change_appends_one_line_and_leaves_the_earlier_lines_alone() {
    let (project, store, before) = registered_catalog("catalog-provider-state-line");
    store
        .record_provider_state(
            &PublicationIdentity(Sha256Digest([0x11; 32])),
            synced_change(),
        )
        .expect("append");
    let after = std::fs::read_to_string(project.path().join(".omnifrons/catalog.jsonl"))
        .expect("the catalog file");
    assert!(
        after.starts_with(&before),
        "the earlier lines are byte-identical"
    );
    let added = &after[before.len()..];
    assert_eq!(
        added,
        format!(
            "{{\"event\":\"provider-state\",\"schema\":1,\"publicationId\":\"{}\",\"state\":\"synced\",\"reason\":null,\"confirmationKind\":\"listing-size\",\"at\":{{\"secs\":1725782500,\"nanos\":700}}}}\n",
            "11".repeat(32)
        )
    );
    assert!(
        !after
            .to_lowercase()
            .contains(&project.path().to_string_lossy().to_lowercase()),
        "a provider-state line carries no device path"
    );
}

/// A catalog that holds only `record` and `alias` lines reads exactly as
/// it did before the new line kind existed.
#[test]
fn a_catalog_of_record_and_alias_lines_alone_reads_as_before() {
    let (project, store, good) = registered_catalog("catalog-old-lines");
    let alias = format!(
        "{{\"event\":\"alias\",\"schema\":1,\"publicationId\":\"{}\",\"name\":\"copy.pdf\",\"at\":{{\"secs\":1,\"nanos\":0}}}}\n",
        "11".repeat(32)
    );
    std::fs::write(
        project.path().join(".omnifrons/catalog.jsonl"),
        format!("{good}{alias}"),
    )
    .expect("write");
    let records = store.list().expect("an old-format catalog reads");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].names,
        vec![
            DisplayName::sanitize("report.pdf"),
            DisplayName::sanitize("copy.pdf")
        ]
    );
    assert_eq!(
        records[0].provider.state,
        omnifrons_domain::publication::ProviderState::Pending
    );
    assert_eq!(records[0].state, ArtifactState::Registered);
}

/// A provider-state line naming no record is corrupt: it never creates
/// one.
#[test]
fn a_provider_state_line_naming_no_record_is_corrupt() {
    let (project, store, good) = registered_catalog("catalog-orphan-provider-state");
    let orphan = format!(
        "{{\"event\":\"provider-state\",\"schema\":1,\"publicationId\":\"{}\",\"state\":\"failed\",\"reason\":\"provider-failed\",\"confirmationKind\":null,\"at\":{{\"secs\":1,\"nanos\":0}}}}\n",
        "22".repeat(32)
    );
    std::fs::write(
        project.path().join(".omnifrons/catalog.jsonl"),
        format!("{good}{orphan}"),
    )
    .expect("write");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));
}

/// A provider-state line that no change could have written (a `synced`
/// state without its confirmation kind, an unknown state token, an extra
/// field) is corrupt.
#[test]
fn a_provider_state_line_that_cannot_be_decoded_exactly_is_corrupt() {
    let (project, store, good) = registered_catalog("catalog-bad-provider-state");
    let id = "11".repeat(32);
    let at = "\"at\":{\"secs\":1,\"nanos\":0}";
    for body in [
        format!("\"state\":\"synced\",\"reason\":null,\"confirmationKind\":null,{at}"),
        format!("\"state\":\"synced\",\"reason\":\"x\",\"confirmationKind\":\"k\",{at}"),
        format!("\"state\":\"pending\",\"reason\":null,\"confirmationKind\":\"k\",{at}"),
        format!(
            "\"state\":\"unprovisioned-secret\",\"reason\":null,\"confirmationKind\":null,{at}"
        ),
        format!("\"state\":\"pending\",\"reason\":null,\"confirmationKind\":null,\"extra\":1,{at}"),
    ] {
        let line = format!(
            "{{\"event\":\"provider-state\",\"schema\":1,\"publicationId\":\"{id}\",{body}}}\n"
        );
        std::fs::write(
            project.path().join(".omnifrons/catalog.jsonl"),
            format!("{good}{line}"),
        )
        .expect("write");
        assert_eq!(store.list(), Err(CatalogStoreError::Corrupt), "{line}");
    }
}

/// Fail-closed by design: a reader meeting a line kind it does not know
/// refuses the whole file. This is what an older build does with a
/// `provider-state` line, pinned here with a kind this build does not know.
#[test]
fn a_line_kind_the_reader_does_not_know_fails_the_whole_read() {
    let (project, store, good) = registered_catalog("catalog-unknown-kind");
    let unknown = format!(
        "{{\"event\":\"tombstone\",\"schema\":1,\"publicationId\":\"{}\"}}\n",
        "11".repeat(32)
    );
    std::fs::write(
        project.path().join(".omnifrons/catalog.jsonl"),
        format!("{good}{unknown}"),
    )
    .expect("write");
    assert_eq!(store.list(), Err(CatalogStoreError::Corrupt));
    assert_eq!(
        std::fs::read_to_string(project.path().join(".omnifrons/catalog.jsonl")).expect("read"),
        format!("{good}{unknown}"),
        "a refused read changes nothing"
    );
}

/// The `provider-upload` step round-trips through the journal file and an
/// unknown step token still fails the replay.
#[test]
fn the_provider_upload_step_round_trips_through_the_journal() {
    let project = TempDir::new("journal-provider-upload");
    let base = TempDir::new("journal-provider-upload-base");
    let work_area =
        WorkAreaRoot::open(&base.path().join("wa"), &[&project.workspace()]).expect("opens");
    let mut journal = JsonlPublicationJournal::open(&work_area).expect("journal");
    let journal_file = work_area
        .journal_dir()
        .join(JsonlPublicationJournal::FILE_NAME);
    let entry = JournalEntry::Step(Box::new(omnifrons_domain::publication::StepEntry {
        publication_id: PublicationIdentity(Sha256Digest([0x11; 32])),
        approval_id: omnifrons_domain::publication::ArtifactApprovalId(7),
        step: omnifrons_domain::publication::JournalStep::ProviderUpload,
        outcome: omnifrons_domain::publication::StepOutcome::Deferred,
        digest: Sha256Digest([0xab; 32]),
        reason: Some("unprovisioned-secret".to_string()),
        at: SystemTime::UNIX_EPOCH + Duration::new(5, 0),
        record: None,
        recovery: None,
    }));
    journal.append(&entry).expect("append");
    assert_eq!(journal.replay().expect("replay"), vec![entry]);
    let text = std::fs::read_to_string(&journal_file).expect("journal file");
    assert!(text.contains("\"step\":\"provider-upload\""), "{text}");
    std::fs::write(
        &journal_file,
        text.replace("provider-upload", "provider-teleport"),
    )
    .expect("rewrite");
    assert_eq!(journal.replay(), Err(JournalError::Corrupt));
}

// -- staging names (R1-003) --

/// Two stages of the same identity write two distinct staging files, so a
/// concurrent writer -- another shell, since one shell serializes its own
/// publications -- never truncates a copy in flight; aborting both leaves
/// nothing.
#[test]
fn local_dir_stages_the_same_identity_twice_under_distinct_staging_names() {
    let base = TempDir::new("stage-twice");
    let project = TempDir::new("stage-twice-project");
    let provider = open_provider(&base, &project);
    let identity = PublicationIdentity(Sha256Digest([0xee; 32]));
    let root = base.path().join("roots/main");

    let mut first = provider.stage(&identity).expect("stage");
    let mut second = provider.stage(&identity).expect("stage again");
    first.write_all(b"one").expect("write");
    second.write_all(b"two").expect("write");
    let staging: Vec<OsString> = std::fs::read_dir(&root)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().ends_with(".part"))
        .collect();
    assert_eq!(
        staging.len(),
        2,
        "two staged copies, two staging files, got {staging:?}"
    );
    second.abort();
    first.abort();
    assert!(
        std::fs::read_dir(&root).expect("list").next().is_none(),
        "nothing left behind"
    );
}

// -- a non-regular held handle (R3-007) --

/// Unix: a FIFO opened without blocking as the held handle is refused as
/// `outbox-escape` by the handle's own metadata; nothing is staged and no
/// recovery entry is written. (A FIFO has no Windows equivalent.)
#[cfg(unix)]
#[test]
fn a_fifo_held_handle_is_outbox_escape_with_nothing_staged() {
    let fixture = RealFixture::new("fifo");
    let fifo = fixture.run_dir.join("pipe.pdf");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).expect("mkfifo");
    let fd = nix::fcntl::open(
        &fifo,
        nix::fcntl::OFlag::O_RDONLY | nix::fcntl::OFlag::O_NONBLOCK,
        nix::sys::stat::Mode::empty(),
    )
    .expect("a FIFO with no writer opens without blocking under O_NONBLOCK");
    let handle = File::from(fd);
    let approval = fixture.approval("pipe.pdf", b"");
    let source = CandidateSource {
        dir: open_dir(&fixture.run_dir),
        dir_path: fixture.run_dir.clone(),
        file_name: OsString::from("pipe.pdf"),
        handle,
    };
    let workspace = fixture.project.workspace();
    let provider = open_provider(&fixture.base, &fixture.project);
    let mut catalog = JsonlCatalogStore::open(&workspace).expect("catalog");
    let mut journal = JsonlPublicationJournal::open(&fixture.work_area).expect("journal");
    let hasher = Sha2Hasher::new();
    let ops = FsOutboxEntryOps::new();
    let clock = FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401));

    let error = publish(
        PublishPorts {
            hasher: &hasher,
            provider: &provider,
            catalog: &mut catalog,
            journal: &mut journal,
            entry_ops: &ops,
            clock: &clock,
            work_area: &fixture.work_area,
            workspaces: &[&workspace],
        },
        &approval,
        source,
        &mut |_| {},
    )
    .expect_err("a FIFO is not a regular file");
    assert!(
        matches!(error, PublishError::OutboxEscape { recovery: None }),
        "got {error:?}"
    );
    assert!(
        std::fs::read_dir(fixture.base.path().join("roots/main"))
            .expect("list")
            .next()
            .is_none(),
        "nothing staged"
    );
    assert!(catalog.list().expect("list").is_empty());
    assert!(
        std::fs::read_dir(fixture.work_area.recovery_dir())
            .expect("list")
            .next()
            .is_none(),
        "no recovery entry for a non-regular handle"
    );
}
