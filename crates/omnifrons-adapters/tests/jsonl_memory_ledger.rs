//! `JsonlMemoryLedger` through the public `MemoryLedger` port, on real files
//! under a scratch directory. Plain `std`, no private access.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::jsonl_memory_ledger::{JsonlMemoryLedger, KEEP_ENTRIES, MAX_ENTRIES};
use omnifrons_app::memory_sync::{LedgerEntry, LedgerError, LedgerOutcome, MemoryLedger};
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

fn entry(
    outcome: LedgerOutcome,
    before: Option<&str>,
    after: Option<&str>,
    at: u64,
) -> LedgerEntry {
    LedgerEntry {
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
    assert_eq!(ledger.last_publish(), Ok(None));

    let created = entry(
        LedgerOutcome::Created,
        Some("aaaaaaaa"),
        Some("bbbbbbbb"),
        1_000,
    );
    ledger.append(&created).expect("appends");

    assert_eq!(ledger.last_publish(), Ok(Some(created)));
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
    assert_eq!(ledger.last_publish(), Ok(Some(created)));
    ledger.append(&nothing).expect("appends");
    ledger.append(&failed).expect("appends");
    assert_eq!(ledger.last_publish(), Ok(Some(nothing)));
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

    assert_eq!(reopened.last_publish(), Ok(Some(created)));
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
        assert_eq!(ledger.last_publish(), Err(LedgerError::Corrupt), "{bad}");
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

    assert_eq!(ledger.last_publish(), Err(LedgerError::Corrupt));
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
    assert_eq!(ledger.last_publish(), Ok(Some(newest.clone())));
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
    assert_eq!(ledger.last_publish(), Err(LedgerError::Corrupt));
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
        ledger.last_publish(),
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

    assert_eq!(ledger.last_publish(), Ok(Some(second)));
    assert_eq!(lines(&tmp).len(), 2, "two whole lines");
    let text = std::fs::read_to_string(tmp.ledger_path()).expect("ledger");
    assert!(text.ends_with('\n'));
}

/// Only an unterminated tail is forgiven: a complete bad line is `Corrupt`,
/// and a tail torn in the middle of a multibyte character is forgiven too.
#[test]
fn a_complete_bad_line_is_still_corrupt_beside_a_torn_tail() {
    let tmp = TempDir::new();
    let ledger = JsonlMemoryLedger::open(tmp.ledger_path()).expect("opens");
    std::fs::write(tmp.ledger_path(), b"garbage\n{\"sche").expect("write");
    assert_eq!(ledger.last_publish(), Err(LedgerError::Corrupt));
    std::fs::write(tmp.ledger_path(), b"\xe2\x82").expect("write");
    assert_eq!(ledger.last_publish(), Ok(None));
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
    assert_eq!(ledger.last_publish(), Ok(Some(publish)));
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
