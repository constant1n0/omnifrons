//! Fakes and reusable contracts for the publication ports (spike slice
//! 5b): a deterministic `FakeHasher`, an `InMemoryBlobStore` with a knob
//! that corrupts the next committed copy, an `InMemoryCatalogStore` with
//! a knob that fails the next registration, an `InMemoryJournal`, and a
//! `ScriptedEntryOps` -- plus the contracts `omnifrons-adapters`' real
//! stores and provider run against themselves.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use omnifrons_domain::executable::{DeviceLocalUser, Sha256Digest};
use omnifrons_domain::outbox::{ArtifactClass, Attribution, DetectedType, RunId};
use omnifrons_domain::publication::{
    ApprovalSource, ArtifactApproval, ArtifactApprovalId, ArtifactState, AssetRootId, CatalogId,
    CatalogRecord, DisplayName, JournalEntry, JournalStep, Producer, ProjectIdentity, Provenance,
    ProviderLocator, ProviderRecord, ProviderState, ProviderStateChange, PublicationIdentity,
    RECORD_VERSION, StepEntry, StepOutcome,
};

use crate::blob_store::{
    BlobStoreError, BlobStorePort, ProviderCapabilities, ProviderConfirmation, PublishMode,
    QuotaVisibility, StagedObject,
};
use crate::catalog_store::{CatalogStore, CatalogStoreError};
use crate::content_hasher::ContentHasher;
use crate::outbox_entry_ops::{EntryIdentity, OutboxEntryOps};
use crate::publication_journal::{JournalError, PublicationJournal};
use crate::run_outbox::DirectoryHandle;

/// A deterministic, non-cryptographic [`ContentHasher`] test double: 32
/// bytes derived from an FNV-1a-style fold over the input plus its
/// length. Collision-resistant enough for a test to tell two fixtures
/// apart, and nothing more -- never used outside tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeHasher;

impl FakeHasher {
    fn fold(state: &mut [u64; 4], byte: u8) {
        for (lane, seed) in state.iter_mut().zip([
            0xcbf2_9ce4_8422_2325u64,
            0x1000_0193,
            0x9e37_79b9_7f4a_7c15,
            0xd6e8_feb8_6659_fd93,
        ]) {
            *lane ^= u64::from(byte) ^ seed;
            *lane = lane.wrapping_mul(0x0000_0100_0000_01b3);
            *lane = lane.rotate_left(13);
        }
    }

    fn finish(state: [u64; 4], length: u64) -> Sha256Digest {
        let mut bytes = [0u8; 32];
        for (chunk, lane) in bytes.chunks_mut(8).zip(state) {
            chunk.copy_from_slice(&(lane ^ length).to_be_bytes());
        }
        Sha256Digest(bytes)
    }
}

impl ContentHasher for FakeHasher {
    fn sha256(&self, input: &[u8]) -> Sha256Digest {
        let mut state = [1u64, 2, 3, 4];
        for byte in input {
            Self::fold(&mut state, *byte);
        }
        Self::finish(state, input.len() as u64)
    }

    fn digest_reader(&self, reader: &mut dyn Read) -> std::io::Result<(Sha256Digest, u64)> {
        let mut state = [1u64, 2, 3, 4];
        let mut length: u64 = 0;
        let mut buffer = [0u8; 8192];
        loop {
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            for byte in &buffer[..read] {
                Self::fold(&mut state, *byte);
            }
            length += read as u64;
        }
        Ok((Self::finish(state, length), length))
    }
}

/// An in-memory [`BlobStorePort`] test double: objects live in a map by
/// locator; `corrupt_next_commit` flips one byte of the next committed
/// copy (the HAP-001-R21 fixture), and every stage, abort, and discard is
/// counted.
#[derive(Debug, Clone)]
pub struct InMemoryBlobStore {
    inner: Arc<BlobStoreState>,
}

#[derive(Debug)]
struct BlobStoreState {
    adapter_id: String,
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    staged: AtomicUsize,
    aborted: AtomicUsize,
    discarded: Mutex<Vec<String>>,
    corrupt_next: AtomicBool,
    object_limit: Mutex<Option<u64>>,
    upload_script: Mutex<VecDeque<Result<(), BlobStoreError>>>,
    confirm_script: Mutex<VecDeque<Result<Option<ProviderConfirmation>, BlobStoreError>>>,
    uploads: AtomicUsize,
    confirms: AtomicUsize,
}

impl InMemoryBlobStore {
    /// An empty store whose capabilities name `adapter_id`.
    #[must_use]
    pub fn new(adapter_id: &str) -> Self {
        Self {
            inner: Arc::new(BlobStoreState {
                adapter_id: adapter_id.to_string(),
                objects: Mutex::new(BTreeMap::new()),
                staged: AtomicUsize::new(0),
                aborted: AtomicUsize::new(0),
                discarded: Mutex::new(Vec::new()),
                corrupt_next: AtomicBool::new(false),
                object_limit: Mutex::new(None),
                upload_script: Mutex::new(VecDeque::new()),
                confirm_script: Mutex::new(VecDeque::new()),
                uploads: AtomicUsize::new(0),
                confirms: AtomicUsize::new(0),
            }),
        }
    }

    /// Declare `limit` as the adapter's object limit (HAP-001-R31).
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    pub fn set_object_limit(&self, limit: u64) {
        *self
            .inner
            .object_limit
            .lock()
            .expect("limit mutex poisoned") = Some(limit);
    }

    /// Script the next `upload` call's result; with nothing scripted an
    /// upload succeeds as a no-op (no remote).
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    pub fn script_upload(&self, result: Result<(), BlobStoreError>) {
        self.inner
            .upload_script
            .lock()
            .expect("upload script mutex poisoned")
            .push_back(result);
    }

    /// Script the next `confirm` call's result; with nothing scripted a
    /// confirmation is never observed (`Ok(None)`).
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    pub fn script_confirm(&self, result: Result<Option<ProviderConfirmation>, BlobStoreError>) {
        self.inner
            .confirm_script
            .lock()
            .expect("confirm script mutex poisoned")
            .push_back(result);
    }

    /// How many `upload` calls were made.
    #[must_use]
    pub fn upload_count(&self) -> usize {
        self.inner.uploads.load(Ordering::Acquire)
    }

    /// How many `confirm` calls were made.
    #[must_use]
    pub fn confirm_count(&self) -> usize {
        self.inner.confirms.load(Ordering::Acquire)
    }

    /// Flip one byte of the next committed copy.
    pub fn corrupt_next_commit(&self) {
        self.inner.corrupt_next.store(true, Ordering::Release);
    }

    /// How many objects were staged so far.
    #[must_use]
    pub fn stage_count(&self) -> usize {
        self.inner.staged.load(Ordering::Acquire)
    }

    /// How many staged objects were aborted.
    #[must_use]
    pub fn aborted(&self) -> usize {
        self.inner.aborted.load(Ordering::Acquire)
    }

    /// Every locator discarded so far.
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    #[must_use]
    pub fn discarded(&self) -> Vec<String> {
        self.inner
            .discarded
            .lock()
            .expect("discarded mutex poisoned")
            .clone()
    }

    /// Every object currently held, by locator.
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    #[must_use]
    pub fn objects(&self) -> BTreeMap<String, Vec<u8>> {
        self.inner
            .objects
            .lock()
            .expect("objects mutex poisoned")
            .clone()
    }

    /// Replace the bytes of every object held with `bytes`: a retained
    /// copy that changed after it was registered.
    ///
    /// # Panics
    ///
    /// Panics if the store's mutex was poisoned by a prior panic.
    pub fn replace_objects(&self, bytes: &[u8]) {
        for object in self
            .inner
            .objects
            .lock()
            .expect("objects mutex poisoned")
            .values_mut()
        {
            *object = bytes.to_vec();
        }
    }

    fn locator_for(&self, identity: &PublicationIdentity) -> String {
        format!("{}:{}", self.inner.adapter_id, identity.to_hex())
    }
}

struct InMemoryStaged {
    inner: Arc<BlobStoreState>,
    locator: String,
    bytes: Vec<u8>,
}

impl Write for InMemoryStaged {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl StagedObject for InMemoryStaged {
    fn commit(mut self: Box<Self>) -> Result<ProviderLocator, BlobStoreError> {
        if self.inner.corrupt_next.swap(false, Ordering::AcqRel)
            && let Some(first) = self.bytes.first_mut()
        {
            *first ^= 0xff;
        }
        self.inner
            .objects
            .lock()
            .expect("objects mutex poisoned")
            .insert(self.locator.clone(), std::mem::take(&mut self.bytes));
        Ok(ProviderLocator::new(self.locator.clone()))
    }

    fn abort(self: Box<Self>) {
        self.inner.aborted.fetch_add(1, Ordering::AcqRel);
    }
}

impl BlobStorePort for InMemoryBlobStore {
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            adapter_id: self.inner.adapter_id.clone(),
            publish_mode: PublishMode::Copy,
            confirmation_kind: "in-memory".to_string(),
            object_limit: *self
                .inner
                .object_limit
                .lock()
                .expect("limit mutex poisoned"),
            quota_visibility: QuotaVisibility::Unknown,
            native_placeholder: false,
        }
    }

    fn stage(
        &self,
        identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        self.inner.staged.fetch_add(1, Ordering::AcqRel);
        Ok(Box::new(InMemoryStaged {
            inner: Arc::clone(&self.inner),
            locator: self.locator_for(identity),
            bytes: Vec::new(),
        }))
    }

    fn open_published(
        &self,
        locator: &ProviderLocator,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        let objects = self.inner.objects.lock().expect("objects mutex poisoned");
        let bytes = objects
            .get(locator.as_str())
            .cloned()
            .ok_or(BlobStoreError::NotFound)?;
        Ok(Box::new(std::io::Cursor::new(bytes)))
    }

    fn discard(&self, locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        let removed = self
            .inner
            .objects
            .lock()
            .expect("objects mutex poisoned")
            .remove(locator.as_str());
        self.inner
            .discarded
            .lock()
            .expect("discarded mutex poisoned")
            .push(locator.as_str().to_string());
        removed.map(|_| ()).ok_or(BlobStoreError::NotFound)
    }

    fn upload(&self, _locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        self.inner.uploads.fetch_add(1, Ordering::AcqRel);
        // Nothing scripted: no remote, a successful no-op; the record stays
        // pending.
        self.inner
            .upload_script
            .lock()
            .expect("upload script mutex poisoned")
            .pop_front()
            .unwrap_or(Ok(()))
    }

    fn confirm(
        &self,
        _locator: &ProviderLocator,
    ) -> Result<Option<ProviderConfirmation>, BlobStoreError> {
        self.inner.confirms.fetch_add(1, Ordering::AcqRel);
        self.inner
            .confirm_script
            .lock()
            .expect("confirm script mutex poisoned")
            .pop_front()
            .unwrap_or(Ok(None))
    }
}

/// An in-memory [`CatalogStore`] test double with a knob that fails the
/// next `register` (the HAP-001-R29 interruption fixture).
#[derive(Debug, Default)]
pub struct InMemoryCatalogStore {
    records: Mutex<Vec<CatalogRecord>>,
    fail_next: bool,
    fail_next_provider_state: AtomicBool,
}

impl InMemoryCatalogStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fail the next `register` with `WriteFailed`.
    pub const fn fail_next_register(&mut self) {
        self.fail_next = true;
    }

    /// Fail the next `record_provider_state` with `WriteFailed`.
    pub fn fail_next_record_provider_state(&self) {
        self.fail_next_provider_state.store(true, Ordering::Release);
    }
}

impl CatalogStore for InMemoryCatalogStore {
    fn list(&self) -> Result<Vec<CatalogRecord>, CatalogStoreError> {
        Ok(self.records.lock().expect("catalog mutex poisoned").clone())
    }

    fn register(&mut self, record: CatalogRecord) -> Result<(), CatalogStoreError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(CatalogStoreError::WriteFailed);
        }
        let records = self.records.get_mut().expect("catalog mutex poisoned");
        if records
            .iter()
            .any(|existing| existing.publication_id == record.publication_id)
        {
            return Err(CatalogStoreError::Duplicate);
        }
        records.push(record);
        Ok(())
    }

    fn add_alias(
        &mut self,
        id: &PublicationIdentity,
        name: DisplayName,
    ) -> Result<(), CatalogStoreError> {
        let record = self
            .records
            .get_mut()
            .expect("catalog mutex poisoned")
            .iter_mut()
            .find(|record| &record.publication_id == id)
            .ok_or(CatalogStoreError::Unknown)?;
        if !record.names.contains(&name) {
            record.names.push(name);
        }
        Ok(())
    }

    fn record_provider_state(
        &self,
        id: &PublicationIdentity,
        change: ProviderStateChange,
    ) -> Result<(), CatalogStoreError> {
        if self.fail_next_provider_state.swap(false, Ordering::AcqRel) || !change.is_coherent() {
            return Err(CatalogStoreError::WriteFailed);
        }
        self.records
            .lock()
            .expect("catalog mutex poisoned")
            .iter_mut()
            .find(|record| &record.publication_id == id)
            .ok_or(CatalogStoreError::Unknown)?
            .apply_provider_state(&change);
        Ok(())
    }
}

/// An in-memory [`PublicationJournal`] test double with a knob that fails
/// the next `append` (the crash window between a completed step and its
/// journal line, HAP-001-R29).
#[derive(Debug, Default)]
pub struct InMemoryJournal {
    entries: Vec<JournalEntry>,
    fail_next: bool,
    fail_step: Option<JournalStep>,
}

impl InMemoryJournal {
    /// An empty journal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fail the next `append` with `WriteFailed`, recording nothing.
    pub const fn fail_next_append(&mut self) {
        self.fail_next = true;
    }

    /// Fail the next `append` of a `step` entry with `WriteFailed`,
    /// recording nothing; every other append succeeds.
    pub const fn fail_next_append_of(&mut self, step: JournalStep) {
        self.fail_step = Some(step);
    }
}

impl PublicationJournal for InMemoryJournal {
    fn append(&mut self, entry: &JournalEntry) -> Result<(), JournalError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(JournalError::WriteFailed);
        }
        if let JournalEntry::Step(written) = entry
            && self.fail_step == Some(written.step)
        {
            self.fail_step = None;
            return Err(JournalError::WriteFailed);
        }
        self.entries.push(entry.clone());
        Ok(())
    }

    fn replay(&self) -> Result<Vec<JournalEntry>, JournalError> {
        Ok(self.entries.clone())
    }
}

/// A scripted [`OutboxEntryOps`] test double: `identity` returns the
/// scripted outcomes in order (repeating the last), and `unlink` records
/// every name it was asked to remove.
#[derive(Debug)]
pub struct ScriptedEntryOps {
    identities: Mutex<VecDeque<EntryIdentity>>,
    unlinked: Mutex<Vec<OsString>>,
}

impl ScriptedEntryOps {
    /// Every identity check yields `identity`.
    #[must_use]
    pub fn always(identity: EntryIdentity) -> Self {
        Self::scripted([identity])
    }

    /// Yield each identity once, in order, then repeat the last.
    ///
    /// # Panics
    ///
    /// Panics if `identities` is empty.
    #[must_use]
    pub fn scripted(identities: impl IntoIterator<Item = EntryIdentity>) -> Self {
        let queue: VecDeque<EntryIdentity> = identities.into_iter().collect();
        assert!(
            !queue.is_empty(),
            "ScriptedEntryOps needs at least one identity"
        );
        Self {
            identities: Mutex::new(queue),
            unlinked: Mutex::new(Vec::new()),
        }
    }

    /// Every name `unlink` was asked to remove, in order.
    ///
    /// # Panics
    ///
    /// Panics if the double's mutex was poisoned by a prior panic.
    #[must_use]
    pub fn unlinked(&self) -> Vec<OsString> {
        self.unlinked
            .lock()
            .expect("unlinked mutex poisoned")
            .clone()
    }
}

impl OutboxEntryOps for ScriptedEntryOps {
    fn identity(
        &self,
        _dir: &DirectoryHandle,
        _dir_path: &Path,
        _name: &OsStr,
        _handle: &File,
    ) -> EntryIdentity {
        let mut queue = self.identities.lock().expect("identities mutex poisoned");
        if queue.len() > 1 {
            queue.pop_front().expect("non-empty")
        } else {
            *queue.front().expect("constructors require one identity")
        }
    }

    fn unlink(
        &self,
        _dir: &DirectoryHandle,
        _dir_path: &Path,
        name: &OsStr,
    ) -> std::io::Result<()> {
        self.unlinked
            .lock()
            .expect("unlinked mutex poisoned")
            .push(name.to_os_string());
        Ok(())
    }
}

// -- fixtures the contracts and the adapters' tests share --

/// A registered-looking record for `publication` under `asset_root`.
///
/// # Panics
///
/// Panics if the fixed asset root id is invalid (it is not).
#[must_use]
pub fn sample_record(
    publication: PublicationIdentity,
    asset_root: &str,
    name: &str,
) -> CatalogRecord {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401);
    let asset_root_id = AssetRootId::new(asset_root).expect("a valid asset root id");
    let mut record = CatalogRecord {
        publication_id: publication,
        catalog_id: CatalogId {
            asset_root_id,
            publication_id: publication,
        },
        class: ArtifactClass::GeneratedHeavy,
        detected_type: DetectedType::Pdf,
        size: 33,
        digest: Sha256Digest([0xab; 32]),
        names: vec![DisplayName::sanitize(name)],
        relationships: Vec::new(),
        provenance: Provenance {
            scope_id: ProjectIdentity(Sha256Digest([7; 32])),
            producer: Producer::Run {
                run_id: RunId::new("run-1").expect("valid"),
                adapter_id: None,
                executable_approval: None,
            },
            transitions: Vec::new(),
        },
        provider: ProviderRecord {
            adapter_id: "fake".to_string(),
            locator: Some(ProviderLocator::new(format!(
                "fake:{}",
                publication.to_hex()
            ))),
            confirmation_kind: None,
            state: ProviderState::Pending,
            reason: Some("no remote".to_string()),
        },
        state: ArtifactState::Candidate,
        record_version: RECORD_VERSION,
    };
    record.transition(ArtifactState::PublishedLocal, at);
    record.transition(ArtifactState::Registered, at + Duration::from_secs(1));
    record
}

/// A sample approval for `publication`.
///
/// # Panics
///
/// Panics if the fixed ids are invalid (they are not).
#[must_use]
pub fn sample_approval(publication: PublicationIdentity, name: &str) -> ArtifactApproval {
    let run_id = RunId::new("run-1").expect("valid");
    ArtifactApproval {
        approval_id: ArtifactApprovalId(0x0123_4567_89ab_cdef),
        publication_id: publication,
        project: ProjectIdentity(Sha256Digest([7; 32])),
        run_id: Some(run_id.clone()),
        name: format!("run-1/{name}"),
        display_name: DisplayName::sanitize(name),
        digest: Sha256Digest([0xab; 32]),
        size: 33,
        detected_type: DetectedType::Pdf,
        class: ArtifactClass::GeneratedHeavy,
        attribution: Attribution::Run(run_id),
        asset_root_id: AssetRootId::new("main").expect("valid"),
        adapter_id: Some(omnifrons_domain::adapter::AdapterId::claude_code()),
        executable_approval: Some(omnifrons_domain::executable::ApprovalId(42)),
        approver: DeviceLocalUser,
        approved_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_399),
        source: ApprovalSource::Outbox,
    }
}

/// A sample step entry for `publication`.
#[must_use]
pub fn sample_step(
    publication: PublicationIdentity,
    step: JournalStep,
    record: Option<CatalogRecord>,
) -> StepEntry {
    StepEntry {
        publication_id: publication,
        approval_id: ArtifactApprovalId(0x0123_4567_89ab_cdef),
        step,
        outcome: StepOutcome::Ok,
        digest: Sha256Digest([0xab; 32]),
        reason: None,
        at: SystemTime::UNIX_EPOCH + Duration::new(1_725_782_401, 500),
        record,
        recovery: None,
    }
}

// -- contracts --

/// The [`CatalogStore`] contract: absent is empty; a registered record is
/// listed and found with every field intact; a second registration of the
/// same identity is `Duplicate`; an alias is applied on replay and never
/// duplicated; an alias for an unknown identity is `Unknown`.
///
/// # Panics
///
/// Panics on any contract violation.
pub fn catalog_store_contract<S: CatalogStore>(make: impl Fn() -> S) {
    let mut store = make();
    assert!(store.list().expect("an empty store lists").is_empty());

    let publication = PublicationIdentity(Sha256Digest([0x11; 32]));
    let record = sample_record(publication, "main", "report.pdf");
    store.register(record.clone()).expect("first registration");
    assert_eq!(store.list().expect("list"), vec![record.clone()]);
    assert_eq!(
        store.find(&publication).expect("find"),
        Some(record.clone())
    );
    assert_eq!(
        store
            .find(&PublicationIdentity(Sha256Digest([0x22; 32])))
            .expect("find"),
        None
    );

    assert_eq!(
        store.register(record.clone()),
        Err(CatalogStoreError::Duplicate),
        "one record per publication identity (HAP-001-R23)"
    );

    store
        .add_alias(&publication, DisplayName::sanitize("report-copy.pdf"))
        .expect("alias");
    store
        .add_alias(&publication, DisplayName::sanitize("report-copy.pdf"))
        .expect("a repeated alias is a no-op");
    let listed = store.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].names,
        vec![
            DisplayName::sanitize("report.pdf"),
            DisplayName::sanitize("report-copy.pdf")
        ]
    );
    assert_eq!(
        store.add_alias(
            &PublicationIdentity(Sha256Digest([0x22; 32])),
            DisplayName::sanitize("x")
        ),
        Err(CatalogStoreError::Unknown)
    );

    provider_state_contract(&store, &publication);
}

/// The provider-state half of [`catalog_store_contract`], over a store that
/// already holds the record `publication` with two names.
fn provider_state_contract<S: CatalogStore>(store: &S, publication: &PublicationIdentity) {
    // A provider-state change is a later append: the latest one wins, the
    // other fields of the record are untouched, and a `synced` change moves
    // the record to `provider-synced`.
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_725_782_401);
    store
        .record_provider_state(
            publication,
            ProviderStateChange {
                state: ProviderState::Unavailable,
                reason: Some("provider-unavailable".to_string()),
                confirmation_kind: None,
                at,
            },
        )
        .expect("a provider-state change");
    let listed = store.list().expect("list");
    assert_eq!(listed[0].provider.state, ProviderState::Unavailable);
    assert_eq!(
        listed[0].provider.reason.as_deref(),
        Some("provider-unavailable")
    );
    assert_eq!(listed[0].state, ArtifactState::Registered);
    assert_eq!(listed[0].names.len(), 2, "the aliases stand");
    store
        .record_provider_state(
            publication,
            ProviderStateChange {
                state: ProviderState::Synced,
                reason: None,
                confirmation_kind: Some("listing-size".to_string()),
                at,
            },
        )
        .expect("a later change");
    let found = store.find(publication).expect("find").expect("the record");
    assert_eq!(found.provider.state, ProviderState::Synced);
    assert_eq!(found.provider.reason, None);
    assert_eq!(
        found.provider.confirmation_kind.as_deref(),
        Some("listing-size")
    );
    assert_eq!(found.state, ArtifactState::ProviderSynced);
    assert_eq!(found.provenance.transitions.last().map(|t| t.at), Some(at));
    assert_eq!(
        store.list().expect("list").len(),
        1,
        "a change never creates a record"
    );

    // An unknown identity, and a change no record could carry, are refused.
    assert_eq!(
        store.record_provider_state(
            &PublicationIdentity(Sha256Digest([0x22; 32])),
            ProviderStateChange {
                state: ProviderState::Failed,
                reason: Some("provider-failed".to_string()),
                confirmation_kind: None,
                at,
            },
        ),
        Err(CatalogStoreError::Unknown)
    );
    assert_eq!(
        store.record_provider_state(
            publication,
            ProviderStateChange {
                state: ProviderState::Synced,
                reason: None,
                confirmation_kind: None,
                at,
            },
        ),
        Err(CatalogStoreError::WriteFailed),
        "a synced change names its confirmation kind"
    );
}

/// The [`PublicationJournal`] contract: an empty journal replays empty;
/// every entry kind round-trips in order with every field intact.
///
/// # Panics
///
/// Panics on any contract violation.
pub fn publication_journal_contract<J: PublicationJournal>(make: impl Fn() -> J) {
    let mut journal = make();
    assert!(
        journal
            .replay()
            .expect("an empty journal replays")
            .is_empty()
    );

    let publication = PublicationIdentity(Sha256Digest([0x11; 32]));
    let record = sample_record(publication, "main", "report.pdf");
    let entries = vec![
        JournalEntry::Approved(Box::new(sample_approval(publication, "report.pdf"))),
        // An approval made from the whole-outbox inventory (spike slice
        // 5c): no run, no launch provenance, the unattributed fact.
        JournalEntry::Approved(Box::new(ArtifactApproval {
            approval_id: ArtifactApprovalId(0x0123_4567_89ab_cdf0),
            run_id: None,
            name: "dropped.pdf".to_string(),
            display_name: DisplayName::sanitize("dropped.pdf"),
            attribution: Attribution::Unattributed,
            adapter_id: None,
            executable_approval: None,
            ..sample_approval(publication, "dropped.pdf")
        })),
        // A re-approval of a recovery entry (spike slice 5e,
        // HAP-001-R18): no run, and the publication its bytes were
        // recovered from carried as a location fact that has to survive
        // the journal, or a restart would lose what is being republished.
        JournalEntry::Approved(Box::new(ArtifactApproval {
            approval_id: ArtifactApprovalId(0x0123_4567_89ab_cdf1),
            run_id: None,
            name: "cd".repeat(32),
            display_name: DisplayName::sanitize("report.pdf"),
            attribution: Attribution::Unattributed,
            adapter_id: None,
            executable_approval: None,
            source: ApprovalSource::Recovery {
                recovered_from: PublicationIdentity(Sha256Digest([0x99; 32])),
            },
            ..sample_approval(publication, "report.pdf")
        })),
        JournalEntry::Step(Box::new(sample_step(
            publication,
            JournalStep::PublishedLocal,
            Some(record),
        ))),
        JournalEntry::Step(Box::new(StepEntry {
            outcome: StepOutcome::Failed,
            reason: Some("path-names-a-different-file".to_string()),
            recovery: Some(Sha256Digest([0xcd; 32])),
            ..sample_step(publication, JournalStep::OutboxEscape, None)
        })),
        JournalEntry::Step(Box::new(StepEntry {
            outcome: StepOutcome::Deferred,
            reason: Some("no-handle-after-restart".to_string()),
            ..sample_step(publication, JournalStep::Cleanup, None)
        })),
    ];
    for entry in &entries {
        journal.append(entry).expect("append");
    }
    assert_eq!(journal.replay().expect("replay"), entries);
}

/// The [`BlobStorePort`] contract: a staged and committed copy is read
/// back byte for byte at the returned locator; an aborted stage publishes
/// nothing; a discarded copy is `NotFound` afterwards; the capabilities
/// declare `copy`.
///
/// # Panics
///
/// Panics on any contract violation.
pub fn blob_store_contract<B: BlobStorePort>(make: impl Fn() -> B) {
    let store = make();
    assert_eq!(store.capabilities().publish_mode, PublishMode::Copy);

    let identity = PublicationIdentity(Sha256Digest([0x11; 32]));
    let mut staged = store.stage(&identity).expect("stage");
    staged.write_all(b"%PDF-1.7\nbytes\n").expect("write");
    let locator = staged.commit().expect("commit");
    let mut read_back = Vec::new();
    store
        .open_published(&locator)
        .expect("open")
        .read_to_end(&mut read_back)
        .expect("read");
    assert_eq!(read_back, b"%PDF-1.7\nbytes\n");

    // Staging the same identity again replaces the copy under the same
    // locator: a retry after an interruption never leaves two objects
    // (HAP-001-R29).
    let mut again = store
        .stage(&identity)
        .expect("stage the same identity again");
    again.write_all(b"%PDF-1.7\nsecond\n").expect("write");
    let locator_again = again.commit().expect("commit again");
    assert_eq!(
        locator_again, locator,
        "the same identity, the same locator"
    );
    let mut replaced = Vec::new();
    store
        .open_published(&locator)
        .expect("open")
        .read_to_end(&mut replaced)
        .expect("read");
    assert_eq!(replaced, b"%PDF-1.7\nsecond\n");

    let other = PublicationIdentity(Sha256Digest([0x22; 32]));
    let mut aborted = store.stage(&other).expect("stage");
    aborted.write_all(b"never published").expect("write");
    aborted.abort();

    store.discard(&locator).expect("discard");
    assert!(matches!(
        store.open_published(&locator).map(|_| ()),
        Err(BlobStoreError::NotFound)
    ));
}

/// The contract of a [`BlobStorePort`] with no remote (HAP-001 § Provider
/// states): `upload` after a commit is a successful no-op, safe to repeat,
/// that changes nothing at the locator, and `confirm` still observes
/// nothing, so a record built on it stays `pending`.
///
/// # Panics
///
/// Panics on any contract violation.
pub fn no_remote_blob_store_contract<B: BlobStorePort>(make: impl Fn() -> B) {
    let store = make();
    let identity = PublicationIdentity(Sha256Digest([0x33; 32]));
    let mut staged = store.stage(&identity).expect("stage");
    staged.write_all(b"%PDF-1.7\nlocal\n").expect("write");
    let locator = staged.commit().expect("commit");

    store.upload(&locator).expect("upload is a no-op success");
    store
        .upload(&locator)
        .expect("a repeated upload is a no-op success");
    assert_eq!(
        store.confirm(&locator).expect("confirm runs"),
        None,
        "an upload is never a confirmation"
    );
    let mut read_back = Vec::new();
    store
        .open_published(&locator)
        .expect("open")
        .read_to_end(&mut read_back)
        .expect("read");
    assert_eq!(
        read_back, b"%PDF-1.7\nlocal\n",
        "upload left the copy as it was"
    );
}
