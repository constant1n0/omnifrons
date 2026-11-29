//! The real checkpoint store of the same-device switch (checkpoint-and-
//! restart switching, T5b): `FsCheckpointStore` over a real directory, the
//! place `omnifrons_app::switch::prepare` saves a sealed checkpoint and
//! `record_outcome` records what became of it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::FsCheckpointStore;
use omnifrons_app::switch::{
    CheckpointId, CheckpointStore as _, CheckpointStoreError, SwitchOutcome,
};

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-checkpoint-store-{}-{label}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// The store's own directory under this fixture: not created yet.
    fn store_dir(&self) -> PathBuf {
        self.0.join(FsCheckpointStore::DIR_NAME)
    }

    fn store(&self) -> FsCheckpointStore {
        FsCheckpointStore::under(self.path())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list the store")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8")
        })
        .collect();
    names.sort();
    names
}

fn checkpoint_file(dir: &Path, id: &CheckpointId) -> PathBuf {
    dir.join(format!("{id}.{}", FsCheckpointStore::EXTENSION))
}

fn outcome_file(dir: &Path, id: &CheckpointId) -> PathBuf {
    dir.join(format!("{id}.{}", FsCheckpointStore::OUTCOME_EXTENSION))
}

/// Whether `id` is `checkpoint-<digits>-<digits>`.
fn has_id_shape(id: &CheckpointId) -> bool {
    let Some(rest) = id.as_str().strip_prefix("checkpoint-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let seconds = parts.next().unwrap_or_default();
    let counter = parts.next().unwrap_or_default();
    parts.next().is_none()
        && !seconds.is_empty()
        && !counter.is_empty()
        && seconds.bytes().all(|byte| byte.is_ascii_digit())
        && counter.bytes().all(|byte| byte.is_ascii_digit())
}

#[test]
fn the_directory_is_the_fixed_name_under_the_base() {
    let temp = TempDir::new("dir");
    assert_eq!(FsCheckpointStore::DIR_NAME, "switch-checkpoints");
    assert_eq!(temp.store().dir(), temp.store_dir());
}

#[test]
fn a_saved_text_loads_back_exactly_under_a_valid_id() {
    let temp = TempDir::new("roundtrip");
    let store = temp.store();
    let sealed = "schema=31:omnifrons.switch-checkpoint/1\nbody\n";

    let id = store.save(sealed).expect("save");

    assert!(has_id_shape(&id), "{id}");
    assert_eq!(
        CheckpointId::new(id.as_str()).expect("a valid token"),
        id,
        "the id is a valid checkpoint id token"
    );
    assert_eq!(store.load(&id).expect("load"), sealed);
    assert_eq!(
        std::fs::read_to_string(checkpoint_file(&temp.store_dir(), &id)).expect("file"),
        sealed
    );
}

#[test]
fn two_saves_give_two_ids_and_leave_no_temporary_file() {
    let temp = TempDir::new("two");
    let store = temp.store();

    let first = store.save("one").expect("first");
    let second = store.save("two").expect("second");

    assert_ne!(first, second);
    assert_eq!(store.load(&first).expect("first"), "one");
    assert_eq!(store.load(&second).expect("second"), "two");
    let mut expected = vec![
        format!("{first}.{}", FsCheckpointStore::EXTENSION),
        format!("{second}.{}", FsCheckpointStore::EXTENSION),
    ];
    expected.sort();
    assert_eq!(names(&temp.store_dir()), expected);
}

#[test]
fn an_unknown_id_is_not_found_for_load_and_for_record_outcome() {
    let temp = TempDir::new("unknown");
    let store = temp.store();
    store.save("kept").expect("save");
    let unknown = CheckpointId::new("checkpoint-1-999").expect("id");

    assert_eq!(store.load(&unknown), Err(CheckpointStoreError::NotFound));
    assert_eq!(store.outcome(&unknown), Err(CheckpointStoreError::NotFound));
    assert_eq!(
        store.record_outcome(&unknown, SwitchOutcome::Aborted),
        Err(CheckpointStoreError::NotFound)
    );
    assert!(!outcome_file(&temp.store_dir(), &unknown).exists());
}

#[test]
fn a_store_whose_directory_does_not_exist_yet_reports_not_found() {
    let temp = TempDir::new("missing");
    let store = temp.store();
    let id = CheckpointId::new("checkpoint-1-0").expect("id");

    assert_eq!(store.load(&id), Err(CheckpointStoreError::NotFound));
    assert!(!temp.store_dir().exists(), "a load creates nothing");
}

#[test]
fn record_outcome_writes_the_token_to_a_sibling_and_leaves_the_checkpoint_untouched() {
    let temp = TempDir::new("outcome");
    let store = temp.store();
    let mut expected = Vec::new();

    for (recorded, token) in [
        (SwitchOutcome::Claimed, "claimed"),
        (SwitchOutcome::Uncertain, "uncertain"),
        (SwitchOutcome::Aborted, "aborted"),
    ] {
        let id = store.save("sealed text").expect("save");
        assert_eq!(store.outcome(&id), Ok(None), "no outcome before one");
        store.record_outcome(&id, recorded).expect("record");
        assert_eq!(
            std::fs::read_to_string(outcome_file(&temp.store_dir(), &id)).expect("outcome"),
            token
        );
        assert_eq!(store.outcome(&id), Ok(Some(recorded)));
        assert_eq!(store.load(&id).expect("load"), "sealed text");
        expected.push(format!("{id}.{}", FsCheckpointStore::EXTENSION));
        expected.push(format!("{id}.{}", FsCheckpointStore::OUTCOME_EXTENSION));
    }
    expected.sort();
    assert_eq!(
        names(&temp.store_dir()),
        expected,
        "no temporary file remains"
    );
}

#[test]
fn the_same_outcome_again_is_acknowledged_and_a_conflicting_one_keeps_the_first() {
    let temp = TempDir::new("first-wins");
    let store = temp.store();
    let id = store.save("sealed text").expect("save");
    let file = outcome_file(&temp.store_dir(), &id);
    store
        .record_outcome(&id, SwitchOutcome::Claimed)
        .expect("first");

    assert_eq!(store.record_outcome(&id, SwitchOutcome::Claimed), Ok(()));
    for conflicting in [SwitchOutcome::Aborted, SwitchOutcome::Uncertain] {
        assert_eq!(
            store.record_outcome(&id, conflicting),
            Err(CheckpointStoreError::Concluded(SwitchOutcome::Claimed)),
            "{conflicting:?}"
        );
    }

    assert_eq!(std::fs::read_to_string(&file).expect("outcome"), "claimed");
    assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Claimed)));
    let mut expected = vec![
        format!("{id}.{}", FsCheckpointStore::EXTENSION),
        format!("{id}.{}", FsCheckpointStore::OUTCOME_EXTENSION),
    ];
    expected.sort();
    assert_eq!(
        names(&temp.store_dir()),
        expected,
        "a refused outcome leaves no temporary file"
    );
}

/// An outcome file already at the final name, as another process would
/// have linked it: the link fails with `AlreadyExists`, and the token on
/// disk decides between an acknowledged retry and a refusal. A token that
/// is not one is never replaced.
#[test]
fn an_outcome_already_on_disk_is_read_and_never_replaced() {
    let temp = TempDir::new("on-disk");
    let store = temp.store();
    let id = store.save("sealed text").expect("save");
    let file = outcome_file(&temp.store_dir(), &id);
    std::fs::write(&file, "aborted").expect("seed");

    assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Aborted)));
    assert_eq!(store.record_outcome(&id, SwitchOutcome::Aborted), Ok(()));
    assert_eq!(
        store.record_outcome(&id, SwitchOutcome::Claimed),
        Err(CheckpointStoreError::Concluded(SwitchOutcome::Aborted))
    );
    assert_eq!(std::fs::read_to_string(&file).expect("outcome"), "aborted");

    let garbled = store.save("another").expect("save");
    let garbled_file = outcome_file(&temp.store_dir(), &garbled);
    std::fs::write(&garbled_file, "claimed?").expect("seed");
    assert_eq!(
        store.outcome(&garbled),
        Err(CheckpointStoreError::Unavailable)
    );
    assert_eq!(
        store.record_outcome(&garbled, SwitchOutcome::Claimed),
        Err(CheckpointStoreError::Unavailable)
    );
    assert_eq!(
        std::fs::read_to_string(&garbled_file).expect("outcome"),
        "claimed?"
    );
}

/// Without hard links an outcome file exists before its token is whole: an
/// empty or half-written one reads as `Unavailable`, never as no outcome
/// or as another one, and is never replaced.
#[test]
fn an_empty_or_half_written_outcome_file_is_unavailable() {
    let temp = TempDir::new("half-written");
    let store = temp.store();
    for partial in [
        "",
        "c",
        "clai",
        "claime",
        "un",
        "abort",
        "claimedX",
        "Claimed",
        "claimed\n",
    ] {
        let id = store.save("sealed text").expect("save");
        let file = outcome_file(&temp.store_dir(), &id);
        std::fs::write(&file, partial).expect("seed");

        assert_eq!(
            store.outcome(&id),
            Err(CheckpointStoreError::Unavailable),
            "{partial:?}"
        );
        for outcome in [
            SwitchOutcome::Claimed,
            SwitchOutcome::Uncertain,
            SwitchOutcome::Aborted,
        ] {
            assert_eq!(
                store.record_outcome(&id, outcome),
                Err(CheckpointStoreError::Unavailable),
                "{partial:?} against {outcome:?}"
            );
        }
        assert_eq!(std::fs::read_to_string(&file).expect("outcome"), partial);
    }
}

/// Outcomes racing on one checkpoint: exactly one is kept, every caller
/// that reported it is acknowledged, and every other is refused with it.
#[test]
fn racing_outcomes_keep_exactly_one() {
    let temp = TempDir::new("race");
    let store = temp.store();
    let id = store.save("sealed text").expect("save");
    let reported = [
        SwitchOutcome::Claimed,
        SwitchOutcome::Aborted,
        SwitchOutcome::Uncertain,
    ]
    .repeat(3);
    let barrier = std::sync::Barrier::new(reported.len());

    let results: Vec<(SwitchOutcome, Result<(), CheckpointStoreError>)> =
        std::thread::scope(|scope| {
            let racers: Vec<_> = reported
                .iter()
                .map(|&outcome| {
                    let (store, id, barrier) = (&store, &id, &barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        (outcome, store.record_outcome(id, outcome))
                    })
                })
                .collect();
            racers
                .into_iter()
                .map(|racer| racer.join().expect("racer"))
                .collect()
        });

    let kept = store
        .outcome(&id)
        .expect("readable")
        .expect("one outcome is kept");
    for (outcome, result) in results {
        let expected = if outcome == kept {
            Ok(())
        } else {
            Err(CheckpointStoreError::Concluded(kept))
        };
        assert_eq!(result, expected, "{outcome:?} against {kept:?}");
    }
    assert_eq!(
        std::fs::read_to_string(outcome_file(&temp.store_dir(), &id)).expect("outcome"),
        kept.as_str()
    );
    assert_eq!(
        names(&temp.store_dir()).len(),
        2,
        "no temporary file remains"
    );
}

/// A crash between an outcome's temporary write and its link leaves a
/// `.checkpoint.<pid>-<n>.part` file; a later save removes it once stale
/// and leaves a fresh one, which may belong to a write in progress.
#[test]
fn a_temporary_left_by_a_crash_is_reclaimed_once_stale() {
    let temp = TempDir::new("reclaim");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    let stale = dir.join(".checkpoint.1-0.part");
    let fresh = dir.join(".checkpoint.1-1.part");
    std::fs::write(&stale, "claimed").expect("stale");
    std::fs::write(&fresh, "aborted").expect("fresh");
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .expect("open")
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_hours(2))
        .expect("age it");

    temp.store().save("sealed text").expect("save");

    assert!(!stale.exists(), "a stale temporary is reclaimed");
    assert!(fresh.exists(), "a fresh one is left alone");
}

#[test]
fn saving_past_the_retention_prunes_the_oldest_checkpoint_and_its_outcome() {
    let temp = TempDir::new("retain");
    let store = temp.store();
    assert_eq!(FsCheckpointStore::RETAINED, 16);
    let first = store.save("first").expect("first");
    store
        .record_outcome(&first, SwitchOutcome::Aborted)
        .expect("outcome");
    let mut kept = Vec::new();
    for n in 0..FsCheckpointStore::RETAINED {
        kept.push(store.save(&format!("text {n}")).expect("save"));
    }

    assert_eq!(store.load(&first), Err(CheckpointStoreError::NotFound));
    assert!(!outcome_file(&temp.store_dir(), &first).exists());
    for id in &kept {
        assert!(store.load(id).is_ok(), "{id} is kept");
    }
    assert_eq!(names(&temp.store_dir()).len(), FsCheckpointStore::RETAINED);
}

#[test]
fn prune_orders_by_the_numeric_parts_and_spares_other_names() {
    let temp = TempDir::new("order");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    // Sixteen older checkpoints: second 2, then seconds 10 to 24. As text,
    // "checkpoint-10-0" sorts before "checkpoint-2-0"; by number it does not.
    let mut seconds = vec![2];
    seconds.extend(10..25);
    assert_eq!(seconds.len(), FsCheckpointStore::RETAINED);
    for second in &seconds {
        let name = format!("checkpoint-{second}-0.{}", FsCheckpointStore::EXTENSION);
        std::fs::write(dir.join(name), "old").expect("seed");
    }
    std::fs::write(dir.join("notes.txt"), "not ours").expect("foreign");

    let store = temp.store();
    let new = store.save("new").expect("save");

    let oldest = CheckpointId::new("checkpoint-2-0").expect("id");
    let tenth = CheckpointId::new("checkpoint-10-0").expect("id");
    assert_eq!(store.load(&oldest), Err(CheckpointStoreError::NotFound));
    assert_eq!(store.load(&tenth).expect("kept"), "old");
    assert_eq!(store.load(&new).expect("new"), "new");
    assert!(
        dir.join("notes.txt").exists(),
        "a foreign name is left alone"
    );
}

#[test]
fn a_save_after_the_clock_was_set_back_keeps_its_own_checkpoint() {
    let temp = TempDir::new("rewind");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    // A full store written while the clock ran far ahead: every seeded id
    // carries more seconds than the fresh save's, so the fresh one sorts
    // oldest.
    let future = 9_000_000_000_u64;
    for n in 0..FsCheckpointStore::RETAINED as u64 {
        let name = format!(
            "checkpoint-{}-0.{}",
            future + n,
            FsCheckpointStore::EXTENSION
        );
        std::fs::write(dir.join(name), "old").expect("seed");
    }

    let store = temp.store();
    let fresh = store.save("fresh").expect("save");

    assert_eq!(
        store.load(&fresh).expect("the fresh save is kept"),
        "fresh",
        "a save never prunes the checkpoint it has just written"
    );
    let oldest = CheckpointId::new(format!("checkpoint-{future}-0")).expect("id");
    assert_eq!(
        store.load(&oldest),
        Err(CheckpointStoreError::NotFound),
        "the oldest other checkpoint is pruned in its place"
    );
    for n in 1..FsCheckpointStore::RETAINED as u64 {
        let id = CheckpointId::new(format!("checkpoint-{}-0", future + n)).expect("id");
        assert_eq!(store.load(&id).expect("kept"), "old", "{id} is kept");
    }
    assert_eq!(
        names(&dir).len(),
        FsCheckpointStore::RETAINED,
        "the store keeps its bound"
    );
}

#[cfg(unix)]
#[test]
fn the_directory_is_owner_only_and_each_file_is_0600() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = TempDir::new("modes");
    let store = temp.store();
    let id = store.save("sealed").expect("save");
    store
        .record_outcome(&id, SwitchOutcome::Claimed)
        .expect("outcome");
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };

    assert_eq!(mode(&temp.store_dir()), 0o700);
    assert_eq!(mode(&checkpoint_file(&temp.store_dir(), &id)), 0o600);
    assert_eq!(mode(&outcome_file(&temp.store_dir(), &id)), 0o600);
}

#[test]
fn a_store_that_cannot_create_its_directory_is_unavailable() {
    let temp = TempDir::new("blocked");
    // A file where the store's directory would go.
    std::fs::write(temp.store_dir(), "in the way").expect("blocker");
    let store = temp.store();

    assert_eq!(store.save("sealed"), Err(CheckpointStoreError::Unavailable));
}
