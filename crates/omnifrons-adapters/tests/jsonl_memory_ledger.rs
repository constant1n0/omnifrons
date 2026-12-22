//! `JsonlMemoryLedger` through the public `MemoryLedger` port, on real files
//! under a scratch directory. Plain `std`, no private access.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::jsonl_memory_ledger::{
    JsonlMemoryLedger, KEEP_ENTRIES, MAX_ENTRIES, ledger_target,
};
use omnifrons_app::memory_sync::{
    LedgerEntry, LedgerError, LedgerOutcome, LedgerTarget, MemoryLedger,
};
use omnifrons_domain::memory_sync::ChunkId;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-memory-ledger-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }

    fn ledger_path(&self) -> PathBuf {
        self.0.join("memory-ledger.jsonl")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn chunk(id: &str) -> ChunkId {
    ChunkId::parse(id).expect("a chunk id")
}

/// The target the plain fixtures publish for.
fn target() -> LedgerTarget {
    LedgerTarget {
        project: "omnifrons".to_owned(),
        repository: "ab".repeat(32),
    }
}

fn entry(
    outcome: LedgerOutcome,
    before: Option<&str>,
    after: Option<&str>,
    at: u64,
) -> LedgerEntry {
    entry_for(&target(), outcome, before, after, at)
}

fn entry_for(
    target: &LedgerTarget,
    outcome: LedgerOutcome,
    before: Option<&str>,
    after: Option<&str>,
    at: u64,
) -> LedgerEntry {
    LedgerEntry {
        target: Some(target.clone()),
        command: ["engram", "sync", "--project", "omnifrons"]
            .map(String::from)
            .to_vec(),
        outcome,
        watermark_before: before.map(chunk),
        watermark_after: after.map(chunk),
        at_unix_secs: at,
    }
}

fn lines(tmp: &TempDir) -> Vec<String> {
    std::fs::read_to_string(tmp.ledger_path())
        .expect("ledger")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A fresh ledger has no publish; an appended entry reads back whole, and
/// the file holds one line per entry.
#[test]
fn an_entry_reads_back_as_the_last_publish() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    assert_eq!(ledger.last_publish(&target()), Ok(None));

    let created = entry(
        LedgerOutcome::Created,
        Some("aaaaaaaa"),
        Some("bbbbbbbb"),
        1_000,
    );
    ledger.append(&created).expect("appends");

    assert_eq!(ledger.last_publish(&target()), Ok(Some(created)));
    assert_eq!(lines(&tmp).len(), 1);
}

/// The last publish is the newest entry that did not fail: a later failure
/// does not hide the export that proved the watermark, and a `nothing-new`
/// entry counts.
#[test]
fn the_last_publish_skips_failures() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let created = entry(LedgerOutcome::Created, None, Some("bbbbbbbb"), 1);
    let nothing = entry(
        LedgerOutcome::NothingNew,
        Some("bbbbbbbb"),
        Some("bbbbbbbb"),
        2,
    );
    let failed = entry(LedgerOutcome::Failed, Some("bbbbbbbb"), Some("bbbbbbbb"), 3);

    ledger.append(&created).expect("appends");
    ledger.append(&failed).expect("appends");
    assert_eq!(ledger.last_publish(&target()), Ok(Some(created)));
    ledger.append(&nothing).expect("appends");
    ledger.append(&failed).expect("appends");
    assert_eq!(ledger.last_publish(&target()), Ok(Some(nothing)));
}

/// A reopened ledger sees what an earlier one appended.
#[test]
fn the_ledger_survives_a_reopen() {
    let tmp = TempDir::new();
    let created = entry(LedgerOutcome::Created, None, Some("cccccccc"), 7);
    JsonlMemoryLedger::open(tmp.ledger_path())
        .expect("opens")
        .append(&created)
        .expect("appends");

    let reopened = JsonlMemoryLedger::open(tmp.ledger_path()).expect("reopens");

    assert_eq!(reopened.last_publish(&target()), Ok(Some(created)));
}

/// The file is owner-only, and so is it after a compaction.
#[cfg(unix)]
#[test]
fn the_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let mode = |tmp: &TempDir| {
        std::fs::metadata(tmp.ledger_path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(&tmp), 0o600, "created owner-only");

    let one = entry(LedgerOutcome::NothingNew, None, None, 1);
    for _ in 0..=MAX_ENTRIES {
        ledger.append(&one).expect("appends");
    }
    assert_eq!(lines(&tmp).len(), KEEP_ENTRIES, "compacted");
    assert_eq!(mode(&tmp), 0o600, "still owner-only after the rewrite");
}

/// A line that is not JSON, and a line with an unknown field, is `Corrupt`.
#[test]
fn a_bad_line_is_corrupt() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    ledger
        .append(&entry(LedgerOutcome::Created, None, Some("bbbbbbbb"), 1))
        .expect("appends");

    let good = lines(&tmp).remove(0);
    for bad in [
        "not json".to_owned(),
        good.replace("\"atUnixSecs\"", "\"extra\":1,\"atUnixSecs\""),
        good.replace("\"created\"", "\"unknown-outcome\""),
        good.replace("bbbbbbbb", "NOT-A-ID"),
    ] {
        std::fs::write(tmp.ledger_path(), format!("{good}\n{bad}\n")).expect("write");
        assert_eq!(
            ledger.last_publish(&target()),
            Err(LedgerError::Corrupt),
            "{bad}"
        );
    }
}

/// A line of another schema fails the whole read as `Corrupt`.
#[test]
fn a_foreign_schema_is_corrupt() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    ledger
        .append(&entry(LedgerOutcome::Created, None, Some("bbbbbbbb"), 1))
        .expect("appends");
    let good = lines(&tmp).remove(0);
    assert!(good.contains("\"schema\":1"), "{good}");

    std::fs::write(
        tmp.ledger_path(),
        format!("{}\n", good.replace("\"schema\":1", "\"schema\":2")),
    )
    .expect("write");

    assert_eq!(ledger.last_publish(&target()), Err(LedgerError::Corrupt));
}

/// A line holds the argv, outcome, watermarks and time, and nothing else:
/// no path and no memory content can ride along.
#[test]
fn a_line_holds_only_the_ledger_fields() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    ledger
        .append(&entry(
            LedgerOutcome::Created,
            Some("aaaaaaaa"),
            Some("bbbbbbbb"),
            42,
        ))
        .expect("appends");

    let line: serde_json::Value = serde_json::from_str(&lines(&tmp)[0]).expect("json");

    assert_eq!(
        line,
        serde_json::json!({
            "schema": 1,
            "project": "omnifrons",
            "repository": "ab".repeat(32),
            "command": ["engram", "sync", "--project", "omnifrons"],
            "outcome": "created",
            "watermarkBefore": "aaaaaaaa",
            "watermarkAfter": "bbbbbbbb",
            "atUnixSecs": 42,
        })
    );
}

/// Past `MAX_ENTRIES` the ledger is compacted to the newest `KEEP_ENTRIES`,
/// in order, and the newest publish survives.
#[test]
fn the_ledger_is_bounded_and_keeps_the_newest_entries() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    for at in 0..MAX_ENTRIES as u64 {
        ledger
            .append(&entry(LedgerOutcome::NothingNew, None, None, at))
            .expect("appends");
    }
    assert_eq!(lines(&tmp).len(), MAX_ENTRIES, "at the bound, not past it");

    let newest = entry(LedgerOutcome::Created, None, Some("dddddddd"), 9_999);
    ledger.append(&newest).expect("appends");

    let kept = lines(&tmp);
    assert_eq!(kept.len(), KEEP_ENTRIES, "compacted to the newest half");
    assert_eq!(ledger.last_publish(&target()), Ok(Some(newest.clone())));
    let times: Vec<u64> = kept
        .iter()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).expect("json")["atUnixSecs"]
                .as_u64()
                .expect("time")
        })
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]), "in order");
    assert_eq!(times.last(), Some(&9_999));
    assert!(
        !tmp.0.join("memory-ledger.jsonl.compact").exists(),
        "no staging file is left"
    );

    ledger
        .append(&entry(LedgerOutcome::Failed, None, None, 10_000))
        .expect("appends");
    assert_eq!(lines(&tmp).len(), KEEP_ENTRIES + 1, "growth resumes");
}

/// A ledger with a bad line is never compacted: its evidence stays as it is.
#[test]
fn a_corrupt_ledger_is_not_compacted() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    ledger
        .append(&entry(LedgerOutcome::NothingNew, None, None, 1))
        .expect("appends");
    let good = lines(&tmp).remove(0);
    let mut text = String::from("garbage\n");
    for _ in 0..MAX_ENTRIES {
        text.push_str(&good);
        text.push('\n');
    }
    std::fs::write(tmp.ledger_path(), &text).expect("write");

    ledger
        .append(&entry(LedgerOutcome::NothingNew, None, None, 2))
        .expect("the append itself is durable");

    assert_eq!(lines(&tmp).len(), MAX_ENTRIES + 2, "nothing was dropped");
    assert_eq!(ledger.last_publish(&target()), Err(LedgerError::Corrupt));
}

/// A directory that does not exist cannot hold a ledger.
#[test]
fn opening_in_a_missing_directory_fails() {
    let tmp = TempDir::new();
    assert_eq!(
        JsonlMemoryLedger::open(tmp.0.join("no-such-dir").join("ledger.jsonl")).err(),
        Some(LedgerError::WriteFailed)
    );
}

/// A crash mid-write leaves a final fragment with no newline: it is ignored
/// on read, and the next append drops it so the new entry is its own line.
#[test]
fn a_torn_last_line_is_ignored_and_the_next_append_stands_alone() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let first = entry(LedgerOutcome::Created, None, Some("aaaaaaaa"), 1);
    ledger.append(&first).expect("appends");
    let mut bytes = std::fs::read(tmp.ledger_path()).expect("ledger");
    bytes.extend_from_slice(b"{\"schema\":1,\"command\":[\"engr");
    std::fs::write(tmp.ledger_path(), &bytes).expect("tear");

    assert_eq!(
        ledger.last_publish(&target()),
        Ok(Some(first)),
        "the fragment is ignored"
    );

    let second = entry(
        LedgerOutcome::Created,
        Some("aaaaaaaa"),
        Some("bbbbbbbb"),
        2,
    );
    ledger.append(&second).expect("appends after the tear");

    assert_eq!(ledger.last_publish(&target()), Ok(Some(second)));
    assert_eq!(lines(&tmp).len(), 2, "two whole lines");
    let text = std::fs::read_to_string(tmp.ledger_path()).expect("ledger");
    assert!(text.ends_with('\n'));
    assert_eq!(
        std::fs::read(dropped_path(&tmp)).expect("the dropped tail"),
        b"{\"schema\":1,\"command\":[\"engr\n",
        "a torn append is kept too"
    );
}

/// An unterminated tail longer than any entry (a damaged ledger, not a torn
/// append) is still no entry: reading ignores it, and the next append drops
/// it like any torn line instead of failing every append from then on.
#[test]
fn an_unterminated_tail_longer_than_any_entry_never_blocks_the_next_append() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let first = entry(LedgerOutcome::Created, None, Some("aaaaaaaa"), 1);
    ledger.append(&first).expect("appends");
    let mut bytes = std::fs::read(tmp.ledger_path()).expect("ledger");
    bytes.extend(std::iter::repeat_n(b'x', 200 * 1024));
    std::fs::write(tmp.ledger_path(), &bytes).expect("damage");
    assert_eq!(ledger.last_publish(&target()), Ok(Some(first.clone())));

    let second = entry(
        LedgerOutcome::Created,
        Some("aaaaaaaa"),
        Some("bbbbbbbb"),
        2,
    );
    ledger
        .append(&second)
        .expect("appends past the long fragment");

    assert_eq!(ledger.last_publish(&target()), Ok(Some(second)));
    let text = std::fs::read_to_string(tmp.ledger_path()).expect("ledger");
    assert!(!text.contains("xxxx"), "the fragment is gone");
    assert!(text.ends_with('\n'));
    assert_eq!(lines(&tmp).len(), 2, "the first entry and the new one");
    // Dropped, never lost silently: the fragment is kept beside the ledger.
    let mut kept = vec![b'x'; 200 * 1024];
    kept.push(b'\n');
    assert_eq!(
        std::fs::read(dropped_path(&tmp)).expect("the dropped tail"),
        kept
    );
}

/// Keeping the dropped tail is best effort: when `<ledger>.dropped` cannot
/// be written (here a folder holds its name), the tail is still dropped and
/// the append still succeeds, so a ledger never wedges on its own damage.
#[test]
fn a_dropped_tail_that_cannot_be_kept_never_blocks_the_append() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let first = entry(LedgerOutcome::Created, None, Some("aaaaaaaa"), 1);
    ledger.append(&first).expect("appends");
    let mut bytes = std::fs::read(tmp.ledger_path()).expect("ledger");
    bytes.extend_from_slice(b"{\"torn");
    std::fs::write(tmp.ledger_path(), &bytes).expect("tear");
    std::fs::create_dir_all(dropped_path(&tmp)).expect("a folder in the way");

    let second = entry(
        LedgerOutcome::Created,
        Some("aaaaaaaa"),
        Some("bbbbbbbb"),
        2,
    );
    ledger
        .append(&second)
        .expect("appends although the tail cannot be kept");

    assert_eq!(ledger.last_publish(&target()), Ok(Some(second)));
    assert_eq!(lines(&tmp).len(), 2);
}

/// Where an append keeps the unterminated tail it dropped.
fn dropped_path(tmp: &TempDir) -> PathBuf {
    let mut name = tmp.ledger_path().into_os_string();
    name.push(".dropped");
    PathBuf::from(name)
}

/// A ledger that is nothing but a long unterminated fragment holds no
/// entry: the next append leaves only its own line.
#[test]
fn a_ledger_that_is_only_a_long_fragment_is_replaced_by_the_next_append() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    std::fs::write(tmp.ledger_path(), vec![b'x'; 200 * 1024]).expect("damage");
    assert_eq!(ledger.last_publish(&target()), Ok(None));

    let only = entry(LedgerOutcome::NothingNew, None, Some("aaaaaaaa"), 3);
    ledger.append(&only).expect("appends");

    assert_eq!(ledger.last_publish(&target()), Ok(Some(only)));
    assert_eq!(lines(&tmp).len(), 1);
}

/// Only an unterminated tail is forgiven: a complete bad line is `Corrupt`,
/// and a tail torn in the middle of a multibyte character is forgiven too.
#[test]
fn a_complete_bad_line_is_still_corrupt_beside_a_torn_tail() {
    let tmp = TempDir::new();
    let ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    std::fs::write(tmp.ledger_path(), b"garbage\n{\"sche").expect("write");
    assert_eq!(ledger.last_publish(&target()), Err(LedgerError::Corrupt));
    std::fs::write(tmp.ledger_path(), b"\xe2\x82").expect("write");
    assert_eq!(ledger.last_publish(&target()), Ok(None));
}

/// Compaction keeps the newest entry that did not fail, even when more
/// than `KEEP_ENTRIES` failures follow it.
#[test]
fn compaction_keeps_the_last_publish_behind_a_run_of_failures() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let publish = entry(LedgerOutcome::Created, None, Some("cccccccc"), 1);
    ledger.append(&publish).expect("appends");
    for at in 2..=(MAX_ENTRIES as u64 + 1) {
        ledger
            .append(&entry(LedgerOutcome::Failed, None, None, at))
            .expect("appends");
    }
    assert_eq!(
        lines(&tmp).len(),
        KEEP_ENTRIES + 1,
        "compacted, plus the publish"
    );
    assert_eq!(ledger.last_publish(&target()), Ok(Some(publish)));
}

/// A receive is recorded, but it is never publish evidence (#memory-receive):
/// the last publish is the newest export of the target, even after a later
/// receive, and compaction keeps that export behind a run of receives.
#[test]
fn a_receive_is_never_read_as_a_publish() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let publish = entry(LedgerOutcome::Created, None, Some("cccccccc"), 1);
    ledger.append(&publish).expect("appends");
    let received = entry(
        LedgerOutcome::Imported,
        Some("cccccccc"),
        Some("dddddddd"),
        2,
    );
    ledger.append(&received).expect("appends");
    let nothing = entry(
        LedgerOutcome::NothingToImport,
        Some("dddddddd"),
        Some("dddddddd"),
        3,
    );
    ledger.append(&nothing).expect("appends");
    assert_eq!(ledger.last_publish(&target()), Ok(Some(publish.clone())));
    for at in 4..=(MAX_ENTRIES as u64 + 2) {
        ledger
            .append(&entry(LedgerOutcome::Imported, None, Some("dddddddd"), at))
            .expect("appends");
    }
    assert_eq!(
        lines(&tmp).len(),
        KEEP_ENTRIES + 2,
        "compacted once: the kept export, the newest half and one append"
    );
    assert_eq!(
        ledger.last_publish(&target()),
        Ok(Some(publish)),
        "compaction kept the export"
    );
}

/// A pre-existing ledger and a stale staging file both end up owner-only.
#[cfg(unix)]
#[test]
fn a_looser_existing_ledger_or_staging_file_becomes_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = TempDir::new();
    let mode = |path: &std::path::Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    let staging = tmp.0.join("memory-ledger.jsonl.compact");
    std::fs::write(tmp.ledger_path(), b"").expect("ledger");
    std::fs::write(&staging, b"stale\n").expect("stale staging");
    for path in [tmp.ledger_path(), staging.clone()] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    }

    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    assert_eq!(mode(&tmp.ledger_path()), 0o600, "fixed on open");

    std::fs::set_permissions(tmp.ledger_path(), std::fs::Permissions::from_mode(0o644))
        .expect("chmod");
    let one = entry(LedgerOutcome::NothingNew, None, None, 1);
    for _ in 0..=MAX_ENTRIES {
        ledger.append(&one).expect("appends");
    }
    assert_eq!(lines(&tmp).len(), KEEP_ENTRIES, "compacted");
    assert_eq!(
        mode(&tmp.ledger_path()),
        0o600,
        "owner-only after the rewrite"
    );
    assert!(!staging.exists(), "the stale staging file is gone");
}

/// A target in another project of the same repository.
fn other_project(of: &LedgerTarget) -> LedgerTarget {
    LedgerTarget {
        project: "other".to_owned(),
        repository: of.repository.clone(),
    }
}

/// The publish of one target is not evidence of another (RSP-001 S5): the
/// project and the repository both have to match, and publishing A again
/// after B still counts for A.
#[test]
fn the_last_publish_is_the_newest_of_the_asked_target() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let a = target();
    let b = other_project(&a);
    let elsewhere = LedgerTarget {
        project: a.project.clone(),
        repository: "cd".repeat(32),
    };
    let first = entry_for(&a, LedgerOutcome::Created, None, Some("aaaaaaaa"), 1);
    ledger.append(&first).expect("appends");

    assert_eq!(ledger.last_publish(&b), Ok(None), "another project");
    assert_eq!(
        ledger.last_publish(&elsewhere),
        Ok(None),
        "another repository"
    );
    assert_eq!(ledger.last_publish(&a), Ok(Some(first.clone())));

    let second = entry_for(&b, LedgerOutcome::Created, None, Some("bbbbbbbb"), 2);
    ledger.append(&second).expect("appends");
    ledger
        .append(&entry_for(&b, LedgerOutcome::Failed, None, None, 3))
        .expect("appends");
    assert_eq!(ledger.last_publish(&b), Ok(Some(second)));
    assert_eq!(ledger.last_publish(&a), Ok(Some(first)), "A counts again");
}

/// A line that records no target matches none, and an entry without one is
/// not appended.
#[test]
fn a_line_without_a_target_matches_no_target() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let line = r#"{"schema":1,"command":["engram","sync"],"outcome":"created","watermarkBefore":null,"watermarkAfter":"bbbbbbbb","atUnixSecs":1}"#;
    std::fs::write(tmp.ledger_path(), format!("{line}\n")).expect("write");
    assert_eq!(ledger.last_publish(&target()), Ok(None));

    let mut untargeted = entry(LedgerOutcome::Created, None, Some("bbbbbbbb"), 2);
    untargeted.target = None;
    assert_eq!(ledger.append(&untargeted), Err(LedgerError::WriteFailed));
    assert_eq!(lines(&tmp).len(), 1, "nothing was appended");
}

/// The fingerprint tells repositories apart, is stable, and the ledger
/// file never holds the path.
#[test]
fn the_ledger_target_fingerprints_the_repository_and_holds_no_path() {
    let tmp = TempDir::new();
    let one = tmp.0.join("repo-one");
    let two = tmp.0.join("repo-two");
    std::fs::create_dir_all(&one).expect("one");
    std::fs::create_dir_all(&two).expect("two");

    let first = ledger_target(&one, "omnifrons");
    assert_eq!(first, ledger_target(&one, "omnifrons"), "stable");
    assert_eq!(first.repository.len(), 64);
    assert!(first.repository.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(
        first,
        ledger_target(&two, "omnifrons"),
        "another repository"
    );
    assert_ne!(first, ledger_target(&one, "other"), "another project");
    assert_eq!(
        first,
        ledger_target(&one.join("..").join("repo-one"), "omnifrons"),
        "the canonical path, not its spelling"
    );

    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    ledger
        .append(&entry_for(
            &first,
            LedgerOutcome::Created,
            None,
            Some("aaaaaaaa"),
            1,
        ))
        .expect("appends");
    let text = std::fs::read_to_string(tmp.ledger_path()).expect("ledger");
    let root = tmp.0.to_str().expect("utf-8");
    assert!(!text.contains(root), "no path in the ledger: {text}");
    assert!(!text.contains("repo-one"), "{text}");
}

/// Compaction keeps the newest non-failed entry of every target, so a busy
/// target never evicts another's proof.
#[test]
fn compaction_keeps_each_targets_last_publish() {
    let tmp = TempDir::new();
    let mut ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    let a = target();
    let b = other_project(&a);
    let proof_a = entry_for(&a, LedgerOutcome::Created, None, Some("aaaaaaaa"), 1);
    let proof_b = entry_for(&b, LedgerOutcome::Created, None, Some("bbbbbbbb"), 2);
    ledger.append(&proof_a).expect("appends");
    ledger.append(&proof_b).expect("appends");
    // B keeps publishing; A is not heard of again.
    for at in 3..=(MAX_ENTRIES as u64 + 2) {
        ledger
            .append(&entry_for(
                &b,
                LedgerOutcome::NothingNew,
                None,
                Some("bbbbbbbb"),
                at,
            ))
            .expect("appends");
    }
    assert_eq!(ledger.last_publish(&a), Ok(Some(proof_a)), "A survives");
    assert_eq!(
        ledger
            .last_publish(&b)
            .expect("reads")
            .expect("some")
            .at_unix_secs,
        MAX_ENTRIES as u64 + 2
    );
    assert!(lines(&tmp).len() <= KEEP_ENTRIES + 2, "still bounded");
}
