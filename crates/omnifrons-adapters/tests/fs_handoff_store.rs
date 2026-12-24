//! `FsHandoffStore` (S5, S10, T3): records replaced atomically and kept
//! per role, a terminal state written once (first-wins, even racing),
//! consent kept as a digest, owner-only files, and retention that never
//! prunes a handoff that has not ended.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::FsHandoffStore;
use omnifrons_app::handoff::store::{ConsentKey, HandoffStore, HandoffStoreError, Role, Terminal};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::ids::HandoffId;

/// A drop-guard temp directory, outside the worktree.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-handoff-store-{}-{label}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }

    fn store(&self) -> FsHandoffStore {
        FsHandoffStore::under(&self.0)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn id(n: u64) -> HandoffId {
    HandoffId::new(1_796_121_000 + n, [7; 8]).expect("id")
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_record_is_replaced_whole_and_kept_apart_per_role() {
    let temp = TempDir::new("records");
    let store = temp.store();
    assert_eq!(
        store.load(Role::Sender, &id(1)),
        Err(HandoffStoreError::NotFound)
    );
    assert_eq!(store.list(Role::Sender), Ok(Vec::new()));

    store.save(Role::Sender, &id(2), "first").expect("save");
    store.save(Role::Sender, &id(1), "other").expect("save");
    store.save(Role::Sender, &id(2), "second").expect("replace");
    store
        .save(Role::Receiver, &id(2), "received")
        .expect("save");

    assert_eq!(store.load(Role::Sender, &id(2)).as_deref(), Ok("second"));
    assert_eq!(
        store.load(Role::Receiver, &id(2)).as_deref(),
        Ok("received")
    );
    assert_eq!(store.list(Role::Sender), Ok(vec![id(1), id(2)]));
    assert_eq!(store.list(Role::Receiver), Ok(vec![id(2)]));
    // No temporary file is left behind.
    let sent = store.dir().join("sent");
    assert_eq!(
        names(&sent),
        [format!("{}.record", id(1)), format!("{}.record", id(2))]
    );
}

#[test]
fn a_terminal_state_is_written_once_and_needs_a_record() {
    let temp = TempDir::new("terminal");
    let store = temp.store();
    assert_eq!(
        store.record_terminal(Role::Sender, &id(1), Terminal::Aborted),
        Err(HandoffStoreError::NotFound)
    );
    store.save(Role::Sender, &id(1), "record").expect("save");
    assert_eq!(store.terminal(Role::Sender, &id(1)), Ok(None));

    store
        .record_terminal(Role::Sender, &id(1), Terminal::Aborted)
        .expect("record");
    store
        .record_terminal(Role::Sender, &id(1), Terminal::Aborted)
        .expect("acknowledged");
    assert_eq!(
        store.record_terminal(Role::Sender, &id(1), Terminal::Claimed),
        Err(HandoffStoreError::Concluded(Terminal::Aborted))
    );
    assert_eq!(
        store.terminal(Role::Sender, &id(1)),
        Ok(Some(Terminal::Aborted))
    );
    // The receiver's record of the same id has its own state.
    store.save(Role::Receiver, &id(1), "record").expect("save");
    assert_eq!(store.terminal(Role::Receiver, &id(1)), Ok(None));
}

#[test]
fn racing_terminal_states_record_exactly_one() {
    for round in 0..16 {
        let temp = TempDir::new("race");
        let store = temp.store();
        store
            .save(Role::Receiver, &id(round), "record")
            .expect("save");
        let outcomes: Vec<Result<(), HandoffStoreError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = [Terminal::Claimed, Terminal::Aborted]
                .into_iter()
                .map(|terminal| {
                    let store = store.clone();
                    scope.spawn(move || store.record_terminal(Role::Receiver, &id(round), terminal))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("thread"))
                .collect()
        });
        let won = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
        assert_eq!(won, 1, "{outcomes:?}");
        let recorded = store.terminal(Role::Receiver, &id(round)).expect("read");
        let loser = outcomes.iter().find_map(|outcome| outcome.err());
        assert!(
            matches!((recorded, loser), (Some(r), Some(HandoffStoreError::Concluded(c))) if r == c),
            "{recorded:?} {loser:?}"
        );
    }
}

#[test]
fn consent_is_kept_as_a_digest_and_replaced() {
    let temp = TempDir::new("consent");
    let store = temp.store();
    let key = ConsentKey::from_digest(&Sha256Digest([1; 32]));
    assert_eq!(store.consent(&key), Ok(None));
    store
        .save_consent(&key, &Sha256Digest([2; 32]))
        .expect("grant");
    store
        .save_consent(&key, &Sha256Digest([3; 32]))
        .expect("replace");
    assert_eq!(store.consent(&key), Ok(Some(Sha256Digest([3; 32]))));
    let file = store
        .dir()
        .join("consent")
        .join(format!("{}.consent", key.as_str()));
    assert_eq!(
        std::fs::read_to_string(file).expect("file"),
        Sha256Digest([3; 32]).to_hex()
    );
}

/// A consent file is read only up to a digest's length: one larger than
/// that is not a digest, and is answered as malformed without being read
/// whole.
#[test]
fn an_oversized_consent_file_is_malformed() {
    let temp = TempDir::new("consent-oversized");
    let store = temp.store();
    let key = ConsentKey::from_digest(&Sha256Digest([1; 32]));
    store
        .save_consent(&key, &Sha256Digest([2; 32]))
        .expect("grant");
    let file = store
        .dir()
        .join("consent")
        .join(format!("{}.consent", key.as_str()));
    let mut oversized = Sha256Digest([2; 32]).to_hex().into_bytes();
    oversized.resize(1024 * 1024, b'a');
    std::fs::write(&file, &oversized).expect("write an oversized consent file");
    assert_eq!(store.consent(&key), Err(HandoffStoreError::Malformed));
}

/// What `consent` answers for a consent file holding exactly `bytes`.
fn consent_of_file(name: &str, bytes: &[u8]) -> Result<Option<Sha256Digest>, HandoffStoreError> {
    let temp = TempDir::new(name);
    let store = temp.store();
    let key = ConsentKey::from_digest(&Sha256Digest([1; 32]));
    store
        .save_consent(&key, &Sha256Digest([2; 32]))
        .expect("grant");
    let file = store
        .dir()
        .join("consent")
        .join(format!("{}.consent", key.as_str()));
    std::fs::write(&file, bytes).expect("write the consent file");
    store.consent(&key)
}

/// The boundaries of the bounded read: exactly a digest is granted; one
/// byte more (a trailing newline makes 65 bytes), a short file and
/// non-UTF-8 bytes are all `Malformed`, never `Unavailable`.
#[test]
fn a_consent_file_is_exactly_a_digest_or_malformed() {
    let digest = Sha256Digest([2; 32]);
    let hex = digest.to_hex();
    assert_eq!(
        consent_of_file("consent-exact", hex.as_bytes()),
        Ok(Some(digest))
    );
    let mut with_newline = hex.clone().into_bytes();
    with_newline.push(b'\n');
    assert_eq!(with_newline.len(), 65);
    assert_eq!(
        consent_of_file("consent-newline", &with_newline),
        Err(HandoffStoreError::Malformed)
    );
    assert_eq!(
        consent_of_file("consent-short", &hex.as_bytes()[..63]),
        Err(HandoffStoreError::Malformed)
    );
    assert_eq!(
        consent_of_file("consent-empty", b""),
        Err(HandoffStoreError::Malformed)
    );
    let mut not_utf8 = hex.into_bytes();
    not_utf8[10] = 0xFF;
    assert_eq!(
        consent_of_file("consent-not-utf8", &not_utf8),
        Err(HandoffStoreError::Malformed)
    );
}

#[test]
fn retention_prunes_only_ended_handoffs_oldest_first() {
    let temp = TempDir::new("retention");
    let store = temp.store();
    let open = id(0);
    store
        .save(Role::Sender, &open, "pending publish")
        .expect("save");
    let ended = FsHandoffStore::RETAINED as u64 + 2;
    for n in 1..=ended {
        store.save(Role::Sender, &id(n), "ended").expect("save");
        store
            .record_terminal(Role::Sender, &id(n), Terminal::Aborted)
            .expect("end");
    }
    let listed = store.list(Role::Sender).expect("list");
    assert_eq!(listed.len(), FsHandoffStore::RETAINED + 1);
    assert_eq!(listed[0], open, "an open handoff is never pruned");
    assert_eq!(listed[1], id(3), "the two oldest ended ones are gone");
    assert_eq!(
        store.load(Role::Sender, &id(1)),
        Err(HandoffStoreError::NotFound)
    );
    assert_eq!(
        store.terminal(Role::Sender, &id(2)),
        Err(HandoffStoreError::NotFound)
    );
}

#[test]
fn retention_never_prunes_the_handoff_that_just_ended() {
    let temp = TempDir::new("retention-spares-the-ended");
    let store = temp.store();
    let retained = FsHandoffStore::RETAINED as u64;
    // A full set of ended handoffs whose ids are all newer than `old`.
    for n in 100..100 + retained {
        store.save(Role::Receiver, &id(n), "ended").expect("save");
        store
            .record_terminal(Role::Receiver, &id(n), Terminal::Aborted)
            .expect("end");
    }
    let old = id(1);
    store.save(Role::Receiver, &old, "claimed").expect("save");
    assert_eq!(
        store.terminal(Role::Receiver, &old),
        Ok(None),
        "still open before it ends"
    );

    store
        .record_terminal(Role::Receiver, &old, Terminal::Claimed)
        .expect("end");

    assert_eq!(store.load(Role::Receiver, &old), Ok("claimed".to_owned()));
    assert_eq!(
        store.terminal(Role::Receiver, &old),
        Ok(Some(Terminal::Claimed)),
        "its terminal marker survives"
    );
    let listed = store.list(Role::Receiver).expect("list");
    assert_eq!(
        listed.len(),
        FsHandoffStore::RETAINED,
        "the cap still holds"
    );
    assert_eq!(listed[0], old);
    assert_eq!(
        store.load(Role::Receiver, &id(100)),
        Err(HandoffStoreError::NotFound),
        "the oldest other ended handoff is the one pruned"
    );
    assert_eq!(
        store.terminal(Role::Receiver, &id(101)),
        Ok(Some(Terminal::Aborted))
    );
}

#[cfg(unix)]
#[test]
fn every_directory_and_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    if nix::unistd::Uid::effective().is_root() {
        return; // root reads everything whatever the bits say
    }
    let temp = TempDir::new("modes");
    let store = temp.store();
    store.save(Role::Sender, &id(1), "record").expect("save");
    store
        .record_terminal(Role::Sender, &id(1), Terminal::Aborted)
        .expect("end");
    let key = ConsentKey::from_digest(&Sha256Digest([1; 32]));
    store
        .save_consent(&key, &Sha256Digest([2; 32]))
        .expect("grant");
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    for dir in ["sent", "consent"] {
        assert_eq!(mode(&store.dir().join(dir)), 0o700, "{dir}");
    }
    for file in [
        store.dir().join("sent").join(format!("{}.record", id(1))),
        store.dir().join("sent").join(format!("{}.terminal", id(1))),
        store
            .dir()
            .join("consent")
            .join(format!("{}.consent", key.as_str())),
    ] {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
}

#[test]
fn discarding_moves_the_record_then_its_marker_into_discarded() {
    let temp = TempDir::new("discard");
    let store = temp.store();
    store
        .save(Role::Receiver, &id(1), "unreadable")
        .expect("save");
    store
        .record_terminal(Role::Receiver, &id(1), Terminal::Claimed)
        .expect("claim");
    store.save(Role::Receiver, &id(2), "kept").expect("save");

    assert_eq!(store.discard(Role::Receiver, &id(1)), Ok(()));

    assert_eq!(store.list(Role::Receiver), Ok(vec![id(2)]));
    assert_eq!(
        store.load(Role::Receiver, &id(1)),
        Err(HandoffStoreError::NotFound)
    );
    assert_eq!(store.load(Role::Receiver, &id(2)).as_deref(), Ok("kept"));
    let received = store.dir().join("received");
    assert_eq!(
        names(&received),
        vec![format!("{}.record", id(2)), "discarded".to_owned()]
    );
    let discarded = received.join("discarded");
    let moved = names(&discarded);
    assert_eq!(moved.len(), 2, "{moved:?}");
    let record = moved
        .iter()
        .find(|name| name.starts_with(&id(1).to_string()) && name.ends_with(".record"))
        .expect("the record moved");
    let marker = moved
        .iter()
        .find(|name| name.starts_with(&id(1).to_string()) && name.ends_with(".terminal"))
        .expect("the marker moved");
    assert_eq!(
        std::fs::read_to_string(discarded.join(record)).expect("record"),
        "unreadable"
    );
    assert_eq!(
        std::fs::read_to_string(discarded.join(marker)).expect("marker"),
        "claimed"
    );
    let stem = |name: &str| name.rsplit_once('.').map(|(stem, _)| stem.to_owned());
    assert_eq!(stem(record), stem(marker), "one discard shares its suffix");
}

#[test]
fn a_second_discard_of_the_same_id_overwrites_nothing() {
    let temp = TempDir::new("discard-twice");
    let store = temp.store();
    for text in ["first", "second"] {
        store.save(Role::Receiver, &id(1), text).expect("save");
        store
            .record_terminal(Role::Receiver, &id(1), Terminal::Claimed)
            .expect("claim");
        store.discard(Role::Receiver, &id(1)).expect("discard");
    }
    let discarded = store.dir().join("received").join("discarded");
    let moved = names(&discarded);
    assert_eq!(moved.len(), 4, "{moved:?}");
    let mut texts: Vec<String> = moved
        .iter()
        .map(|name| std::fs::read_to_string(discarded.join(name)).expect("file"))
        .collect();
    texts.sort();
    assert_eq!(texts, vec!["claimed", "claimed", "first", "second"]);
    assert_eq!(store.list(Role::Receiver), Ok(Vec::new()));
}

#[test]
fn discarding_tolerates_a_missing_marker_a_missing_record_and_nothing() {
    let temp = TempDir::new("discard-missing");
    let store = temp.store();
    assert_eq!(store.discard(Role::Receiver, &id(9)), Ok(()), "nothing");

    store
        .save(Role::Receiver, &id(1), "no marker")
        .expect("save");
    assert_eq!(store.discard(Role::Receiver, &id(1)), Ok(()));
    assert_eq!(store.list(Role::Receiver), Ok(Vec::new()));

    store.save(Role::Receiver, &id(2), "gone").expect("save");
    store
        .record_terminal(Role::Receiver, &id(2), Terminal::Claimed)
        .expect("claim");
    std::fs::remove_file(
        store
            .dir()
            .join("received")
            .join(format!("{}.record", id(2))),
    )
    .expect("remove the record");
    assert_eq!(store.discard(Role::Receiver, &id(2)), Ok(()));
    let discarded = store.dir().join("received").join("discarded");
    let moved = names(&discarded);
    assert_eq!(moved.len(), 2, "{moved:?}");
    assert!(moved.iter().any(|name| name.ends_with(".terminal")));
    assert_eq!(
        names(&store.dir().join("received")),
        vec!["discarded".to_owned()]
    );
}

#[test]
fn retention_and_listing_leave_the_discarded_folder_alone() {
    let temp = TempDir::new("discard-retention");
    let store = temp.store();
    store
        .save(Role::Receiver, &id(1), "set aside")
        .expect("save");
    store
        .record_terminal(Role::Receiver, &id(1), Terminal::Claimed)
        .expect("claim");
    store.discard(Role::Receiver, &id(1)).expect("discard");
    let discarded = store.dir().join("received").join("discarded");
    let before = names(&discarded);
    assert_eq!(before.len(), 2);

    let ended = FsHandoffStore::RETAINED as u64 + 3;
    for n in 10..10 + ended {
        store.save(Role::Receiver, &id(n), "ended").expect("save");
        store
            .record_terminal(Role::Receiver, &id(n), Terminal::Aborted)
            .expect("end");
    }
    assert_eq!(
        store.list(Role::Receiver).expect("list").len(),
        FsHandoffStore::RETAINED
    );
    assert_eq!(names(&discarded), before, "prune never enters discarded/");
}

#[cfg(unix)]
#[test]
fn the_discarded_folder_and_its_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    if nix::unistd::Uid::effective().is_root() {
        return; // root reads everything whatever the bits say
    }
    let temp = TempDir::new("discard-modes");
    let store = temp.store();
    store.save(Role::Receiver, &id(1), "record").expect("save");
    store
        .record_terminal(Role::Receiver, &id(1), Terminal::Claimed)
        .expect("claim");
    store.discard(Role::Receiver, &id(1)).expect("discard");
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    let discarded = store.dir().join("received").join("discarded");
    assert_eq!(mode(&discarded), 0o700);
    for name in names(&discarded) {
        assert_eq!(mode(&discarded.join(&name)), 0o600, "{name}");
    }
}

#[test]
fn a_record_that_is_not_utf8_is_malformed_not_unavailable() {
    let temp = TempDir::new("malformed-record");
    let store = temp.store();
    store.save(Role::Receiver, &id(1), "fine").expect("save");
    let file = store
        .dir()
        .join("received")
        .join(format!("{}.record", id(1)));
    std::fs::write(&file, [0xff, 0xfe, 0x00, 0x80]).expect("corrupt the record");
    assert_eq!(
        store.load(Role::Receiver, &id(1)),
        Err(HandoffStoreError::Malformed)
    );
    assert_eq!(
        store.load(Role::Receiver, &id(2)),
        Err(HandoffStoreError::NotFound),
        "a missing record is still not found"
    );
}

#[test]
fn a_marker_that_names_no_state_is_malformed_not_unavailable() {
    let temp = TempDir::new("malformed-marker");
    let store = temp.store();
    store.save(Role::Receiver, &id(1), "record").expect("save");
    let marker = store
        .dir()
        .join("received")
        .join(format!("{}.terminal", id(1)));
    std::fs::write(&marker, "garbage").expect("write a garbage marker");
    assert_eq!(
        store.terminal(Role::Receiver, &id(1)),
        Err(HandoffStoreError::Malformed)
    );
    std::fs::write(&marker, [0xff, 0xfe]).expect("write a non-UTF-8 marker");
    assert_eq!(
        store.terminal(Role::Receiver, &id(1)),
        Err(HandoffStoreError::Malformed)
    );
    // What a crash halfway through writing `claimed` leaves on a file
    // system without hard links.
    std::fs::write(&marker, "clai").expect("write a truncated marker");
    assert_eq!(
        store.terminal(Role::Receiver, &id(1)),
        Err(HandoffStoreError::Malformed)
    );
}

/// A marker that cannot be hard-linked (here a directory, which no
/// platform links) must stop the discard before anything moves: the
/// record link made first is removed again.
#[cfg(unix)]
#[test]
fn when_the_marker_cannot_be_linked_nothing_moves() {
    let temp = TempDir::new("discard-link-fails");
    let store = temp.store();
    store
        .save(Role::Receiver, &id(1), "unreadable")
        .expect("save");
    let received = store.dir().join("received");
    let marker = received.join(format!("{}.terminal", id(1)));
    std::fs::create_dir(&marker).expect("a marker that cannot be linked");

    assert_eq!(
        store.discard(Role::Receiver, &id(1)),
        Err(HandoffStoreError::Unavailable)
    );

    assert_eq!(
        store.load(Role::Receiver, &id(1)).as_deref(),
        Ok("unreadable"),
        "the record stays where it was"
    );
    assert_eq!(store.list(Role::Receiver), Ok(vec![id(1)]));
    assert!(marker.is_dir(), "the marker stays where it was");
    let discarded = received.join("discarded");
    assert_eq!(
        names(&discarded),
        Vec::<String>::new(),
        "no record link is left in discarded/"
    );
}
