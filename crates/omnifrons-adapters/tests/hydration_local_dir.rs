//! Hydration conformance against a real destination (HAP-001-R27;
//! target-architecture.md invariant 12; ADR-0003 acceptance evidence):
//! the destination is a `LocalDirBlobStore` over a temp directory, the
//! digest is the real SHA-256, and the source is another local directory
//! store (or a wrapper that fails mid-stream). Intact bytes become visible
//! as `local`; every failure leaves the destination directory empty -- no
//! final file and no staged `.part` file.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::{LocalDirBlobStore, Sha2Hasher};
use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, DeviceAssetPath, ProviderCapabilities, ProviderConfirmation,
    StagedObject,
};
use omnifrons_app::content_hasher::ContentHasher;
use omnifrons_app::contract::publication::sample_record;
use omnifrons_app::hydration::{HydrationError, HydrationPorts, hydrate};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::publication::{
    AssetRootId, Availability, CatalogRecord, ProviderLocator, ProviderState, PublicationIdentity,
};

const BODY: &[u8] = b"the heavy asset bytes, verified before they are visible";

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-hydration-test-{}-{label}-{n}",
            std::process::id()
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

fn store(dir: &TempDir, root: &str) -> LocalDirBlobStore {
    let device_path =
        DeviceAssetPath::open(&dir.path().join(root), &[]).expect("the device asset path opens");
    LocalDirBlobStore::open(&device_path, AssetRootId::new(root).expect("valid"))
}

fn identity() -> PublicationIdentity {
    PublicationIdentity(Sha256Digest([5; 32]))
}

/// Publish `bytes` into `source` under the fixture identity and return a
/// `synced` record whose digest and size describe `BODY`, not `bytes`, so
/// the same helper builds intact and corrupt sources.
fn seed(source: &LocalDirBlobStore, bytes: &[u8]) -> CatalogRecord {
    let mut staged = source.stage(&identity()).expect("stage at the source");
    staged.write_all(bytes).expect("write at the source");
    let locator = staged.commit().expect("commit at the source");
    let mut record = sample_record(identity(), "src", "a.pdf");
    record.provider.state = ProviderState::Synced;
    record.provider.reason = None;
    record.provider.locator = Some(locator);
    record.digest = Sha2Hasher.sha256(BODY);
    record.size = BODY.len() as u64;
    record
}

fn run(
    record: &CatalogRecord,
    source: &dyn BlobStorePort,
    destination: &LocalDirBlobStore,
) -> Result<Availability, HydrationError> {
    hydrate(
        record,
        &HydrationPorts {
            source,
            destination,
            hasher: &Sha2Hasher,
        },
    )
}

fn entries(dir: &TempDir, root: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.path().join(root))
        .expect("the destination directory exists")
        .map(|entry| {
            entry
                .expect("readable entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn intact_bytes_become_local_and_the_copy_is_byte_identical() {
    let dir = TempDir::new("intact");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let record = seed(&source, BODY);
    assert_eq!(run(&record, &source, &destination), Ok(Availability::Local));
    assert_eq!(entries(&dir, "dst"), [identity().to_hex()]);
    let copy = std::fs::read(dir.path().join("dst").join(identity().to_hex())).expect("copy");
    assert_eq!(copy, BODY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join("dst").join(identity().to_hex()))
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "the copy is owner-only");
    }
}

#[test]
fn corrupt_bytes_stay_remote_only_and_leave_no_file_behind() {
    let dir = TempDir::new("corrupt");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let mut corrupt = BODY.to_vec();
    corrupt[3] ^= 0xff;
    let record = seed(&source, &corrupt);
    let error = run(&record, &source, &destination).expect_err("a digest mismatch is refused");
    assert_eq!(error, HydrationError::IntegrityMismatch);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_eq!(entries(&dir, "dst"), Vec::<String>::new());
}

#[test]
fn short_and_long_bodies_stay_remote_only_and_leave_no_file_behind() {
    for (label, bytes) in [
        ("short", BODY[..BODY.len() - 1].to_vec()),
        ("long", [BODY, b" and more"].concat()),
    ] {
        let dir = TempDir::new(label);
        let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
        let record = seed(&source, &bytes);
        assert_eq!(
            run(&record, &source, &destination),
            Err(HydrationError::IntegrityMismatch),
            "{label} body"
        );
        assert_eq!(entries(&dir, "dst"), Vec::<String>::new(), "{label} body");
    }
}

/// A source that serves `BODY` for ten bytes and then fails the read.
struct DropsMidStream;

struct Resets {
    served: usize,
}

impl Read for Resets {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.served >= 10 {
            return Err(std::io::Error::other("connection reset"));
        }
        let count = (10 - self.served).min(buf.len());
        buf[..count].copy_from_slice(&BODY[self.served..self.served + count]);
        self.served += count;
        Ok(count)
    }
}

impl BlobStorePort for DropsMidStream {
    fn capabilities(&self) -> ProviderCapabilities {
        panic!("not consulted");
    }

    fn stage(
        &self,
        _identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        panic!("never written");
    }

    fn open_published(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        Ok(Box::new(Resets { served: 0 }))
    }

    fn discard(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        panic!("never discarded");
    }

    fn upload(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        // No remote: there is nothing to send, and the record stays pending.
        Ok(())
    }

    fn confirm(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Option<ProviderConfirmation>, BlobStoreError> {
        panic!("never confirmed");
    }
}

#[test]
fn a_provider_failure_mid_stream_stays_remote_only_and_leaves_no_staged_file() {
    let dir = TempDir::new("midstream");
    let (real, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let record = seed(&real, BODY);
    let error = run(&record, &DropsMidStream, &destination).expect_err("the read failed");
    assert_eq!(error, HydrationError::ProviderFailed);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_eq!(
        entries(&dir, "dst"),
        Vec::<String>::new(),
        "neither a final file nor a .part file remains"
    );
}

#[test]
fn a_missing_source_object_and_a_foreign_locator_stay_remote_only() {
    let dir = TempDir::new("missing");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let mut record = seed(&source, BODY);
    std::fs::remove_file(dir.path().join("src").join(identity().to_hex())).expect("remove");
    assert_eq!(
        run(&record, &source, &destination),
        Err(HydrationError::ObjectMissing)
    );
    assert_eq!(
        entries(&dir, "dst"),
        Vec::<String>::new(),
        "the copy staged before the failed open was aborted"
    );
    record.provider.locator = Some(ProviderLocator::new("elsewhere:main/not-a-hash"));
    assert_eq!(
        run(&record, &source, &destination),
        Err(HydrationError::BrokenLocator)
    );
    assert_eq!(entries(&dir, "dst"), Vec::<String>::new());
}

#[test]
fn a_record_that_is_not_synced_is_refused_before_the_destination_is_touched() {
    let dir = TempDir::new("notsynced");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let mut record = seed(&source, BODY);
    record.provider.state = ProviderState::Pending;
    assert_eq!(
        run(&record, &source, &destination),
        Err(HydrationError::NotSynced)
    );
    assert_eq!(entries(&dir, "dst"), Vec::<String>::new());
}

#[test]
fn a_destination_that_cannot_stage_fails_closed() {
    let dir = TempDir::new("nodest");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let record = seed(&source, BODY);
    std::fs::remove_dir_all(dir.path().join("dst")).expect("remove the destination");
    assert_eq!(
        run(&record, &source, &destination),
        Err(HydrationError::DestinationFailed)
    );
}

#[test]
fn a_failed_re_hydration_keeps_the_previous_verified_copy_and_no_staged_file() {
    let dir = TempDir::new("rehydrate");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let record = seed(&source, BODY);
    assert_eq!(run(&record, &source, &destination), Ok(Availability::Local));
    // The source later serves corrupt bytes for the same record.
    let mut corrupt = BODY.to_vec();
    corrupt[0] ^= 0xff;
    std::fs::write(dir.path().join("src").join(identity().to_hex()), &corrupt)
        .expect("corrupt the source");
    assert_eq!(
        run(&record, &source, &destination),
        Err(HydrationError::IntegrityMismatch)
    );
    assert_eq!(entries(&dir, "dst"), [identity().to_hex()]);
    let kept = std::fs::read(dir.path().join("dst").join(identity().to_hex())).expect("copy");
    assert_eq!(kept, BODY, "the previous verified copy is untouched");
}

#[test]
fn a_failed_commit_leaves_no_staged_file_and_no_visible_copy() {
    let dir = TempDir::new("commitfails");
    let (source, destination) = (store(&dir, "src"), store(&dir, "dst"));
    let record = seed(&source, BODY);
    // A non-empty directory squats on the final name, so the commit's
    // rename of the verified copy onto it fails deterministically.
    let squatter = dir.path().join("dst").join(identity().to_hex());
    std::fs::create_dir(&squatter).expect("squat on the final name");
    std::fs::write(squatter.join("keep"), b"x").expect("make it non-empty");
    let error = run(&record, &source, &destination).expect_err("the commit fails");
    assert_eq!(error, HydrationError::DestinationFailed);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_eq!(
        entries(&dir, "dst"),
        [identity().to_hex()],
        "only the squatter remains: no .part file"
    );
    assert!(
        squatter.join("keep").exists(),
        "the destination's own content is untouched"
    );
}

/// The fake `proton-drive` CLI (built on demand by `omnifrons-test-fakes`)
/// and the digest an approval of it would record.
fn fake_proton_drive() -> (PathBuf, Sha256Digest) {
    use sha2::{Digest, Sha256};
    let path = omnifrons_test_fakes::fake_proton_drive();
    let digest = Sha256Digest(Sha256::digest(std::fs::read(&path).expect("the fake")).into());
    (path, digest)
}

/// A Proton Drive source (the fake CLI) whose device copy is gone, so every
/// read downloads: the remote holds `BODY`, and `record` describes it.
fn remote_only_proton(
    dir: &TempDir,
) -> (
    omnifrons_adapters::ProtonDriveCliBlobStore,
    CatalogRecord,
    PathBuf,
) {
    let local = store(dir, "src");
    let record = seed(&local, BODY);
    let device_path = DeviceAssetPath::open(&dir.path().join("src"), &[]).expect("device path");
    let (binary, approved) = fake_proton_drive();
    let proton = omnifrons_adapters::ProtonDriveCliBlobStore::new(
        binary,
        local,
        &device_path,
        AssetRootId::new("src").expect("valid"),
        dir.path().join("cache"),
        approved,
    );
    let locator = record.provider.locator.clone().expect("a locator");
    proton.upload(&locator).expect("upload to the fake remote");
    std::fs::remove_file(dir.path().join("src").join(identity().to_hex()))
        .expect("remove the device copy");
    (proton, record, dir.path().join("cache"))
}

fn scratch_left(cache: &Path) -> Vec<String> {
    std::fs::read_dir(cache)
        .expect("the cache directory")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("omnifrons-proton-scratch-"))
        .collect()
}

#[test]
fn a_remote_object_hydrates_through_the_bounded_open() {
    let dir = TempDir::new("proton-intact");
    let destination = store(&dir, "dst");
    let (proton, record, cache) = remote_only_proton(&dir);

    assert_eq!(run(&record, &proton, &destination), Ok(Availability::Local));

    let copy = std::fs::read(dir.path().join("dst").join(identity().to_hex())).expect("copy");
    assert_eq!(copy, BODY);
    assert!(scratch_left(&cache).is_empty(), "the scratch went with it");
}

#[test]
fn a_remote_object_larger_than_the_record_is_refused_with_nothing_left_behind() {
    let dir = TempDir::new("proton-bigger");
    let destination = store(&dir, "dst");
    let (proton, mut record, cache) = remote_only_proton(&dir);
    // The record says the asset is smaller than what the remote holds.
    record.size = BODY.len() as u64 - 1;

    let error = run(&record, &proton, &destination).expect_err("refused");

    assert_eq!(error, HydrationError::IntegrityMismatch);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_eq!(entries(&dir, "dst"), Vec::<String>::new());
    assert!(scratch_left(&cache).is_empty());
}
