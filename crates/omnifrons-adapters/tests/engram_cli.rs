//! `EngramCli` through the public `MemorySyncPort`, against the
//! `fake-engram` binary (`omnifrons-test-fakes`), which reproduces the output
//! shape of Engram 3.7.2 read from its source. The fake keeps its mode and
//! its call log under `$ENGRAM_DATA_DIR/fake/`, as the real binary keeps its
//! store under that directory. Plain `std`, no private access.
//!
//! One test, `smoke_against_the_real_engram`, is `#[ignore]`d: it needs the
//! real binary.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use omnifrons_adapters::EngramCli;
use omnifrons_app::memory_sync::{ExportOutcome, ImportOutcome, MemorySyncError, MemorySyncPort};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::memory_sync::{ChunkId, EngramVersion, ManifestState, SyncStatusCounts};
use serde_json::Value;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-engram-cli-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn digest_of(path: &Path) -> Sha256Digest {
    use sha2::{Digest, Sha256};
    Sha256Digest(Sha256::digest(std::fs::read(path).expect("the binary")).into())
}

fn pair(key: &str, value: impl Into<OsString>) -> (OsString, OsString) {
    (OsString::from(key), value.into())
}

/// A copy of the fake as the approved `engram`, a data directory, a home and
/// a memory repository, all under one scratch directory.
struct Harness {
    tmp: TempDir,
    binary: PathBuf,
    approved: Sha256Digest,
}

impl Harness {
    fn new() -> Self {
        let tmp = TempDir::new();
        let binary = tmp.0.join("engram");
        std::fs::copy(omnifrons_test_fakes::fake_engram(), &binary).expect("copy of the fake");
        let approved = digest_of(&binary);
        std::fs::create_dir_all(tmp.0.join("home")).expect("home");
        std::fs::create_dir_all(tmp.0.join("data")).expect("data");
        std::fs::create_dir_all(tmp.0.join("repo")).expect("repo");
        Self {
            tmp,
            binary,
            approved,
        }
    }

    fn repo(&self) -> PathBuf {
        self.tmp.0.join("repo")
    }

    fn fake(&self) -> PathBuf {
        self.tmp.0.join("data").join("fake")
    }

    /// The process environment of the test, as the shell would hand it over:
    /// what Engram needs, and what must never reach it.
    fn source(&self) -> Vec<(OsString, OsString)> {
        vec![
            pair("HOME", self.tmp.0.join("home")),
            pair("ENGRAM_DATA_DIR", self.tmp.0.join("data")),
            pair("PATH", "/usr/bin"),
            pair("ENGRAM_CLOUD_TOKEN", "cloud-token"),
            pair("ENGRAM_CLOUD_SERVER", "https://cloud.example"),
            pair("ENGRAM_CLOUD_SYNC", "1"),
            pair("ENGRAM_CLOUD_AUTOSYNC", "1"),
            pair("ENGRAM_TOKEN", "token"),
            pair("ENGRAM_HTTP_TOKEN", "token"),
            pair("ENGRAM_PROJECT", "another-project"),
            pair("GITHUB_TOKEN", "ghp_x"),
            pair("GH_TOKEN", "ghp_y"),
            pair("SSH_AUTH_SOCK", "/tmp/agent"),
            pair("ENGRAM_NO_UPDATE_CHECK", "0"),
        ]
    }

    fn cli_with(&self, approved: Sha256Digest, deadline: Duration) -> EngramCli {
        EngramCli::with_environment_and_deadline(
            self.binary.clone(),
            approved,
            deadline,
            self.source(),
        )
    }

    fn cli(&self) -> EngramCli {
        self.cli_with(self.approved, Duration::from_secs(10))
    }

    fn set_modes(&self, modes: &[&str]) {
        std::fs::create_dir_all(self.fake()).expect("fake dir");
        std::fs::write(self.fake().join("mode"), modes.join("\n")).expect("modes");
    }

    /// The complete lines of the call log (a line still being written is not
    /// one yet).
    fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.fake().join("calls.jsonl"))
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).expect("a call record"))
            .collect()
    }

    fn manifest_path(&self) -> PathBuf {
        self.repo().join(".engram").join("manifest.json")
    }

    fn write_manifest(&self, bytes: &[u8]) {
        std::fs::create_dir_all(self.repo().join(".engram")).expect(".engram");
        std::fs::write(self.manifest_path(), bytes).expect("manifest");
    }
}

fn environment_of(call: &Value) -> BTreeMap<String, String> {
    serde_json::from_value(call["env"].clone()).expect("the recorded environment")
}

fn argv_of(call: &Value) -> Vec<String> {
    serde_json::from_value(call["argv"].clone()).expect("the recorded argv")
}

/// The environment Engram may see, and nothing else.
fn expected_environment(harness: &Harness) -> BTreeMap<String, String> {
    [
        ("HOME", harness.tmp.0.join("home").display().to_string()),
        (
            "ENGRAM_DATA_DIR",
            harness.tmp.0.join("data").display().to_string(),
        ),
        ("LC_ALL", "C".to_owned()),
        ("ENGRAM_NO_UPDATE_CHECK", "1".to_owned()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect()
}

const VERSION_372: EngramVersion = EngramVersion {
    major: 3,
    minor: 7,
    patch: 2,
};

/// `engram version` is run with exactly that argument, under the scrubbed
/// environment, and its `engram X.Y.Z` line is the version. The update
/// banner Engram prints on stderr is ignored.
#[test]
fn the_version_is_read_from_engram_version_under_a_scrubbed_environment() {
    let harness = Harness::new();
    harness.set_modes(&["banner", "version=3.7.2"]);

    assert_eq!(harness.cli().version(), Ok(VERSION_372));

    let calls = harness.calls();
    assert_eq!(calls.len(), 1, "one call");
    assert_eq!(argv_of(&calls[0]), ["version"]);
    assert_eq!(environment_of(&calls[0]), expected_environment(&harness));
}

/// Another version is read as it is: whether it is supported is the
/// domain's decision, not the adapter's.
#[test]
fn another_version_is_read_as_it_is() {
    let harness = Harness::new();
    harness.set_modes(&["version=3.8.0"]);

    assert_eq!(
        harness.cli().version(),
        Ok(EngramVersion {
            major: 3,
            minor: 8,
            patch: 0
        })
    );
}

/// A version output the adapter does not recognize, and a non-zero exit,
/// are `Unreadable`.
#[test]
fn an_unrecognized_version_or_a_failed_call_is_unreadable() {
    let harness = Harness::new();
    harness.set_modes(&["version-garbage"]);
    assert_eq!(harness.cli().version(), Err(MemorySyncError::Unreadable));

    harness.set_modes(&["fail"]);
    assert_eq!(harness.cli().version(), Err(MemorySyncError::Unreadable));
}

/// `engram sync --status --project <name>` runs with the memory repository
/// as its working directory (`.engram` is resolved against it), the same
/// scrubbed environment, and its three count lines are the counts.
#[test]
fn the_status_runs_in_the_repository_and_reads_the_three_counts() {
    let harness = Harness::new();
    harness.set_modes(&["banner", "counts=4,6,2"]);

    let counts = harness.cli().status(&harness.repo(), "omnifrons");

    assert_eq!(
        counts,
        Ok(SyncStatusCounts {
            local_chunks: 4,
            remote_chunks: 6,
            pending_import: 2,
        })
    );
    let calls = harness.calls();
    assert_eq!(calls.len(), 1, "one call");
    assert_eq!(
        argv_of(&calls[0]),
        ["sync", "--status", "--project", "omnifrons"]
    );
    assert_eq!(environment_of(&calls[0]), expected_environment(&harness));
    let cwd = calls[0]["cwd"].as_str().expect("the recorded cwd");
    assert_eq!(
        std::fs::canonicalize(cwd).expect("cwd exists"),
        std::fs::canonicalize(harness.repo()).expect("repo exists"),
        "run in the memory repository"
    );
}

/// A non-zero exit, output that is not the three lines, and a project name
/// Engram would read as an option are all `Unreadable`; the last never runs.
#[test]
fn a_failed_or_unrecognized_status_is_unreadable() {
    let harness = Harness::new();
    harness.set_modes(&["fail"]);
    assert_eq!(
        harness.cli().status(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unreadable)
    );

    harness.set_modes(&["status-garbage"]);
    assert_eq!(
        harness.cli().status(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unreadable)
    );

    let before = harness.calls().len();
    for project in ["", "  ", "--all", "-x", "two\nlines"] {
        assert_eq!(
            harness.cli().status(&harness.repo(), project),
            Err(MemorySyncError::Unreadable),
            "{project:?}"
        );
    }
    assert_eq!(
        harness.calls().len(),
        before,
        "an invalid project never ran"
    );
}

/// A project name is at most 256 bytes: one over is refused before anything
/// runs, one at the bound runs.
#[test]
fn an_over_long_project_is_unreadable_and_never_runs() {
    let harness = Harness::new();
    let before = harness.calls().len();
    assert_eq!(
        harness.cli().status(&harness.repo(), &"p".repeat(257)),
        Err(MemorySyncError::Unreadable)
    );
    assert_eq!(
        harness.calls().len(),
        before,
        "an over-long project never ran"
    );
    assert!(
        harness
            .cli()
            .status(&harness.repo(), &"p".repeat(256))
            .is_ok(),
        "a project at the bound runs"
    );
}

/// A repository that does not exist cannot be the working directory: the
/// call is unavailable and nothing ran.
#[test]
fn a_missing_repository_is_unavailable() {
    let harness = Harness::new();

    assert_eq!(
        harness
            .cli()
            .status(&harness.tmp.0.join("no-such-repo"), "omnifrons"),
        Err(MemorySyncError::Unavailable)
    );
    assert_eq!(
        harness.cli().manifest(&harness.tmp.0.join("no-such-repo")),
        Err(MemorySyncError::Unavailable),
        "a missing repository is not one with no manifest yet"
    );
    let file = harness.tmp.0.join("a-file");
    std::fs::write(&file, b"not a repository").expect("a regular file");
    assert_eq!(
        harness.cli().manifest(&file),
        Err(MemorySyncError::Unavailable),
        "a mistyped repository that names a file is unavailable too"
    );
    assert!(harness.calls().is_empty());
}

/// A binary approved under another digest is `Unapproved` for every call and
/// never runs: the fake would have recorded its call.
#[test]
fn a_binary_under_another_digest_is_unapproved_and_never_runs() {
    let harness = Harness::new();
    assert_ne!(harness.approved, Sha256Digest([9; 32]));
    let cli = harness.cli_with(Sha256Digest([9; 32]), Duration::from_secs(10));

    assert_eq!(cli.version(), Err(MemorySyncError::Unapproved));
    assert_eq!(
        cli.status(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unapproved)
    );
    assert!(
        !harness.fake().join("calls.jsonl").exists(),
        "the fake never ran: it would have recorded its call"
    );
}

/// A call that outlives the deadline is killed and is `Unavailable`; it
/// does not wait for the fake's minute.
#[test]
fn a_call_past_the_deadline_is_unavailable() {
    let harness = Harness::new();
    harness.set_modes(&["hang"]);
    let cli = harness.cli_with(harness.approved, Duration::from_millis(300));

    let started = Instant::now();
    let version = cli.version();
    let status = cli.status(&harness.repo(), "omnifrons");

    assert_eq!(version, Err(MemorySyncError::Unavailable));
    assert_eq!(status, Err(MemorySyncError::Unavailable));
    assert_eq!(harness.calls().len(), 2, "both calls really started");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the deadline ended both calls"
    );
}

/// The manifest is read from the repository without running Engram: absent
/// without `.engram/manifest.json`, present with one, conflicted when a
/// merge-conflict marker starts a line.
#[test]
fn the_manifest_is_absent_present_or_conflicted() {
    let harness = Harness::new();
    let cli = harness.cli();
    assert_eq!(cli.manifest(&harness.repo()), Ok(ManifestState::Absent));

    harness.write_manifest(br#"{"version":1,"chunks":[]}"#);
    assert_eq!(cli.manifest(&harness.repo()), Ok(ManifestState::Present));

    harness.write_manifest(
        b"{\n<<<<<<< HEAD\n\"chunks\": [\"a\"]\n=======\n\"chunks\": [\"b\"]\n>>>>>>> other\n}\n",
    );
    assert_eq!(cli.manifest(&harness.repo()), Ok(ManifestState::Conflicted));

    harness.write_manifest(b"{\r\n<<<<<<< HEAD\r\n}\r\n");
    assert_eq!(
        cli.manifest(&harness.repo()),
        Ok(ManifestState::Conflicted),
        "CRLF line ends too"
    );

    harness.write_manifest(br#"{"note":"a <<<<<<< inside a line, ======= and >>>>>>> too"}"#);
    assert_eq!(
        cli.manifest(&harness.repo()),
        Ok(ManifestState::Present),
        "a marker mid-line is not a conflict"
    );
    assert!(
        !harness.fake().join("calls.jsonl").exists(),
        "reading the manifest ran nothing"
    );
}

/// A call that prints a well-formed answer but exits non-zero is still
/// `Unreadable`: the exit status decides, never the output alone.
#[test]
fn a_well_formed_answer_with_a_failing_exit_is_unreadable() {
    let harness = Harness::new();
    harness.set_modes(&["fail-late", "counts=1,2,0"]);
    assert_eq!(harness.cli().version(), Err(MemorySyncError::Unreadable));
    assert_eq!(
        harness.cli().status(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unreadable)
    );
    assert_eq!(harness.calls().len(), 2, "both calls ran");
}

/// A manifest that is a FIFO is refused at once: opening it never waits for
/// a writer, so a planted FIFO cannot hang the status read.
#[cfg(unix)]
#[test]
fn a_fifo_manifest_is_unreadable_without_blocking() {
    use nix::sys::stat::Mode;

    let harness = Harness::new();
    std::fs::create_dir_all(harness.repo().join(".engram")).expect(".engram");
    nix::unistd::mkfifo(&harness.manifest_path(), Mode::S_IRUSR | Mode::S_IWUSR)
        .expect("a FIFO in the manifest's place");
    let cli = harness.cli();
    let repo = harness.repo();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(cli.manifest(&repo));
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(10)),
        Ok(Err(MemorySyncError::Unreadable)),
        "the manifest check blocked on the FIFO"
    );
}

/// A manifest past the size bound, and one that is not a regular file, are
/// `Unreadable`: they are never read whole.
#[test]
fn an_oversized_or_non_file_manifest_is_unreadable() {
    let harness = Harness::new();
    let cli = harness.cli();

    harness.write_manifest(&vec![b' '; 4 * 1024 * 1024 + 1]);
    assert_eq!(
        cli.manifest(&harness.repo()),
        Err(MemorySyncError::Unreadable),
        "one byte past the bound"
    );

    harness.write_manifest(&vec![b' '; 4 * 1024 * 1024]);
    assert_eq!(
        cli.manifest(&harness.repo()),
        Ok(ManifestState::Present),
        "exactly the bound is read"
    );

    std::fs::remove_file(harness.manifest_path()).expect("remove");
    std::fs::create_dir(harness.manifest_path()).expect("a directory in its place");
    assert_eq!(
        cli.manifest(&harness.repo()),
        Err(MemorySyncError::Unreadable)
    );
}

fn chunk(id: &str) -> ChunkId {
    ChunkId::parse(id).expect("a chunk id")
}

fn manifest_ids(harness: &Harness) -> Vec<String> {
    let bytes = std::fs::read(harness.manifest_path()).expect("manifest");
    let manifest: Value = serde_json::from_slice(&bytes).expect("manifest json");
    manifest["chunks"]
        .as_array()
        .expect("chunks")
        .iter()
        .map(|entry| entry["id"].as_str().expect("id").to_owned())
        .collect()
}

/// An export runs exactly `engram sync --project <name>` in the memory
/// repository under the scrubbed environment, and the chunk it reports is
/// the one the manifest gained.
#[test]
fn an_export_creates_the_chunk_the_manifest_gained() {
    let harness = Harness::new();
    harness.set_modes(&["banner", "export-id=0123abcd"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"ffffffff"}]}"#);

    let outcome = harness.cli().export(&harness.repo(), "omnifrons");

    assert_eq!(outcome, Ok(ExportOutcome::Created(chunk("0123abcd"))));
    assert_eq!(manifest_ids(&harness), ["ffffffff", "0123abcd"]);
    let calls = harness.calls();
    assert_eq!(calls.len(), 1, "one call");
    assert_eq!(argv_of(&calls[0]), ["sync", "--project", "omnifrons"]);
    assert_eq!(environment_of(&calls[0]), expected_environment(&harness));
    let cwd = calls[0]["cwd"].as_str().expect("the recorded cwd");
    assert_eq!(
        std::fs::canonicalize(cwd).expect("cwd exists"),
        std::fs::canonicalize(harness.repo()).expect("repo exists"),
        "run in the memory repository"
    );
}

/// The first export of a repository with no manifest creates it.
#[test]
fn the_first_export_creates_the_manifest() {
    let harness = Harness::new();
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Created(chunk("a1b2c3d4")))
    );
    assert_eq!(manifest_ids(&harness), ["a1b2c3d4"]);
}

/// "Nothing new to sync" is `NothingNew` with the manifest's last chunk,
/// and the repository is left as it was.
#[test]
fn nothing_new_reports_the_latest_chunk() {
    let harness = Harness::new();
    harness.set_modes(&["nothing-new"]);
    let manifest = br#"{"version":1,"chunks":[{"id":"11111111"},{"id":"22222222"}]}"#;
    harness.write_manifest(manifest);

    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::NothingNew {
            latest: Some(chunk("22222222"))
        })
    );
    assert_eq!(
        std::fs::read(harness.manifest_path()).expect("manifest"),
        manifest
    );

    let empty = Harness::new();
    empty.set_modes(&["nothing-new"]);
    assert_eq!(
        empty.cli().export(&empty.repo(), "omnifrons"),
        Ok(ExportOutcome::NothingNew { latest: None })
    );
}

/// A failure that left no trace (a non-zero exit with no answer, an answer
/// no parser accepts, the manifest as it was) is `Unreadable`.
#[test]
fn a_failed_or_unrecognized_export_that_left_no_trace_is_unreadable() {
    for mode in ["fail", "export-garbage"] {
        let harness = Harness::new();
        harness.set_modes(&[mode]);
        assert_eq!(
            harness.cli().export(&harness.repo(), "omnifrons"),
            Err(MemorySyncError::Unreadable),
            "{mode}"
        );
    }
}

/// A non-zero exit after a complete answer, and an answer no parser accepts
/// after the manifest changed, are writes that cannot be confirmed: the
/// outcome carries the manifest's last chunk afterwards.
#[test]
fn an_export_that_may_have_written_is_unconfirmed_with_the_manifest_after() {
    let harness = Harness::new();
    harness.set_modes(&["fail-late", "export-id=0123abcd"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"ffffffff"}]}"#);
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Unconfirmed {
            latest: Some(chunk("0123abcd"))
        }),
        "fail-late"
    );

    let harness = Harness::new();
    harness.set_modes(&["export-write-garbage", "export-id=0123abcd"]);
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Unconfirmed {
            latest: Some(chunk("0123abcd"))
        }),
        "garbage after a write"
    );

    // The answer says nothing new, but the exit status fails.
    let harness = Harness::new();
    harness.set_modes(&["fail-late", "nothing-new"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Unconfirmed {
            latest: Some(chunk("11111111"))
        }),
        "a failing exit after nothing new"
    );
}

/// A conflicted manifest (D7), an invalid project and a repository that is
/// not a directory each refuse up front: the fake would have recorded a call.
#[test]
fn a_refused_export_runs_nothing() {
    let harness = Harness::new();
    harness.write_manifest(b"<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n");
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unreadable),
        "a conflicted manifest"
    );

    harness.write_manifest(br#"{"version":1,"chunks":[]}"#);
    for project in ["", "  ", "-p", "a\nb", &"p".repeat(257)] {
        assert_eq!(
            harness.cli().export(&harness.repo(), project),
            Err(MemorySyncError::Unreadable),
            "{project:?}"
        );
    }

    assert_eq!(
        harness
            .cli()
            .export(&harness.tmp.0.join("no-such-repo"), "omnifrons"),
        Err(MemorySyncError::Unavailable),
        "a missing repository"
    );
    let file = harness.tmp.0.join("a-file");
    std::fs::write(&file, b"not a repository").expect("a regular file");
    assert_eq!(
        harness.cli().export(&file, "omnifrons"),
        Err(MemorySyncError::Unavailable),
        "a repository that is a file"
    );
    assert!(
        !harness.fake().join("calls.jsonl").exists(),
        "nothing ran: the fake would have recorded its call"
    );
}

/// A binary under another digest never exports.
#[test]
fn an_unapproved_binary_never_exports() {
    let harness = Harness::new();
    let cli = harness.cli_with(Sha256Digest([9; 32]), Duration::from_secs(10));

    assert_eq!(
        cli.export(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unapproved)
    );
    assert!(!harness.fake().join("calls.jsonl").exists());
    assert!(!harness.manifest_path().exists(), "nothing was written");
}

/// An export whose manifest is not the one the answer describes is
/// unconfirmed, never guessed: the printed chunk is already in the manifest.
#[test]
fn a_chunk_the_manifest_did_not_gain_is_unconfirmed() {
    let harness = Harness::new();
    harness.set_modes(&["export-id=11111111"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);

    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Unconfirmed {
            latest: Some(chunk("11111111"))
        })
    );
}

/// Another export in the same repository while this one runs (#290):
/// Engram takes no lock on `.engram`, so its write shows in the manifest as
/// a change this export's answer does not explain. That is `Concurrent`,
/// never a `Created` guessed from the last new chunk, whatever the order of
/// the two writes, whether this export's own entry survived, and when this
/// export had nothing new.
#[test]
fn another_export_running_at_the_same_time_is_reported_as_concurrent() {
    let cases: [(&[&str], &str); 3] = [
        (&["export-id=0123abcd", "concurrent=99999999"], "99999999"),
        (
            &[
                "export-id=0123abcd",
                "concurrent=99999999",
                "concurrent-first",
            ],
            "0123abcd",
        ),
        (
            &[
                "export-id=0123abcd",
                "concurrent=99999999",
                "concurrent-lost",
            ],
            "99999999",
        ),
    ];
    for (modes, latest) in cases {
        let harness = Harness::new();
        harness.set_modes(modes);
        harness.write_manifest(br#"{"version":1,"chunks":[{"id":"ffffffff"}]}"#);
        assert_eq!(
            harness.cli().export(&harness.repo(), "omnifrons"),
            Ok(ExportOutcome::Concurrent {
                latest: Some(chunk(latest))
            }),
            "{modes:?}"
        );
    }

    let harness = Harness::new();
    harness.set_modes(&["nothing-new", "concurrent=99999999"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);
    assert_eq!(
        harness.cli().export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Concurrent {
            latest: Some(chunk("99999999"))
        }),
        "nothing new, while another export wrote"
    );
}

/// A call killed at its deadline after it wrote is unconfirmed; one that
/// wrote nothing is `Unavailable`.
#[test]
fn a_hung_export_is_unavailable_unless_the_manifest_changed() {
    let harness = Harness::new();
    harness.set_modes(&["hang"]);
    let cli = harness.cli_with(harness.approved, Duration::from_millis(300));
    assert_eq!(
        cli.export(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unavailable)
    );
}

/// The manifest's chunk ids come out of the Engram adapter, from the local
/// file and from bytes read elsewhere (the upstream head), and a conflicted
/// or malformed manifest is unreadable, never an empty list.
#[test]
fn the_manifest_chunk_ids_come_from_the_adapter() {
    let harness = Harness::new();
    let cli = harness.cli();
    assert_eq!(cli.chunk_ids(&harness.repo()), Ok(Vec::new()), "absent");
    let manifest = |ids: &[&str]| {
        let chunks: Vec<Value> = ids
            .iter()
            .map(|id| serde_json::json!({ "id": id }))
            .collect();
        serde_json::to_vec(&serde_json::json!({ "version": 1, "chunks": chunks })).expect("json")
    };
    std::fs::create_dir_all(harness.repo().join(".engram")).expect(".engram");
    let path = harness.repo().join(".engram").join("manifest.json");
    std::fs::write(&path, manifest(&["a1b2c3d4", "0badcafe"])).expect("manifest");
    assert_eq!(
        cli.chunk_ids(&harness.repo()),
        Ok(vec![chunk("a1b2c3d4"), chunk("0badcafe")])
    );
    assert_eq!(
        cli.chunk_ids_in(&manifest(&["0badcafe"])),
        Ok(vec![chunk("0badcafe")])
    );
    assert_eq!(cli.chunk_ids_in(b""), Ok(Vec::new()));
    assert_eq!(
        cli.chunk_ids_in(b"<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> o\n"),
        Err(MemorySyncError::Unreadable)
    );
    assert_eq!(
        cli.chunk_ids_in(b"{\"chunks\": [{\"id\": \"NOPE\"}]}"),
        Err(MemorySyncError::Unreadable)
    );
    std::fs::write(&path, b"<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> o\n").expect("manifest");
    assert_eq!(
        cli.chunk_ids(&harness.repo()),
        Err(MemorySyncError::Unreadable)
    );
    assert_eq!(
        cli.chunk_ids(&harness.tmp.0.join("missing")),
        Err(MemorySyncError::Unavailable)
    );
}

/// A call killed at its deadline after it changed the manifest is
/// unconfirmed, carrying the chunk the manifest now ends with.
#[test]
fn an_export_killed_after_writing_is_unconfirmed() {
    let harness = Harness::new();
    harness.set_modes(&["export-write-hang", "export-id=0badcafe"]);
    let cli = harness.cli_with(harness.approved, Duration::from_millis(500));
    assert_eq!(
        cli.export(&harness.repo(), "omnifrons"),
        Ok(ExportOutcome::Unconfirmed {
            latest: Some(ChunkId::parse("0badcafe").expect("id")),
        })
    );
}

/// An import runs `engram sync --import --project <p>` in the memory
/// repository, under the scrubbed environment, and reports how many chunks
/// Engram says it imported. The counts Engram prints after the answer are
/// not read.
#[test]
fn an_import_runs_in_the_repository_and_reports_the_chunks_it_imported() {
    let harness = Harness::new();
    harness.set_modes(&["import-count=3"]);
    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);

    let imported = harness.cli().import(&harness.repo(), "omnifrons");

    assert_eq!(imported, Ok(ImportOutcome::Imported { chunks: 3 }));
    let calls = harness.calls();
    assert_eq!(calls.len(), 1, "one call");
    assert_eq!(
        argv_of(&calls[0]),
        ["sync", "--import", "--project", "omnifrons"]
    );
    assert_eq!(environment_of(&calls[0]), expected_environment(&harness));
    let cwd = calls[0]["cwd"].as_str().expect("the recorded cwd");
    assert_eq!(
        std::fs::canonicalize(cwd).expect("cwd exists"),
        std::fs::canonicalize(harness.repo()).expect("repo exists"),
        "run in the memory repository"
    );
    assert!(harness.fake().join("imported").exists(), "Engram imported");
}

/// Engram's "nothing new" answer is reported as such, with or without a
/// manifest (Engram answers the same for both).
#[test]
fn nothing_to_import_is_reported() {
    let harness = Harness::new();
    assert_eq!(
        harness.cli().import(&harness.repo(), "omnifrons"),
        Ok(ImportOutcome::NothingToImport),
        "no manifest"
    );

    harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);
    assert_eq!(
        harness.cli().import(&harness.repo(), "omnifrons"),
        Ok(ImportOutcome::NothingToImport),
        "everything already imported"
    );
    assert_eq!(harness.calls().len(), 2, "both ran");
}

/// A failed exit and an answer that is not one of the two documented are
/// `Unreadable`: never a success, never "nothing new".
#[test]
fn a_failed_or_unrecognized_import_is_unreadable() {
    for mode in ["import-fail", "import-garbage"] {
        let harness = Harness::new();
        harness.set_modes(&[mode]);
        harness.write_manifest(br#"{"version":1,"chunks":[{"id":"11111111"}]}"#);
        assert_eq!(
            harness.cli().import(&harness.repo(), "omnifrons"),
            Err(MemorySyncError::Unreadable),
            "{mode}"
        );
        assert_eq!(harness.calls().len(), 1, "{mode}: it ran");
    }
}

/// A conflicted manifest (D7), an invalid project and a repository that is
/// not a directory each refuse up front: the fake would have recorded a call.
#[test]
fn a_refused_import_runs_nothing() {
    let harness = Harness::new();
    harness.set_modes(&["import-count=1"]);
    harness.write_manifest(b"<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n");
    assert_eq!(
        harness.cli().import(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unreadable),
        "a conflicted manifest"
    );

    harness.write_manifest(br#"{"version":1,"chunks":[]}"#);
    for project in ["", "  ", "-p", "a\nb", &"p".repeat(257)] {
        assert_eq!(
            harness.cli().import(&harness.repo(), project),
            Err(MemorySyncError::Unreadable),
            "{project:?}"
        );
    }

    assert_eq!(
        harness
            .cli()
            .import(&harness.tmp.0.join("no-such-repo"), "omnifrons"),
        Err(MemorySyncError::Unavailable),
        "a missing repository"
    );
    let file = harness.tmp.0.join("a-file");
    std::fs::write(&file, b"not a repository").expect("a regular file");
    assert_eq!(
        harness.cli().import(&file, "omnifrons"),
        Err(MemorySyncError::Unavailable),
        "a repository that is a file"
    );
    assert!(
        !harness.fake().join("calls.jsonl").exists(),
        "nothing ran: the fake would have recorded its call"
    );
    assert!(
        !harness.fake().join("imported").exists(),
        "nothing imported"
    );
}

/// A binary under another digest never imports.
#[test]
fn an_unapproved_binary_never_imports() {
    let harness = Harness::new();
    harness.set_modes(&["import-count=1"]);
    let cli = harness.cli_with(Sha256Digest([9; 32]), Duration::from_secs(10));

    assert_eq!(
        cli.import(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unapproved)
    );
    assert!(!harness.fake().join("calls.jsonl").exists());
    assert!(
        !harness.fake().join("imported").exists(),
        "nothing imported"
    );
}

/// An import gets six deadlines, not one: one that answers after twice the
/// deadline still completes, and one that hangs is cut off as
/// `Unavailable`.
#[test]
fn an_import_gets_a_longer_deadline_than_a_quick_call() {
    let harness = Harness::new();
    harness.set_modes(&["import-count=2", "import-delay-ms=2000"]);
    let cli = harness.cli_with(harness.approved, Duration::from_secs(1));
    assert_eq!(
        cli.import(&harness.repo(), "omnifrons"),
        Ok(ImportOutcome::Imported { chunks: 2 }),
        "an import slower than a quick call"
    );

    let harness = Harness::new();
    harness.set_modes(&["import-hang"]);
    let cli = harness.cli_with(harness.approved, Duration::from_millis(300));
    let started = Instant::now();
    assert_eq!(
        cli.import(&harness.repo(), "omnifrons"),
        Err(MemorySyncError::Unavailable),
        "a hung import"
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "cut off at its deadline, not left to hang"
    );
}

/// The real Engram, isolated: `HOME` and `ENGRAM_DATA_DIR` point into a
/// scratch directory and the memory repository is a scratch directory too,
/// so neither the user's store nor any real repository is touched. It needs
/// an Engram 3.x binary and is not part of the ordinary run:
///
/// ```text
/// cargo test -p omnifrons-adapters --test engram_cli -- --ignored smoke
/// ```
///
/// The binary is `$OMNIFRONS_SMOKE_ENGRAM` when set, else
/// `/home/linuxbrew/.linuxbrew/bin/engram`. Never point it at a store you
/// care about: even `sync --status` opens and migrates the store.
#[test]
#[ignore = "runs the real engram binary: see the doc comment"]
fn smoke_against_the_real_engram() {
    let binary = std::env::var_os("OMNIFRONS_SMOKE_ENGRAM").map_or_else(
        || PathBuf::from("/home/linuxbrew/.linuxbrew/bin/engram"),
        PathBuf::from,
    );
    let tmp = TempDir::new();
    let (home, data, repo) = (tmp.0.join("home"), tmp.0.join("data"), tmp.0.join("repo"));
    for dir in [&home, &data, &repo] {
        std::fs::create_dir_all(dir).expect("scratch dir");
    }
    let cli = EngramCli::with_environment_and_deadline(
        binary.clone(),
        digest_of(&binary),
        Duration::from_secs(30),
        [
            pair("HOME", home.as_os_str()),
            pair("ENGRAM_DATA_DIR", data.as_os_str()),
        ],
    );

    let version = cli.version().expect("engram version");
    assert_eq!(version.major, 3, "an Engram 3.x binary: {version:?}");

    assert_eq!(cli.manifest(&repo), Ok(ManifestState::Absent));
    assert_eq!(
        cli.status(&repo, "omnifrons-smoke"),
        Ok(SyncStatusCounts {
            local_chunks: 0,
            remote_chunks: 0,
            pending_import: 0,
        }),
        "a store and a repository with nothing in them"
    );

    // An export of an empty store has nothing new to write.
    assert_eq!(
        cli.export(&repo, "omnifrons-smoke"),
        Ok(ExportOutcome::NothingNew { latest: None }),
        "an empty store exports nothing"
    );
    // And an import of an empty repository has nothing to import.
    assert_eq!(
        cli.import(&repo, "omnifrons-smoke"),
        Ok(ImportOutcome::NothingToImport),
        "an empty repository imports nothing"
    );

    // A conflicted manifest: Engram exits 1 reading it, and the manifest
    // check sees the markers without running Engram.
    std::fs::create_dir_all(repo.join(".engram")).expect(".engram");
    std::fs::write(
        repo.join(".engram").join("manifest.json"),
        "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n",
    )
    .expect("manifest");
    assert_eq!(cli.manifest(&repo), Ok(ManifestState::Conflicted));
    assert_eq!(
        cli.status(&repo, "omnifrons-smoke"),
        Err(MemorySyncError::Unreadable)
    );
    assert_eq!(
        cli.export(&repo, "omnifrons-smoke"),
        Err(MemorySyncError::Unreadable),
        "an export of a conflicted manifest is refused"
    );
    assert_eq!(
        cli.import(&repo, "omnifrons-smoke"),
        Err(MemorySyncError::Unreadable),
        "an import of a conflicted manifest is refused"
    );
}
