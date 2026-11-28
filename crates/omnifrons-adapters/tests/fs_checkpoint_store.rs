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
    let id = store.save("sealed text").expect("save");
    let outcome = outcome_file(&temp.store_dir(), &id);

    for (recorded, token) in [
        (SwitchOutcome::Claimed, "claimed"),
        (SwitchOutcome::Uncertain, "uncertain"),
        (SwitchOutcome::Aborted, "aborted"),
    ] {
        store.record_outcome(&id, recorded).expect("record");
        assert_eq!(std::fs::read_to_string(&outcome).expect("outcome"), token);
    }
    assert_eq!(store.load(&id).expect("load"), "sealed text");
    let mut expected = vec![
        format!("{id}.{}", FsCheckpointStore::EXTENSION),
        format!("{id}.{}", FsCheckpointStore::OUTCOME_EXTENSION),
    ];
    expected.sort();
    assert_eq!(
        names(&temp.store_dir()),
        expected,
        "no temporary file remains"
    );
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
