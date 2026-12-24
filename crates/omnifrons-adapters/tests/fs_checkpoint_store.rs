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

fn started_file(dir: &Path, id: &CheckpointId) -> PathBuf {
    dir.join(format!("{id}.{}", FsCheckpointStore::STARTED_EXTENSION))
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
    // carries more seconds than the fresh save's. By its numbers the fresh
    // one is the oldest, but a future-dated id counts as older still.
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
        "the oldest future-dated checkpoint is pruned"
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

/// Write a sealed checkpoint file named `stem` straight into `dir`, as an
/// earlier process or another tool would have left it.
fn seed(dir: &Path, stem: &str, text: &str) {
    std::fs::write(
        dir.join(format!("{stem}.{}", FsCheckpointStore::EXTENSION)),
        text,
    )
    .expect("seed");
}

fn id(text: &str) -> CheckpointId {
    CheckpointId::new(text).expect("id")
}

/// The unix second now, read from the clock the store's ids come from.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs()
}

/// The store writes `checkpoint-<seconds>-<counter>` with both numbers in
/// plain decimal: ASCII digits, no sign, no leading zero but for `0`
/// itself, within `u64`. A name a looser parse would read as a small
/// number is not one the store wrote, so prune neither counts it toward the
/// retention nor deletes it, nor its outcome file.
#[test]
fn prune_counts_and_deletes_only_names_the_store_writes() {
    let temp = TempDir::new("strict-names");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    // Sixteen of the store's own: second 0, written as a single `0`, then
    // seconds 10 to 24.
    let mut seconds = vec![0];
    seconds.extend(10..25);
    assert_eq!(seconds.len(), FsCheckpointStore::RETAINED);
    for second in &seconds {
        seed(&dir, &format!("checkpoint-{second}-0"), "old");
    }
    let foreign = [
        "checkpoint-+1-0",
        "checkpoint-1-+0",
        "checkpoint-007-0",
        "checkpoint-1-01",
        "checkpoint-00-0",
        "checkpoint--0",
        "checkpoint-1-",
        "checkpoint-18446744073709551616-0",
    ];
    for stem in foreign {
        seed(&dir, stem, "not ours");
    }
    let foreign_outcome = dir.join(format!(
        "checkpoint-007-0.{}",
        FsCheckpointStore::OUTCOME_EXTENSION
    ));
    std::fs::write(&foreign_outcome, "aborted").expect("foreign outcome");

    let store = temp.store();
    let new = store.save("new").expect("save");

    assert_eq!(
        store.load(&id("checkpoint-0-0")),
        Err(CheckpointStoreError::NotFound),
        "the oldest of the store's own is pruned: `0` is a number it writes"
    );
    for second in 10..25 {
        let kept = id(&format!("checkpoint-{second}-0"));
        assert_eq!(store.load(&kept).expect("kept"), "old", "{kept} is kept");
    }
    assert_eq!(store.load(&new).expect("new"), "new");
    for stem in foreign {
        let file = dir.join(format!("{stem}.{}", FsCheckpointStore::EXTENSION));
        assert_eq!(
            std::fs::read_to_string(&file).expect("a foreign name is left alone"),
            "not ours",
            "{stem}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&foreign_outcome).expect("its outcome is left alone"),
        "aborted"
    );
    assert_eq!(
        names(&dir).len(),
        FsCheckpointStore::RETAINED + foreign.len() + 1,
        "sixteen of the store's own, and every foreign file"
    );
}

/// A clock set back for good: the store holds sixteen checkpoints dated
/// after the time now. Each one counts as older than every checkpoint at or
/// before now, so the saves made after the rewind are all kept, and the
/// future-dated ones go first, oldest first among themselves, with their
/// outcome files. Once none is left, the ordinary retention resumes.
#[test]
fn after_a_lasting_rewind_later_saves_are_kept_and_future_dated_ones_go_first() {
    let temp = TempDir::new("lasting-rewind");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    let future = 9_000_000_000_u64;
    assert!(future > unix_now(), "the seeded seconds are in the future");
    let retained = FsCheckpointStore::RETAINED as u64;
    let future_id = |n: u64| id(&format!("checkpoint-{}-0", future + n));
    for n in 0..retained {
        seed(&dir, future_id(n).as_str(), "future-dated");
    }
    let first_outcome = outcome_file(&dir, &future_id(0));
    std::fs::write(&first_outcome, "claimed").expect("seed outcome");

    let store = temp.store();
    let mut after = Vec::new();
    for n in 0..2 {
        after.push(store.save(&format!("after the rewind {n}")).expect("save"));
    }

    for (n, saved) in after.iter().enumerate() {
        assert_eq!(
            store.load(saved).expect("a save after the rewind is kept"),
            format!("after the rewind {n}")
        );
    }
    for n in 0..2 {
        assert_eq!(
            store.load(&future_id(n)),
            Err(CheckpointStoreError::NotFound),
            "the oldest future-dated checkpoint goes first"
        );
    }
    assert!(!first_outcome.exists(), "with its outcome file");
    for n in 2..retained {
        assert_eq!(store.load(&future_id(n)).expect("kept"), "future-dated");
    }
    assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);

    for n in 2..retained {
        after.push(store.save(&format!("after the rewind {n}")).expect("save"));
        assert_eq!(
            store.load(&future_id(n)),
            Err(CheckpointStoreError::NotFound),
            "every later save prunes the next future-dated one"
        );
    }
    for saved in &after {
        assert!(store.load(saved).is_ok(), "{saved} is kept");
    }
    assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);

    let last = store.save("one more").expect("save");
    assert_eq!(
        store.load(&after[0]),
        Err(CheckpointStoreError::NotFound),
        "with no future-dated one left, the oldest save goes"
    );
    for saved in after.iter().skip(1).chain([&last]) {
        assert!(store.load(saved).is_ok(), "{saved} is kept");
    }
    assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);
}

/// A future-dated checkpoint counts as older than every one at or before
/// now, even one far older by its seconds.
#[test]
fn a_future_dated_checkpoint_is_pruned_before_an_older_one() {
    let temp = TempDir::new("future-first");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    let future = 9_000_000_000_u64;
    for second in 10..18 {
        seed(&dir, &format!("checkpoint-{second}-0"), "past");
    }
    for n in 0..8 {
        seed(&dir, &format!("checkpoint-{}-{n}", future + n), "future");
    }

    let store = temp.store();
    let fresh = store.save("fresh").expect("save");

    assert_eq!(
        store.load(&id(&format!("checkpoint-{future}-0"))),
        Err(CheckpointStoreError::NotFound),
        "the oldest future-dated checkpoint is pruned"
    );
    for second in 10..18 {
        let past = id(&format!("checkpoint-{second}-0"));
        assert_eq!(store.load(&past).expect("kept"), "past", "{past} is kept");
    }
    assert_eq!(store.load(&fresh).expect("fresh"), "fresh");
    assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);
}

/// A clock stepped back briefly: the newest checkpoints were written in the
/// five minutes before the step, so their seconds run up to 300 after the
/// time now. They count as present, not future-dated, so prune deletes the
/// store's oldest checkpoint and never one of those recent ones.
#[test]
fn after_a_brief_step_back_prune_deletes_the_oldest_and_keeps_the_recent_ones() {
    let temp = TempDir::new("brief-step");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    for second in 10..18 {
        seed(&dir, &format!("checkpoint-{second}-0"), "old");
    }
    // Seconds now + 300 down to now + 90. The store reads its own time
    // after this one, never earlier, so each stays within the margin.
    let now = unix_now();
    let recent = |n: u64| id(&format!("checkpoint-{}-0", now + 300 - n * 30));
    for n in 0..8 {
        seed(&dir, recent(n).as_str(), "recent");
    }

    let store = temp.store();
    let fresh = store.save("fresh").expect("save");

    assert_eq!(
        store.load(&id("checkpoint-10-0")),
        Err(CheckpointStoreError::NotFound),
        "the store's oldest checkpoint is pruned"
    );
    for n in 0..8 {
        assert_eq!(
            store.load(&recent(n)).expect("a recent checkpoint is kept"),
            "recent",
            "{}",
            recent(n)
        );
    }
    for second in 11..18 {
        let old = id(&format!("checkpoint-{second}-0"));
        assert_eq!(store.load(&old).expect("kept"), "old", "{old} is kept");
    }
    assert_eq!(store.load(&fresh).expect("fresh"), "fresh");
    assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);
}

/// The guard that spares the checkpoint a save has just written still
/// holds when it sorts oldest of those at or before now: sixteen others of
/// the same second, from a process whose counter ran further. The oldest
/// other is pruned in its place.
#[test]
fn a_save_never_prunes_its_own_checkpoint_when_it_sorts_oldest() {
    for attempt in 0..5 {
        let temp = TempDir::new(&format!("own-oldest-{attempt}"));
        let dir = temp.store_dir();
        std::fs::create_dir_all(&dir).expect("store dir");
        let now = unix_now();
        let retained = FsCheckpointStore::RETAINED as u64;
        let other = |n: u64| id(&format!("checkpoint-{now}-{}", u64::MAX - n));
        for n in 0..retained {
            seed(&dir, other(n).as_str(), "same second");
        }

        let store = temp.store();
        let fresh = store.save("fresh").expect("save");
        if !fresh.as_str().starts_with(&format!("checkpoint-{now}-")) {
            // The clock turned a second between the seeds and the save, so
            // the fresh one did not sort oldest: try again.
            continue;
        }

        assert_eq!(store.load(&fresh).expect("the fresh save is kept"), "fresh");
        assert_eq!(
            store.load(&other(retained - 1)),
            Err(CheckpointStoreError::NotFound),
            "the oldest other checkpoint is pruned in its place"
        );
        for n in 0..retained - 1 {
            assert_eq!(store.load(&other(n)).expect("kept"), "same second");
        }
        assert_eq!(names(&dir).len(), FsCheckpointStore::RETAINED);
        return;
    }
    panic!("the clock turned a second on every attempt");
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
    store.mark_started(&id).expect("mark");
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
    assert_eq!(mode(&started_file(&temp.store_dir(), &id)), 0o600);
}

#[test]
fn a_store_that_cannot_create_its_directory_is_unavailable() {
    let temp = TempDir::new("blocked");
    // A file where the store's directory would go.
    std::fs::write(temp.store_dir(), "in the way").expect("blocker");
    let store = temp.store();

    assert_eq!(store.save("sealed"), Err(CheckpointStoreError::Unavailable));
}

// -- The started mark --

#[test]
fn a_mark_is_the_started_token_in_a_sibling_and_touches_nothing_else() {
    let temp = TempDir::new("mark");
    let store = temp.store();
    let id = store.save("sealed text").expect("save");
    assert_eq!(store.is_started(&id), Ok(false), "no mark before one");

    store.mark_started(&id).expect("mark");

    assert_eq!(store.is_started(&id), Ok(true));
    assert_eq!(
        std::fs::read_to_string(started_file(&temp.store_dir(), &id)).expect("mark"),
        "started"
    );
    assert_eq!(store.load(&id).expect("load"), "sealed text");
    assert_eq!(
        store.outcome(&id),
        Ok(None),
        "a mark is not an outcome: the switch is still open"
    );
    assert_eq!(
        names(&temp.store_dir()),
        [
            format!("{id}.{}", FsCheckpointStore::EXTENSION),
            format!("{id}.{}", FsCheckpointStore::STARTED_EXTENSION),
        ],
        "no temporary file remains"
    );
}

#[test]
fn marking_again_is_acknowledged_and_an_outcome_does_not_remove_the_mark() {
    let temp = TempDir::new("mark-twice");
    let store = temp.store();
    let id = store.save("sealed").expect("save");

    store.mark_started(&id).expect("mark");
    store.mark_started(&id).expect("marking again");
    store
        .record_outcome(&id, SwitchOutcome::Uncertain)
        .expect("outcome");
    store.mark_started(&id).expect("marking after the outcome");

    assert_eq!(store.is_started(&id), Ok(true));
    assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Uncertain)));
    assert_eq!(names(&temp.store_dir()).len(), 3);
}

#[test]
fn a_mark_on_one_checkpoint_is_not_a_mark_on_another() {
    let temp = TempDir::new("mark-isolated");
    let store = temp.store();
    let marked = store.save("one").expect("save");
    let other = store.save("two").expect("save");

    store.mark_started(&marked).expect("mark");

    assert_eq!(store.is_started(&marked), Ok(true));
    assert_eq!(store.is_started(&other), Ok(false));
}

#[test]
fn an_unknown_id_is_not_found_for_a_mark_and_leaves_no_file() {
    let temp = TempDir::new("mark-unknown");
    let store = temp.store();
    store.save("kept").expect("save");
    let unknown = CheckpointId::new("checkpoint-1-999").expect("id");

    assert_eq!(
        store.mark_started(&unknown),
        Err(CheckpointStoreError::NotFound)
    );
    assert_eq!(
        store.is_started(&unknown),
        Err(CheckpointStoreError::NotFound)
    );
    assert!(!started_file(&temp.store_dir(), &unknown).exists());
}

/// A mark cut short (a crash mid-write on a filesystem without hard links
/// leaves it empty or partial) still counts as started, and marking again
/// acknowledges it: the mark is written before the spawn, so the worst it
/// can cost is an `uncertain` restart, never a checkpoint stuck unreadable
/// (review of 99a3fbd).
#[test]
fn a_mark_cut_short_still_counts_as_started_and_stays() {
    let temp = TempDir::new("mark-partial");
    let store = temp.store();
    for partial in [
        "",
        "s",
        "start",
        "starte",
        "startedX",
        "Started",
        "started\n",
    ] {
        let id = store.save("sealed").expect("save");
        let file = started_file(&temp.store_dir(), &id);
        std::fs::write(&file, partial).expect("seed");

        assert_eq!(store.is_started(&id), Ok(true), "{partial:?}");
        assert_eq!(
            store.mark_started(&id),
            Ok(()),
            "{partial:?}: marking again acknowledges the mark there"
        );
        assert_eq!(std::fs::read_to_string(&file).expect("mark"), partial);
    }
}

#[test]
fn a_mark_survives_a_new_store_over_the_same_directory() {
    let temp = TempDir::new("mark-reopen");
    let id = temp.store().save("sealed").expect("save");
    temp.store().mark_started(&id).expect("mark");

    assert_eq!(temp.store().is_started(&id), Ok(true));
}

#[test]
fn saving_past_the_retention_prunes_the_mark_with_its_checkpoint() {
    let temp = TempDir::new("retain-mark");
    let store = temp.store();
    let first = store.save("first").expect("first");
    store.mark_started(&first).expect("mark");
    let mut kept = Vec::new();
    for n in 0..FsCheckpointStore::RETAINED {
        kept.push(store.save(&format!("text {n}")).expect("save"));
    }

    assert_eq!(store.load(&first), Err(CheckpointStoreError::NotFound));
    assert!(!started_file(&temp.store_dir(), &first).exists());
    assert_eq!(names(&temp.store_dir()).len(), FsCheckpointStore::RETAINED);
}

/// The ids `list` gave, as text.
fn listed(store: &FsCheckpointStore) -> Vec<String> {
    store
        .list()
        .expect("list")
        .iter()
        .map(|id| id.as_str().to_string())
        .collect()
}

#[test]
fn a_store_whose_directory_does_not_exist_yet_lists_nothing() {
    let temp = TempDir::new("list-missing");

    assert_eq!(temp.store().list(), Ok(Vec::new()));
    assert!(!temp.store_dir().exists(), "listing creates nothing");
}

#[test]
fn list_gives_the_newest_first_by_the_numbers_of_the_id() {
    let temp = TempDir::new("list-order");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    // As text, "checkpoint-10-0" sorts before "checkpoint-9-0"; by number
    // it is the newer. A future-dated id counts as the oldest, as prune
    // orders it.
    let future = format!("checkpoint-{}-0", unix_now() + 100_000);
    for stem in [
        "checkpoint-9-0",
        "checkpoint-10-0",
        "checkpoint-10-2",
        "checkpoint-10-1",
        future.as_str(),
    ] {
        seed(&dir, stem, "sealed");
    }

    assert_eq!(
        listed(&temp.store()),
        [
            "checkpoint-10-2",
            "checkpoint-10-1",
            "checkpoint-10-0",
            "checkpoint-9-0",
            future.as_str()
        ]
    );
}

#[test]
fn list_gives_only_regular_checkpoint_files_with_a_valid_id() {
    let temp = TempDir::new("list-filter");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    seed(&dir, "checkpoint-5-0", "sealed");
    // Not checkpoints: the sibling files, a foreign name, an id the store
    // never writes (a sign, a leading zero, a stem no id can be), a
    // directory named as a checkpoint.
    std::fs::write(dir.join("checkpoint-6-0.outcome"), "claimed").expect("outcome");
    std::fs::write(dir.join("checkpoint-6-0.started"), "started").expect("mark");
    std::fs::write(dir.join("notes.txt"), "not ours").expect("foreign");
    std::fs::write(dir.join("checkpoint-+7-0.checkpoint"), "x").expect("sign");
    std::fs::write(dir.join("checkpoint-07-0.checkpoint"), "x").expect("zero");
    std::fs::write(dir.join("a b.checkpoint"), "x").expect("space");
    std::fs::write(dir.join(".checkpoint"), "x").expect("empty stem");
    std::fs::create_dir(dir.join("checkpoint-8-0.checkpoint")).expect("directory");

    assert_eq!(listed(&temp.store()), ["checkpoint-5-0"]);
}

#[cfg(unix)]
#[test]
fn list_skips_a_symlink_and_a_name_that_is_not_utf_8() {
    use std::os::unix::ffi::OsStrExt as _;

    let temp = TempDir::new("list-links");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    seed(&dir, "checkpoint-5-0", "sealed");
    let outside = temp.path().join("elsewhere");
    std::fs::write(&outside, "sealed").expect("target");
    std::os::unix::fs::symlink(&outside, dir.join("checkpoint-6-0.checkpoint")).expect("link");
    let mut raw = b"checkpoint-7-0-".to_vec();
    raw.push(0xff);
    raw.extend_from_slice(b".checkpoint");
    let written = std::fs::write(dir.join(std::ffi::OsStr::from_bytes(&raw)), "x");
    // APFS refuses a name that is not UTF-8 with EILSEQ (92 on macOS), so
    // such a file cannot exist in the store there: only the symlink half of
    // the case is left to prove. Any other failure still fails the test.
    let refused = cfg!(target_os = "macos")
        && written
            .as_ref()
            .is_err_and(|error| error.raw_os_error() == Some(92));
    if !refused {
        written.expect("non-utf-8");
    }

    assert_eq!(listed(&temp.store()), ["checkpoint-5-0"]);
}

#[test]
fn list_changes_nothing_in_the_store() {
    let temp = TempDir::new("list-readonly");
    let store = temp.store();
    let first = store.save("one").expect("save");
    store.save("two").expect("save");
    store.mark_started(&first).expect("mark");
    store
        .record_outcome(&first, SwitchOutcome::Uncertain)
        .expect("outcome");
    let before = names(&temp.store_dir());
    let text = std::fs::read(checkpoint_file(&temp.store_dir(), &first)).expect("text");

    assert_eq!(store.list().expect("list").len(), 2, "a concluded one too");

    assert_eq!(names(&temp.store_dir()), before);
    assert_eq!(
        std::fs::read(checkpoint_file(&temp.store_dir(), &first)).expect("text"),
        text
    );
}

#[test]
fn the_retention_still_prunes_the_oldest_checkpoint_and_list_gives_the_newest_sixteen() {
    let temp = TempDir::new("list-retain");
    let store = temp.store();
    let first = store.save("first").expect("first");
    let mut saved = vec![first.clone()];
    for n in 0..FsCheckpointStore::RETAINED {
        saved.push(store.save(&format!("text {n}")).expect("save"));
    }

    let ids = store.list().expect("list");

    assert_eq!(ids.len(), FsCheckpointStore::RETAINED);
    assert!(!ids.contains(&first), "the oldest was pruned");
    let mut expected: Vec<CheckpointId> = saved.into_iter().skip(1).collect();
    expected.reverse();
    assert_eq!(ids, expected, "newest first");
}

/// Date `path`'s last modification `age` ago.
fn age(path: &Path, age: std::time::Duration) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open")
        .set_modified(std::time::SystemTime::now() - age)
        .expect("age it");
}

/// A save reserves its name with an empty file before the sealed text
/// replaces it: until then, or after a crash in between, the file holds
/// no checkpoint yet and is not a pending switch.
#[test]
fn list_skips_a_zero_length_reservation_and_keeps_a_malformed_text() {
    let temp = TempDir::new("list-reservation");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    seed(&dir, "checkpoint-5-0", "sealed");
    seed(&dir, "checkpoint-6-0", "");
    seed(&dir, "checkpoint-7-0", "not a sealed text");

    assert_eq!(
        listed(&temp.store()),
        ["checkpoint-7-0", "checkpoint-5-0"],
        "the empty reservation is not listed, a malformed text still is"
    );
}

/// A reservation left empty by a crash between the reserve and the
/// replace is reclaimed by a later save once it is older than the grace;
/// a fresh one may belong to a save still sealing it. A non-empty text is
/// never removed, however old and malformed.
#[test]
fn a_stale_zero_length_reservation_is_reclaimed_by_the_next_save() {
    let temp = TempDir::new("reclaim-reservation");
    let dir = temp.store_dir();
    std::fs::create_dir_all(&dir).expect("store dir");
    seed(&dir, "checkpoint-1-0", "");
    seed(&dir, "checkpoint-2-0", "");
    seed(&dir, "checkpoint-3-0", "not a sealed text");
    seed(&dir, "checkpoint-4-0", "");
    let stale = checkpoint_file(&dir, &id("checkpoint-1-0"));
    let fresh = checkpoint_file(&dir, &id("checkpoint-2-0"));
    let malformed = checkpoint_file(&dir, &id("checkpoint-3-0"));
    let foreign = dir.join("notes.checkpoint");
    std::fs::write(&foreign, "").expect("foreign");
    age(&stale, std::time::Duration::from_hours(2));
    age(&malformed, std::time::Duration::from_hours(2));
    age(&foreign, std::time::Duration::from_hours(2));
    // Just inside the grace: kept.
    age(
        &checkpoint_file(&dir, &id("checkpoint-4-0")),
        std::time::Duration::from_mins(50),
    );

    temp.store().save("sealed text").expect("save");

    assert!(!stale.exists(), "a stale empty reservation is reclaimed");
    assert!(fresh.exists(), "a fresh one is left alone");
    assert!(
        checkpoint_file(&dir, &id("checkpoint-4-0")).exists(),
        "one inside the grace is left alone"
    );
    assert!(malformed.exists(), "a non-empty text is never removed");
    assert!(
        foreign.exists(),
        "a name the store does not write is not ours"
    );
}
