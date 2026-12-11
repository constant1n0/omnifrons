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
    opens: AtomicUsize,
    /// The bound each `open_published_within` was given.
    bounds: std::sync::Mutex<Vec<u64>>,
}

impl FakeSource {
    fn opens(&self) -> usize {
        self.opens.load(Ordering::Acquire)
    }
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
        self.opens.fetch_add(1, Ordering::AcqRel);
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

    fn open_published_within(
        &self,
        locator: &ProviderLocator,
        max_size: u64,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        self.bounds.lock().expect("bounds").push(max_size);
        self.open_published(locator)
    }

    fn discard(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        panic!("hydration never discards at the source provider");
    }

    fn upload(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        // No remote: there is nothing to send, and the record stays pending.
        Ok(())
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
        opens: AtomicUsize::new(0),
        bounds: std::sync::Mutex::new(Vec::new()),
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
fn a_missing_object_and_a_transient_open_failure_are_told_apart() {
    let record = synced_record();
    for (error, expected) in [
        (BlobStoreError::NotFound, HydrationError::ObjectMissing),
        (BlobStoreError::ReadFailed, HydrationError::ProviderFailed),
    ] {
        let destination = InMemoryBlobStore::new("device");
        let result = run(
            &record,
            &source(BODY, Script::OpenFails(error)),
            &destination,
        );
        let failure = result.expect_err("an unopenable object is refused");
        assert_eq!(failure, expected);
        assert_eq!(
            failure.availability(record.provider.state),
            Availability::RemoteOnly
        );
        assert_nothing_visible(&destination);
        assert_eq!(destination.stage_count(), 1, "the destination staged first");
        assert_eq!(destination.aborted(), 1, "and the staged copy was aborted");
    }
}

#[test]
fn the_source_is_opened_within_the_records_size() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let source = source(BODY, Script::Serve);

    run(&record, &source, &destination).expect("hydrates");

    assert_eq!(*source.bounds.lock().expect("bounds"), [record.size]);
}

#[test]
fn an_object_the_source_refuses_as_too_large_is_an_integrity_mismatch() {
    let record = synced_record();
    let destination = InMemoryBlobStore::new("device");
    let result = run(
        &record,
        &source(BODY, Script::OpenFails(BlobStoreError::Refused)),
        &destination,
    );
    let failure = result.expect_err("an oversized object is refused");
    assert_eq!(failure, HydrationError::IntegrityMismatch);
    assert_eq!(
        failure.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_nothing_visible(&destination);
    assert_eq!(destination.aborted(), 1, "the staged copy was aborted");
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
    assert_nothing_visible(&destination);
    assert_eq!(destination.aborted(), 1, "the staged copy was aborted");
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

/// Where the scripted destination fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailAt {
    Nowhere,
    Stage,
    Write,
    Flush,
    Commit,
}

/// A destination that fails at one scripted step and counts what reached it.
struct ScriptedDestination {
    fail_at: FailAt,
    stages: AtomicUsize,
    aborts: AtomicUsize,
    /// Commits that succeeded: the copies visible at this destination.
    visible: AtomicUsize,
    /// Bytes accepted by `write`.
    written: AtomicUsize,
}

impl ScriptedDestination {
    fn new(fail_at: FailAt) -> Self {
        Self {
            fail_at,
            stages: AtomicUsize::new(0),
            aborts: AtomicUsize::new(0),
            visible: AtomicUsize::new(0),
            written: AtomicUsize::new(0),
        }
    }

    fn stages(&self) -> usize {
        self.stages.load(Ordering::Acquire)
    }

    fn aborts(&self) -> usize {
        self.aborts.load(Ordering::Acquire)
    }

    fn visible(&self) -> usize {
        self.visible.load(Ordering::Acquire)
    }

    fn written(&self) -> usize {
        self.written.load(Ordering::Acquire)
    }
}

struct ScriptedStaged<'a> {
    destination: &'a ScriptedDestination,
}

impl Write for ScriptedStaged<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.destination.fail_at == FailAt::Write {
            return Err(std::io::Error::other("disk full"));
        }
        self.destination
            .written
            .fetch_add(buf.len(), Ordering::AcqRel);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.destination.fail_at == FailAt::Flush {
            return Err(std::io::Error::other("flush failed"));
        }
        Ok(())
    }
}

impl StagedObject for ScriptedStaged<'_> {
    fn commit(self: Box<Self>) -> Result<ProviderLocator, BlobStoreError> {
        if self.destination.fail_at == FailAt::Commit {
            return Err(BlobStoreError::WriteFailed);
        }
        // Any other script makes the copy visible, so a hydrate that
        // commits after a failure shows up in `visible`.
        self.destination.visible.fetch_add(1, Ordering::AcqRel);
        Ok(ProviderLocator::new("scripted:device/copy"))
    }

    fn abort(self: Box<Self>) {
        self.destination.aborts.fetch_add(1, Ordering::AcqRel);
    }
}

impl BlobStorePort for ScriptedDestination {
    fn capabilities(&self) -> ProviderCapabilities {
        InMemoryBlobStore::new("device").capabilities()
    }

    fn stage(
        &self,
        _identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        self.stages.fetch_add(1, Ordering::AcqRel);
        if self.fail_at == FailAt::Stage {
            return Err(BlobStoreError::WriteFailed);
        }
        Ok(Box::new(ScriptedStaged { destination: self }))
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

    fn upload(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        // No remote: there is nothing to send, and the record stays pending.
        Ok(())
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
    let cannot_stage = ScriptedDestination::new(FailAt::Stage);
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &cannot_stage),
        Err(HydrationError::DestinationFailed)
    );
    assert_eq!(cannot_stage.visible(), 0);
    let cannot_write = ScriptedDestination::new(FailAt::Write);
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &cannot_write),
        Err(HydrationError::DestinationFailed)
    );
    assert_eq!(cannot_write.visible(), 0);
    assert_eq!(cannot_write.aborts(), 1);
}

#[test]
fn a_destination_that_cannot_stage_never_opens_the_source() {
    let record = synced_record();
    let cannot_stage = ScriptedDestination::new(FailAt::Stage);
    let counting = source(BODY, Script::Serve);
    assert_eq!(
        run(&record, &counting, &cannot_stage),
        Err(HydrationError::DestinationFailed)
    );
    assert_eq!(cannot_stage.stages(), 1);
    assert_eq!(counting.opens(), 0, "no provider round trip was paid");
}

#[test]
fn a_verified_copy_is_visible_at_a_scripted_destination() {
    let record = synced_record();
    let destination = ScriptedDestination::new(FailAt::Nowhere);
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &destination),
        Ok(Availability::Local)
    );
    assert_eq!(destination.visible(), 1, "the verified copy was committed");
    assert_eq!(destination.aborts(), 0);
}

#[test]
fn a_failed_flush_is_a_destination_failure_and_nothing_is_visible() {
    let record = synced_record();
    let destination = ScriptedDestination::new(FailAt::Flush);
    assert_eq!(
        run(&record, &source(BODY, Script::Serve), &destination),
        Err(HydrationError::DestinationFailed)
    );
    assert_eq!(destination.visible(), 0);
    assert_eq!(destination.aborts(), 1, "the staged copy was aborted");
}

#[test]
fn a_failed_commit_is_a_destination_failure_and_nothing_is_visible() {
    let record = synced_record();
    let destination = ScriptedDestination::new(FailAt::Commit);
    let error = run(&record, &source(BODY, Script::Serve), &destination)
        .expect_err("a failed commit is refused");
    assert_eq!(error, HydrationError::DestinationFailed);
    assert_eq!(
        error.availability(record.provider.state),
        Availability::RemoteOnly
    );
    assert_eq!(destination.visible(), 0);
    assert_eq!(
        destination.aborts(),
        0,
        "commit consumed the staged copy; discarding it is the destination's duty"
    );
}

#[test]
fn a_provider_failure_is_not_masked_by_a_failing_flush() {
    let record = synced_record();
    let destination = ScriptedDestination::new(FailAt::Flush);
    assert_eq!(
        run(&record, &source(BODY, Script::FailAfter(10)), &destination),
        Err(HydrationError::ProviderFailed)
    );
    assert_eq!(destination.visible(), 0);
    assert_eq!(destination.aborts(), 1);
}

#[test]
fn an_over_long_body_is_cut_off_before_it_can_fill_the_destination() {
    let record = synced_record();
    let mut long = BODY.to_vec();
    long.resize(BODY.len() + 1_000_000, b'x');
    let destination = ScriptedDestination::new(FailAt::Nowhere);
    assert_eq!(
        run(&record, &source(&long, Script::Serve), &destination),
        Err(HydrationError::IntegrityMismatch)
    );
    assert!(
        destination.written() <= BODY.len() + 1,
        "{} bytes reached the destination for a {}-byte record",
        destination.written(),
        BODY.len()
    );
    assert_eq!(destination.visible(), 0);
    assert_eq!(destination.aborts(), 1);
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
