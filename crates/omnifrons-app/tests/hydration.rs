//! Hydration conformance (HAP-001-R27; target-architecture.md invariant
//! 12; ADR-0003 acceptance evidence "hydration integrity" and "provider
//! failure"), against a fake source provider and an in-memory destination:
//! the asset becomes `local` only after its downloaded bytes match the
//! record's digest and size, and every other outcome leaves nothing visible
//! at the destination.

#![cfg(feature = "contract-tests")]

use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, ProviderCapabilities, ProviderConfirmation, StagedObject,
};
use omnifrons_app::content_hasher::ContentHasher;
use omnifrons_app::contract::publication::{FakeHasher, InMemoryBlobStore, sample_record};
use omnifrons_app::hydration::{HydrationError, HydrationPorts, hydrate};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::publication::{
    Availability, CatalogRecord, ProviderLocator, ProviderState, PublicationIdentity,
};

const BODY: &[u8] = b"the heavy asset bytes, verified before they are visible";

/// How the fake source misbehaves.
#[derive(Clone, Copy)]
enum Script {
    /// Serve the body as given.
    Serve,
    /// `open_published` fails with this error.
    OpenFails(BlobStoreError),
    /// The read fails after this many bytes.
    FailAfter(usize),
}

struct FakeSource {
    body: Vec<u8>,
    script: Script,
}

struct ScriptedRead {
    body: std::io::Cursor<Vec<u8>>,
    fail_after: Option<usize>,
    served: usize,
}

impl Read for ScriptedRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(limit) = self.fail_after {
            if self.served >= limit {
                return Err(std::io::Error::other("connection reset"));
            }
            let room = (limit - self.served).min(buf.len());
            let read = self.body.read(&mut buf[..room])?;
            self.served += read;
            return Ok(read);
        }
        self.body.read(buf)
    }
}

impl BlobStorePort for FakeSource {
    fn capabilities(&self) -> ProviderCapabilities {
        InMemoryBlobStore::new("fake").capabilities()
    }

    fn stage(
        &self,
        _identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        panic!("hydration never writes to the source provider");
    }

    fn open_published(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        let fail_after = match self.script {
            Script::OpenFails(error) => return Err(error),
            Script::FailAfter(count) => Some(count),
            Script::Serve => None,
        };
        Ok(Box::new(ScriptedRead {
            body: std::io::Cursor::new(self.body.clone()),
            fail_after,
            served: 0,
        }))
    }

    fn discard(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        panic!("hydration never discards at the source provider");
    }

    fn confirm(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Option<ProviderConfirmation>, BlobStoreError> {
        panic!("hydration never confirms at the source provider");
    }
}

fn source(body: &[u8], script: Script) -> FakeSource {
    FakeSource {
        body: body.to_vec(),
        script,
    }
}

/// A `synced` record whose digest and size describe `BODY`.
fn synced_record() -> CatalogRecord {
    let mut record = sample_record(
        PublicationIdentity(Sha256Digest([5; 32])),
        "assets",
        "a.pdf",
    );
    record.provider.state = ProviderState::Synced;
    record.provider.reason = None;
    record.provider.confirmation_kind = Some("fake-confirmation".to_string());
    record.digest = FakeHasher.sha256(BODY);
    record.size = BODY.len() as u64;
    record
}

fn run(
    record: &CatalogRecord,
    source: &FakeSource,
    destination: &dyn BlobStorePort,
) -> Result<Availability, HydrationError> {
    hydrate(
        record,
        &HydrationPorts {
            source,
            destination,
            hasher: &FakeHasher,
        },
    )
}

fn assert_nothing_visible(destination: &InMemoryBlobStore) {
    assert!(
        destination.objects().is_empty(),
        "nothing may be visible at the destination"
    );
}

#[test]
fn intact_bytes_become_local_and_visible_at_the_destination() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(BODY, Script::Serve), &destination);
    assert_eq!(result, Ok(Availability::Local));
    let objects = destination.objects();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects.values().next().map(Vec::as_slice), Some(BODY));
    assert_eq!(destination.aborted(), 0);
}

#[test]
fn corrupt_bytes_stay_remote_only_with_nothing_at_the_destination() {
    let record = synced_record();
    let mut corrupt = BODY.to_vec();
    corrupt[3] ^= 0xff;
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(&corrupt, Script::Serve), &destination);
    let error = result.expect_err("a digest mismatch is refused");
    assert_eq!(error, HydrationError::IntegrityMismatch);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_nothing_visible(&destination);
    assert_eq!(destination.aborted(), 1, "the staged copy was aborted");
}

#[test]
fn a_short_body_stays_remote_only() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let result = run(
        &record,
        &source(&BODY[..BODY.len() - 1], Script::Serve),
        &destination,
    );
    assert_eq!(result, Err(HydrationError::IntegrityMismatch));
    assert_nothing_visible(&destination);
    assert_eq!(destination.aborted(), 1);
}

#[test]
fn a_long_body_stays_remote_only() {
    let record = synced_record();
    let mut long = BODY.to_vec();
    long.extend_from_slice(b"trailing bytes the record never described");
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(&long, Script::Serve), &destination);
    assert_eq!(result, Err(HydrationError::IntegrityMismatch));
    assert_nothing_visible(&destination);
    assert_eq!(destination.aborted(), 1);
}

#[test]
fn a_size_mismatch_with_a_matching_digest_is_still_refused() {
    // The record claims a size the intact bytes do not have.
    let mut record = synced_record();
    record.size += 1;
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(BODY, Script::Serve), &destination);
    assert_eq!(result, Err(HydrationError::IntegrityMismatch));
    assert_nothing_visible(&destination);
}

#[test]
fn a_provider_read_failure_mid_stream_stays_remote_only_and_aborts_the_staged_copy() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(BODY, Script::FailAfter(10)), &destination);
    let error = result.expect_err("a failed read is refused");
    assert_eq!(error, HydrationError::ProviderFailed);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_nothing_visible(&destination);
    assert_eq!(destination.stage_count(), 1);
    assert_eq!(destination.aborted(), 1, "no staged copy is left behind");
}

#[test]
fn a_provider_that_cannot_open_the_object_stays_remote_only_without_staging() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    for error in [BlobStoreError::NotFound, BlobStoreError::ReadFailed] {
        let result = run(
            &record,
            &source(BODY, Script::OpenFails(error)),
            &destination,
        );
        assert_eq!(result, Err(HydrationError::ProviderFailed));
    }
    assert_eq!(destination.stage_count(), 0);
    assert_nothing_visible(&destination);
}

#[test]
fn a_locator_the_source_does_not_recognize_is_a_broken_locator() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let result = run(
        &record,
        &source(BODY, Script::OpenFails(BlobStoreError::ForeignLocator)),
        &destination,
    );
    assert_eq!(result, Err(HydrationError::BrokenLocator));
    assert_eq!(destination.stage_count(), 0);
}

#[test]
fn a_record_without_a_locator_is_refused_before_anything_is_opened() {
    let mut record = synced_record();
    record.provider.locator = None;
    let destination = InMemoryBlobStore::new("device");
    let result = run(&record, &source(BODY, Script::Serve), &destination);
    assert_eq!(result, Err(HydrationError::BrokenLocator));
    assert_eq!(destination.stage_count(), 0);
}

#[test]
fn a_record_that_is_not_synced_is_refused_and_is_unknown() {
    for state in [
        ProviderState::Pending,
        ProviderState::Failed,
        ProviderState::Unavailable,
    ] {
        let mut record = synced_record();
        record.provider.state = state;
        let destination = InMemoryBlobStore::new("device");
        let result = run(&record, &source(BODY, Script::Serve), &destination);
        let error = result.expect_err("R27: only a synced record can be hydrated");
        assert_eq!(error, HydrationError::NotSynced);
        assert_eq!(error.availability(state), Availability::Unknown);
        assert_eq!(
            destination.stage_count(),
            0,
            "{state:?}: nothing was staged"
        );
    }
}

/// A destination whose staging or writing fails.
struct BrokenDestination {
    stage_fails: bool,
    aborts: AtomicUsize,
}

struct BrokenStaged<'a> {
    aborts: &'a AtomicUsize,
}

impl Write for BrokenStaged<'_> {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("disk full"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl StagedObject for BrokenStaged<'_> {
    fn commit(self: Box<Self>) -> Result<ProviderLocator, BlobStoreError> {
        panic!("a copy that could not be written is never committed");
    }

    fn abort(self: Box<Self>) {
        self.aborts.fetch_add(1, Ordering::AcqRel);
    }
}

impl BlobStorePort for BrokenDestination {
    fn capabilities(&self) -> ProviderCapabilities {
        InMemoryBlobStore::new("device").capabilities()
    }

    fn stage(
        &self,
        _identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        if self.stage_fails {
            return Err(BlobStoreError::WriteFailed);
        }
        Ok(Box::new(BrokenStaged {
            aborts: &self.aborts,
        }))
    }

    fn open_published(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        Err(BlobStoreError::NotFound)
    }

    fn discard(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        Err(BlobStoreError::NotFound)
    }

    fn confirm(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Option<ProviderConfirmation>, BlobStoreError> {
        Ok(None)
    }
}

#[test]
fn a_destination_that_cannot_stage_or_write_fails_closed() {
    let record = synced_record();
    let cannot_stage = BrokenDestination {
        stage_fails: true,
        aborts: AtomicUsize::new(0),
    };
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &cannot_stage),
        Err(HydrationError::DestinationFailed)
    );
    let cannot_write = BrokenDestination {
        stage_fails: false,
        aborts: AtomicUsize::new(0),
    };
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &cannot_write),
        Err(HydrationError::DestinationFailed)
    );
    assert_eq!(cannot_write.aborts.load(Ordering::Acquire), 1);
}

#[test]
fn hydrating_again_fetches_and_verifies_again_and_replaces_the_copy() {
    // Documented behavior: an already-local asset is not detected; the
    // second run re-verifies and the destination's commit replaces the copy.
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &destination),
        Ok(Availability::Local)
    );
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &destination),
        Ok(Availability::Local)
    );
    assert_eq!(destination.stage_count(), 2);
    assert_eq!(destination.objects().len(), 1, "one copy, replaced");
}

#[test]
fn a_failed_re_hydration_leaves_the_previous_verified_copy_untouched() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &destination),
        Ok(Availability::Local)
    );
    let before = destination.objects();
    let mut corrupt = BODY.to_vec();
    corrupt[0] ^= 0xff;
    assert_eq!(
        run(&record, &source(&corrupt, Script::Serve), &destination),
        Err(HydrationError::IntegrityMismatch)
    );
    assert_eq!(destination.objects(), before);
}
