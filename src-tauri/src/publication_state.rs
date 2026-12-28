//! Managed state for the publication surface (spike slice 5b, HAP-001):
//! where this device keeps the product work area (HAP-001-R7, D1: the
//! product's application-data directory, never inside a workspace root)
//! and the device asset paths the dev-mode local-directory provider
//! materializes asset roots in (HAP-001 § Per device; D8's per-OS default,
//! derived under the same application-data directory and never written
//! down). Both are device configuration only: never a record, an event, or
//! an IPC payload value (HAP-001-R5).
//!
//! Neither directory is opened here: every command that uses them
//! re-canonicalizes and re-checks them against the active workspace root
//! at that moment (`WorkAreaRoot::open`, `DeviceAssetPath::open`), which is
//! what HAP-001-R7 and R14 ask for -- a workspace registered over either
//! after configuration refuses the next use, not the one after a restart.
//!
//! The state also carries the **publication surface lock** (R1-001): the
//! approve, publish, and list bodies each hold it for their whole run, so
//! two publications of one identity can never both pass the Catalog's
//! duplicate check and append two records (HAP-001-R23 under concurrency).
//! The shell has one active workspace, so one lock is the per-project lock
//! HAP-001 needs; a second shell process against the same journal is not
//! serialized by it (no single-instance guard exists, as slice 2 records).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use omnifrons_domain::publication::PublicationIdentity;

use crate::provider_state::VerifiedCopiesStore;

/// The identity of the file a device copy was verified at: its path, and
/// where the platform gives them its device and inode, size, and
/// modification and change times. Any difference means the file may hold
/// other bytes, so the next verification hashes it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyStamp {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    /// Device, inode, and change time (seconds, nanoseconds), on a platform
    /// that has them.
    unix: Option<(u64, u64, i64, i64)>,
}

impl CopyStamp {
    /// The stamp of the file `metadata` was read from, read through its
    /// open handle, at `path`.
    #[must_use]
    pub fn of(path: &Path, metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let unix = {
            use std::os::unix::fs::MetadataExt as _;
            Some((
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ))
        };
        #[cfg(not(unix))]
        let unix = None;
        Self {
            path: path.to_path_buf(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
            unix,
        }
    }
}

/// One cached conclusion: the copy at `stamp` was hashed against `digest`
/// and `matched` says whether it agreed.
#[derive(Debug)]
struct CopyVerdict {
    stamp: CopyStamp,
    digest: [u8; 32],
    matched: bool,
}

/// This process's memory of which device copies verified by digest, so a
/// listing hashes a heavy asset only when its file's identity changed
/// (HAP-001-R27, issue #364). Only a verdict is remembered, never a path
/// outside the process, and nothing here is an observation that survives a
/// restart. Clones share one memory: a background verification records its
/// verdict through its own clone.
#[derive(Debug, Clone, Default)]
pub struct CopyVerdicts {
    verdicts: Arc<Mutex<HashMap<String, CopyVerdict>>>,
    /// The publications a background verification is running for, so a
    /// second listing does not start a second hash of the same copy.
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl CopyVerdicts {
    /// The remembered verdict for `publication` when its copy still has
    /// `stamp` and the verdict was reached against `digest`; `None` when the
    /// copy must be hashed again.
    #[must_use]
    pub fn recall(
        &self,
        publication: &PublicationIdentity,
        stamp: &CopyStamp,
        digest: [u8; 32],
    ) -> Option<bool> {
        let verdicts = crate::lock_recovery::lock(&self.verdicts, "copy_verdicts");
        verdicts
            .get(&publication.to_hex())
            .filter(|known| known.stamp == *stamp && known.digest == digest)
            .map(|known| known.matched)
    }

    /// Remember that the copy at `stamp` did (`matched`) or did not agree
    /// with `digest`. Only a completed digest is a verdict: a read error
    /// is never remembered.
    pub fn remember(
        &self,
        publication: &PublicationIdentity,
        stamp: CopyStamp,
        digest: [u8; 32],
        matched: bool,
    ) {
        crate::lock_recovery::lock(&self.verdicts, "copy_verdicts").insert(
            publication.to_hex(),
            CopyVerdict {
                stamp,
                digest,
                matched,
            },
        );
    }

    /// Claim the background verification of `publication`: `false` when one
    /// is already running for it.
    #[must_use]
    pub fn begin_background(&self, publication: &PublicationIdentity) -> bool {
        crate::lock_recovery::lock(&self.in_flight, "copy_verdicts_in_flight")
            .insert(publication.to_hex())
    }

    /// Release the claim [`Self::begin_background`] made.
    pub fn end_background(&self, publication: &PublicationIdentity) {
        crate::lock_recovery::lock(&self.in_flight, "copy_verdicts_in_flight")
            .remove(&publication.to_hex());
    }

    /// Whether no verdict is remembered: for tests that assert nothing was
    /// hashed.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        crate::lock_recovery::lock(&self.verdicts, "copy_verdicts").is_empty()
    }
}

/// The work area's directory name under the application-data directory.
pub const WORK_AREA_DIR: &str = "work-area";

/// The asset roots' parent directory name under the application-data
/// directory; each asset root identity is one subdirectory of it.
pub const ASSET_ROOTS_DIR: &str = "asset-roots";

/// The quarantine directory's name under the application-data directory
/// (spike slice 5d, RCS-001-R10 and its D3): a **sibling** of the work
/// area, never inside it -- HAP-001 fixes the work area's contents as the
/// journal, the recovery entries, and the snapshots, and a quarantined
/// file is none of those.
pub const QUARANTINE_DIR: &str = "quarantine";

/// This shell's managed state for the publication surface: the configured
/// paths, re-validated at every use, and the surface lock.
#[derive(Debug)]
pub struct PublicationState {
    /// The configured product work area.
    pub work_area: PathBuf,
    /// The parent of every device asset path: `<asset_roots>/<asset root
    /// id>` is where an asset root's contents are materialized.
    pub asset_roots: PathBuf,
    /// The configured quarantine directory (spike slice 5d): RCS-001's
    /// landing place for content the product holds but never executes,
    /// re-canonicalized and re-checked against the active workspace at
    /// every use like the work area.
    pub quarantine: PathBuf,
    /// The publications this device verified a copy of after a hydrate
    /// (issue #269, HAP-001-R27): device-local, publication ids only,
    /// never part of the Catalog.
    pub verified_copies: VerifiedCopiesStore,
    /// What this process last concluded about each publication's device
    /// copy, keyed by the copy's identity (issue #364): in memory only, so
    /// no persisted format changes and a restart re-verifies once.
    pub copy_verdicts: CopyVerdicts,
    /// The publication surface lock: held across a whole approve, publish,
    /// or list, so the Catalog's replay-then-append is never interleaved.
    surface: Mutex<()>,
    /// The provider transfers running, per publication (lowercase hex) and
    /// kind. A transfer holds no surface lock while the CLI moves bytes, so
    /// this set is what keeps a second transfer of the same publication and
    /// kind out.
    transfers: Mutex<BTreeSet<(String, TransferKind)>>,
}

/// Which way a provider transfer moves a publication's bytes. An upload
/// and a download of one publication write different things (the remote
/// object; this device's copy, which a download only replaces with bytes
/// that verified against the record), so each kind has its own slot: a
/// hydrate never holds back an upload, and an upload never a hydrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TransferKind {
    /// Step 9's upload: a publish, an explicit retry, or a restart
    /// recovery.
    Upload,
    /// A hydrate: the provider's copy fetched onto this device.
    Download,
}

/// The right to run one publication's provider transfer of one kind,
/// released on drop (also when the transfer panics).
#[derive(Debug)]
pub struct TransferGuard<'a> {
    transfers: &'a Mutex<BTreeSet<(String, TransferKind)>>,
    slot: (String, TransferKind),
}

impl Drop for TransferGuard<'_> {
    fn drop(&mut self) {
        crate::lock_recovery::lock(self.transfers, "publication_transfers").remove(&self.slot);
    }
}

impl PublicationState {
    /// The spike default (D1, D8): both under `app_local_data_dir`, the
    /// same area the approval store and RCS-001-R10's quarantine directory
    /// live in.
    #[must_use]
    pub fn under(app_local_data_dir: &Path) -> Self {
        Self {
            work_area: app_local_data_dir.join(WORK_AREA_DIR),
            asset_roots: app_local_data_dir.join(ASSET_ROOTS_DIR),
            quarantine: app_local_data_dir.join(QUARANTINE_DIR),
            verified_copies: VerifiedCopiesStore::under(app_local_data_dir),
            copy_verdicts: CopyVerdicts::default(),
            surface: Mutex::new(()),
            transfers: Mutex::new(BTreeSet::new()),
        }
    }

    /// Claim `publication`'s provider transfer of `kind`: `None` when one of
    /// that kind is already running for it. Taken under the surface lock,
    /// together with the validation that justifies the transfer, and held
    /// across the transfer, which runs without the surface lock.
    #[must_use]
    pub fn begin_transfer(
        &self,
        publication: &PublicationIdentity,
        kind: TransferKind,
    ) -> Option<TransferGuard<'_>> {
        let slot = (publication.to_hex(), kind);
        // Lazily: a guard built for a refused claim would release the
        // running transfer's entry when it dropped.
        let claimed = crate::lock_recovery::lock(&self.transfers, "publication_transfers")
            .insert(slot.clone());
        claimed.then(|| TransferGuard {
            transfers: &self.transfers,
            slot,
        })
    }

    /// Take the publication surface lock for the duration of one command
    /// body. A lock a panicking holder poisoned is taken all the same: it
    /// guards no data, and every command re-reads what it works on.
    pub fn lock_surface(&self) -> MutexGuard<'_, ()> {
        crate::lock_recovery::lock(&self.surface, "publication_surface")
    }

    /// Whether the surface lock is free at this moment, without waiting:
    /// for tests that assert a transfer runs outside it. Held by the caller
    /// itself, it reads as taken rather than deadlocking.
    #[cfg(test)]
    pub fn surface_is_free(&self) -> bool {
        !matches!(
            self.surface.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{ASSET_ROOTS_DIR, PublicationState, QUARANTINE_DIR, WORK_AREA_DIR};
    #[cfg(unix)]
    use omnifrons_adapters::LocalDirBlobStore;
    #[cfg(unix)]
    use omnifrons_app::{WorkspaceRoot, blob_store::DeviceAssetPath};
    #[cfg(unix)]
    use omnifrons_domain::publication::AssetRootId;
    use omnifrons_domain::publication::PublicationIdentity;

    #[test]
    fn the_default_paths_sit_under_the_application_data_directory() {
        let base = std::path::Path::new("/tmp/app-data");
        let state = PublicationState::under(base);
        assert_eq!(state.work_area, base.join(WORK_AREA_DIR));
        assert_eq!(state.asset_roots, base.join(ASSET_ROOTS_DIR));
        assert_eq!(WORK_AREA_DIR, "work-area");
        assert_eq!(ASSET_ROOTS_DIR, "asset-roots");
        // Spike slice 5d: the quarantine directory is a sibling of the
        // work area, never inside it (RCS-001 D3).
        assert_eq!(state.quarantine, base.join(QUARANTINE_DIR));
        assert_eq!(QUARANTINE_DIR, "quarantine");
        assert!(
            !state.quarantine.starts_with(&state.work_area),
            "the quarantine directory is a sibling of the work area, not part of it"
        );
    }

    /// The surface lock is one lock: a second take waits for the first
    /// guard to drop (proven by `try_lock` failing while a guard is held).
    #[test]
    fn the_surface_lock_excludes_a_second_holder() {
        let state = PublicationState::under(std::path::Path::new("/tmp/app-data"));
        let guard = state.lock_surface();
        assert!(state.surface.try_lock().is_err(), "held");
        drop(guard);
        assert!(state.surface.try_lock().is_ok(), "released");
    }

    /// One transfer per publication and kind: a second claim of the same
    /// one is refused while the first guard lives, another publication's
    /// is not, and dropping the guard (also by a panic) frees it.
    #[test]
    fn a_publication_has_one_transfer_of_a_kind_at_a_time() {
        use super::TransferKind::Upload;
        let state = PublicationState::under(std::path::Path::new("/tmp/app-data"));
        let one = PublicationIdentity(omnifrons_domain::executable::Sha256Digest([1; 32]));
        let two = PublicationIdentity(omnifrons_domain::executable::Sha256Digest([2; 32]));
        let guard = state.begin_transfer(&one, Upload).expect("claimed");
        assert!(
            state.begin_transfer(&one, Upload).is_none(),
            "already running"
        );
        assert!(
            state.begin_transfer(&two, Upload).is_some(),
            "another publication"
        );
        drop(guard);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = state.begin_transfer(&one, Upload).expect("claimed again");
            panic!("the transfer panicked");
        }));
        assert!(panicked.is_err());
        assert!(
            state.begin_transfer(&one, Upload).is_some(),
            "freed by the unwind"
        );
    }

    /// An upload and a download of one publication hold separate slots: a
    /// hydrate never holds back an upload, nor an upload a hydrate. The
    /// same kind still excludes itself, and each guard frees only its own.
    #[test]
    fn an_upload_and_a_download_of_one_publication_do_not_exclude_each_other() {
        use super::TransferKind::{Download, Upload};
        let state = PublicationState::under(std::path::Path::new("/tmp/app-data"));
        let one = PublicationIdentity(omnifrons_domain::executable::Sha256Digest([1; 32]));
        let download = state
            .begin_transfer(&one, Download)
            .expect("download claimed");
        let upload = state
            .begin_transfer(&one, Upload)
            .expect("upload beside a download");
        assert!(
            state.begin_transfer(&one, Download).is_none(),
            "one download"
        );
        assert!(state.begin_transfer(&one, Upload).is_none(), "one upload");
        drop(upload);
        assert!(
            state.begin_transfer(&one, Download).is_none(),
            "download still held"
        );
        assert!(state.begin_transfer(&one, Upload).is_some(), "upload freed");
        drop(download);
        assert!(
            state.begin_transfer(&one, Download).is_some(),
            "download freed"
        );
    }

    /// S5: a panic while the surface is held poisons its lock; the surface
    /// is still taken afterwards, and is still one lock.
    #[test]
    fn the_surface_is_still_taken_after_a_panic_poisoned_its_lock() {
        let state = PublicationState::under(std::path::Path::new("/tmp/app-data"));

        crate::ipc::commands::poison(&state.surface);

        let guard = state.lock_surface();
        assert!(
            matches!(
                state.surface.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ),
            "held"
        );
        drop(guard);
    }

    /// A nonblocking provider cleanup must not stall the actual shell
    /// publication surface guard when a staging FIFO is encountered.
    #[cfg(unix)]
    #[test]
    fn bound_cleanup_returns_for_a_fifo_while_the_publication_surface_is_held() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::mpsc::sync_channel;
        use std::sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        };
        use std::time::Duration;

        struct TestDir(std::path::PathBuf);
        impl Drop for TestDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "omnifrons-publication-state-fifo-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).expect("owned fixture root");
        let fixture = TestDir(root);
        let workspace_path = fixture.0.join("workspace");
        std::fs::create_dir(&workspace_path).expect("owned workspace");
        let workspace = WorkspaceRoot::new(&workspace_path).expect("workspace");
        let asset_path = DeviceAssetPath::open(&fixture.0.join("assets/main"), &[&workspace])
            .expect("validated provider root");
        std::fs::set_permissions(asset_path.path(), std::fs::Permissions::from_mode(0o700))
            .expect("owner-only provider root");
        let fifo = asset_path
            .path()
            .join(format!(".{}.42-7.part", "ab".repeat(32)));
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("owned FIFO fixture command")
                .success(),
            "mkfifo creates the owned fixture"
        );
        std::fs::set_permissions(&fifo, std::fs::Permissions::from_mode(0o600))
            .expect("owner-only FIFO");

        let provider = LocalDirBlobStore::open(&asset_path, AssetRootId::new("main").expect("id"));
        let state = Arc::new(PublicationState::under(&fixture.0));
        let (done, received) = sync_channel(1);
        let (release, continue_worker) = sync_channel(1);
        let worker_state = Arc::clone(&state);
        let worker = std::thread::spawn(move || {
            let _surface_guard = worker_state.lock_surface();
            done.send(provider.cleanup_abandoned_staging())
                .expect("test receiver remains available");
            continue_worker
                .recv_timeout(Duration::from_secs(1))
                .expect("test releases the guarded worker");
        });

        let report = received
            .recv_timeout(Duration::from_secs(1))
            .expect("FIFO cleanup returns while the real surface guard is held");
        assert!(
            state.surface.try_lock().is_err(),
            "real surface guard remains held"
        );
        release.send(()).expect("worker awaits release");
        worker.join().expect("bounded worker exits");
        assert_eq!(report.inspected, 1);
        assert_eq!(report.retained, 1);
        assert_eq!(report.removed, 0);
        assert_eq!(report.failures, 0);
        assert!(fifo.exists(), "the owned FIFO remains");
    }
}
