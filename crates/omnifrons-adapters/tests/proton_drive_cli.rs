//! `ProtonDriveCliBlobStore` through the public `BlobStorePort`, against the
//! `fake-proton-drive` binary (`src/bin/fake-proton-drive.rs`), which
//! reproduces the official CLI's contract read from the source at tag
//! cs/v0.34.0 (ProtonDriveApps/sdk, commit f62d6433). The fake's "remote" is
//! a directory under the pinned `PROTON_DRIVE_CACHE_DIR`; its failure modes
//! are a file there; it records every call's argv and environment. The tests
//! are plain `std`, so they run on Linux, macOS and Windows alike.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use omnifrons_adapters::proton_drive_cli_blob_store::CliLimits;
use omnifrons_adapters::{LocalDirBlobStore, ProtonDriveCliBlobStore};
use omnifrons_app::blob_store::{BlobStoreError, BlobStorePort, DeviceAssetPath};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::publication::{AssetRootId, ProviderLocator, PublicationIdentity};
use serde_json::Value;

const ROOT: &str = "root-one";
const BODY: &[u8] = b"the heavy asset bytes, sent to the remote and read back";

/// The fake `proton-drive` CLI (built on demand by `omnifrons-test-fakes`)
/// and the digest an approval of it would record.
fn fake_proton_drive() -> (PathBuf, Sha256Digest) {
    use sha2::{Digest, Sha256};
    let path = omnifrons_test_fakes::fake_proton_drive();
    let digest = Sha256Digest(Sha256::digest(std::fs::read(&path).expect("the fake")).into());
    (path, digest)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-proton-cli-test-{}-{n}",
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

fn identity() -> PublicationIdentity {
    PublicationIdentity(Sha256Digest([7; 32]))
}

fn hex() -> String {
    identity().to_hex()
}

struct Harness {
    tmp: TempDir,
    store: ProtonDriveCliBlobStore,
}

impl Harness {
    fn new() -> Self {
        Self::with(None)
    }

    fn with(limits: Option<CliLimits>) -> Self {
        let tmp = TempDir::new();
        let device = DeviceAssetPath::open(&tmp.0.join("device"), &[]).expect("device path");
        let local = LocalDirBlobStore::open(&device, AssetRootId::new(ROOT).expect("root"));
        let (binary, approved) = fake_proton_drive();
        let mut store = ProtonDriveCliBlobStore::new(
            binary,
            local,
            &device,
            AssetRootId::new(ROOT).expect("root"),
            tmp.0.join("cache").join("proton"),
            approved,
        );
        if let Some(limits) = limits {
            store = store.with_limits(limits);
        }
        Self { tmp, store }
    }

    fn fake(&self) -> PathBuf {
        self.tmp.0.join("cache").join("proton").join("fake")
    }

    fn device_copy(&self) -> PathBuf {
        self.tmp.0.join("device").join(hex())
    }

    fn remote_root(&self) -> PathBuf {
        self.fake().join("remote").join("Omnifrons").join(ROOT)
    }

    fn set_mode(&self, modes: &[&str]) {
        std::fs::create_dir_all(self.fake()).expect("fake dir");
        std::fs::write(self.fake().join("mode"), modes.join("\n")).expect("mode file");
    }

    /// Stage and commit `BODY` through the port, as the transaction does.
    fn publish(&self) -> ProviderLocator {
        let mut staged = self.store.stage(&identity()).expect("stage");
        staged.write_all(BODY).expect("write");
        staged.commit().expect("commit")
    }

    /// The fake's complete call records. A call may be writing its record
    /// while the log is read: a line without its newline is not one yet.
    fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.fake().join("calls.jsonl"))
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line.trim_end()).expect("a call record"))
            .collect()
    }

    fn argvs(&self) -> Vec<Vec<String>> {
        self.calls()
            .iter()
            .map(|call| {
                call["argv"]
                    .as_array()
                    .expect("argv")
                    .iter()
                    .map(|arg| arg.as_str().expect("text").to_owned())
                    .collect()
            })
            .collect()
    }

    fn count(&self, command: &str) -> usize {
        self.argvs()
            .iter()
            .filter(|argv| argv.get(1).map(String::as_str) == Some(command))
            .count()
    }

    /// Files and folders left under the cache directory outside the fake's
    /// own state: the download scratch.
    fn scratch_entries(&self) -> Vec<PathBuf> {
        let cache = self.tmp.0.join("cache").join("proton");
        std::fs::read_dir(cache)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|path| path.file_name().is_some_and(|name| name != "fake"))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn remote_folder() -> String {
    format!("/my-files/Omnifrons/{ROOT}")
}

fn read_all(mut reader: Box<dyn Read + '_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).expect("read");
    bytes
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files_under(&path));
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn upload_creates_the_folders_sends_the_file_and_a_repeat_is_safe() {
    let harness = Harness::new();
    let locator = harness.publish();

    harness.store.upload(&locator).expect("the first upload");

    let remote_file = harness.remote_root().join(hex());
    assert_eq!(std::fs::read(&remote_file).expect("remote copy"), BODY);
    // One level at a time, each after a list showed it absent.
    let argvs = harness.argvs();
    let created: Vec<Vec<&str>> = argvs
        .iter()
        .filter(|argv| argv[1] == "create-folder")
        .map(|argv| argv.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        created,
        vec![
            vec![
                "filesystem",
                "create-folder",
                "/my-files",
                "Omnifrons",
                "--json"
            ],
            vec![
                "filesystem",
                "create-folder",
                "/my-files/Omnifrons",
                ROOT,
                "--json"
            ],
        ]
    );
    // The upload sends the committed device copy, named by the hex (the
    // device path is canonical, so compare canonical forms).
    let upload = argvs
        .iter()
        .find(|argv| argv[1] == "upload")
        .expect("upload");
    assert_eq!(upload[..2], ["filesystem", "upload"]);
    assert_eq!(
        Path::new(&upload[2])
            .file_name()
            .expect("name")
            .to_string_lossy(),
        hex()
    );
    assert_eq!(
        std::fs::canonicalize(&upload[2]).expect("the sent file exists"),
        std::fs::canonicalize(harness.device_copy()).expect("device copy"),
    );
    assert_eq!(
        upload[3..],
        [
            remote_folder().as_str(),
            "--json",
            "-f",
            "create-new-revision",
            "-d",
            "skip",
            "-t"
        ]
    );

    harness.store.upload(&locator).expect("the repeat upload");
    assert_eq!(std::fs::read(&remote_file).expect("remote copy"), BODY);
    assert_eq!(
        harness.count("create-folder"),
        2,
        "no folder is created twice"
    );
    assert_eq!(harness.count("upload"), 2);
}

#[test]
fn confirm_needs_the_object_listed_with_the_committed_size() {
    let harness = Harness::new();
    let locator = harness.publish();

    // The folder is missing: still pending, not an error.
    assert_eq!(harness.store.confirm(&locator), Ok(None));

    harness.store.upload(&locator).expect("upload");
    let confirmation = harness
        .store
        .confirm(&locator)
        .expect("confirm")
        .expect("the object is listed with its size");
    assert_eq!(
        confirmation.kind,
        ProtonDriveCliBlobStore::CONFIRMATION_KIND
    );
    let list = harness
        .argvs()
        .into_iter()
        .rev()
        .find(|argv| argv[1] == "list")
        .expect("a list call");
    assert_eq!(
        list,
        ["filesystem", "list", remote_folder().as_str(), "--json"]
    );
}

#[test]
fn confirm_is_not_given_for_a_size_mismatch() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");

    harness.set_mode(&["size-mismatch"]);

    assert_eq!(harness.store.confirm(&locator), Ok(None));
}

#[test]
fn confirm_ignores_entries_that_are_not_the_file_by_name() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.set_mode(&[&format!("noisy-list:{}:{}", hex(), BODY.len())]);
    std::fs::create_dir_all(harness.remote_root()).expect("remote folders");

    // A folder with the hex name and an undecryptable name with the right
    // size are listed; neither is the object.
    assert_eq!(harness.store.confirm(&locator), Ok(None));
}

#[test]
fn a_missing_session_is_unprovisioned_and_nothing_is_written() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.set_mode(&["logged-out"]);

    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unprovisioned)
    );
    assert_eq!(
        harness.store.confirm(&locator),
        Err(BlobStoreError::Unprovisioned)
    );

    assert!(files_under(&harness.fake().join("remote")).is_empty());
    assert!(!harness.fake().join("remote").join("Omnifrons").exists());
    // The device copy is untouched: the session blocks the upload only.
    assert_eq!(
        std::fs::read(harness.device_copy()).expect("device copy"),
        BODY
    );
}

#[test]
fn a_network_error_is_unavailable() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.set_mode(&["network-error"]);

    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unavailable)
    );
    assert_eq!(
        harness.store.confirm(&locator),
        Err(BlobStoreError::Unavailable)
    );
}

#[test]
fn a_failed_item_in_the_summary_is_unavailable_unless_it_is_the_login_message() {
    let harness = Harness::new();
    let locator = harness.publish();

    harness.set_mode(&["partial-upload-failure"]);
    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unavailable)
    );

    harness.set_mode(&["upload-login-failure"]);
    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unprovisioned)
    );
}

#[test]
fn an_upload_of_a_copy_that_is_gone_is_not_found_and_runs_nothing() {
    let harness = Harness::new();
    let locator = harness.publish();
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");

    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::NotFound)
    );
    assert_eq!(
        harness.store.confirm(&locator),
        Err(BlobStoreError::NotFound)
    );
    assert!(harness.calls().is_empty());
}

#[test]
fn a_locator_the_adapter_did_not_issue_is_foreign() {
    let harness = Harness::new();
    let foreign = ProviderLocator::new(format!("local-dir:other-root/{}", hex()));
    let garbage = ProviderLocator::new("local-dir:root-one/not-a-hex");

    for locator in [&foreign, &garbage] {
        assert_eq!(
            harness.store.upload(locator),
            Err(BlobStoreError::ForeignLocator)
        );
        assert_eq!(
            harness.store.confirm(locator),
            Err(BlobStoreError::ForeignLocator)
        );
        assert!(matches!(
            harness.store.open_published(locator),
            Err(BlobStoreError::ForeignLocator)
        ));
        assert_eq!(
            harness.store.discard(locator),
            Err(BlobStoreError::ForeignLocator)
        );
    }
    assert!(harness.calls().is_empty());
}

#[test]
fn a_published_copy_on_this_device_is_read_without_the_cli() {
    let harness = Harness::new();
    let locator = harness.publish();

    let bytes = read_all(harness.store.open_published(&locator).expect("open"));

    assert_eq!(bytes, BODY);
    assert!(harness.calls().is_empty());
}

#[test]
fn without_the_device_copy_the_object_is_downloaded_into_a_scratch_directory() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");

    let reader = harness.store.open_published(&locator).expect("open");

    // The scratch file lives under the cache directory while the reader does.
    let scratch = harness.scratch_entries();
    assert_eq!(scratch.len(), 1, "one scratch directory: {scratch:?}");
    let files = files_under(&scratch[0]);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_name().expect("name").to_string_lossy(), hex());
    let download = harness
        .argvs()
        .into_iter()
        .find(|argv| argv[1] == "download")
        .expect("a download call");
    assert_eq!(
        download[..3],
        [
            "filesystem",
            "download",
            format!("{}/{}", remote_folder(), hex()).as_str()
        ]
    );
    assert_eq!(download[3], scratch[0].to_str().expect("utf-8 path"));
    assert_eq!(download[4..], ["--json", "-f", "remove"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&scratch[0])
            .expect("scratch")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "the scratch directory is owner-only");
    }

    assert_eq!(read_all(reader), BODY);
    assert!(
        harness.scratch_entries().is_empty(),
        "the scratch directory is removed once the reader is dropped"
    );
}

/// Publish `body` (not `BODY`) through the port and upload it, then drop the
/// device copy so a read has to download.
fn publish_remote_only(harness: &Harness, body: &[u8]) -> ProviderLocator {
    let mut staged = harness.store.stage(&identity()).expect("stage");
    staged.write_all(body).expect("write");
    let locator = staged.commit().expect("commit");
    harness.store.upload(&locator).expect("upload");
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");
    locator
}

#[test]
fn an_object_listed_larger_than_the_bound_is_refused_before_any_download() {
    let harness = Harness::new();
    let locator = publish_remote_only(&harness, BODY);
    let bound = BODY.len() as u64 - 1;

    let result = harness.store.open_published_within(&locator, bound);

    assert!(matches!(result, Err(BlobStoreError::Refused)));
    assert_eq!(harness.count("download"), 0, "nothing was downloaded");
    assert!(harness.scratch_entries().is_empty(), "no scratch is left");
}

#[test]
fn an_object_grown_past_its_claim_is_cut_off_during_the_download() {
    let harness = Harness::new();
    let locator = publish_remote_only(&harness, BODY);
    harness.set_mode(&["grow-download"]);
    let bound = BODY.len() as u64;

    let started = Instant::now();
    let result = harness.store.open_published_within(&locator, bound);
    let elapsed = started.elapsed();

    assert!(matches!(result, Err(BlobStoreError::Refused)));
    assert_eq!(harness.count("download"), 1);
    assert!(harness.scratch_entries().is_empty(), "no scratch is left");
    // The fake would run for about 1.5 s and then leave its marker: a call
    // that was killed never does.
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        !harness.fake().join("grow-finished").exists(),
        "the download ran to the end ({elapsed:?}): it was not killed"
    );
}

#[test]
fn an_object_within_the_bound_is_read_as_before() {
    let harness = Harness::new();
    let locator = publish_remote_only(&harness, BODY);

    let bytes = read_all(
        harness
            .store
            .open_published_within(&locator, BODY.len() as u64)
            .expect("open"),
    );

    assert_eq!(bytes, BODY);
    assert_eq!(harness.count("download"), 1);
}

#[test]
fn dropping_the_reader_early_removes_the_scratch_file() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");

    let mut reader = harness.store.open_published(&locator).expect("open");
    let mut first = [0_u8; 4];
    reader.read_exact(&mut first).expect("a few bytes");
    drop(reader);

    assert!(harness.scratch_entries().is_empty());
}

#[test]
fn a_missing_remote_object_is_not_found_and_leaves_no_scratch() {
    let harness = Harness::new();
    let locator = harness.publish();
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");
    std::fs::create_dir_all(harness.remote_root()).expect("remote folders");

    assert!(matches!(
        harness.store.open_published(&locator),
        Err(BlobStoreError::NotFound)
    ));
    assert_eq!(harness.count("download"), 1);
    assert!(harness.scratch_entries().is_empty());
}

#[test]
fn a_download_with_no_session_or_no_network_maps_like_the_other_calls() {
    let harness = Harness::new();
    let locator = harness.publish();
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");

    harness.set_mode(&["logged-out"]);
    assert!(matches!(
        harness.store.open_published(&locator),
        Err(BlobStoreError::Unprovisioned)
    ));
    harness.set_mode(&["network-error"]);
    assert!(matches!(
        harness.store.open_published(&locator),
        Err(BlobStoreError::Unavailable)
    ));
    assert!(harness.scratch_entries().is_empty());
}

#[test]
fn discard_removes_the_device_copy_and_trashes_the_remote_one() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");

    harness.store.discard(&locator).expect("discard");

    assert!(!harness.device_copy().exists());
    assert!(!harness.remote_root().join(hex()).exists());
    assert_eq!(files_under(&harness.fake().join("trash")).len(), 1);
    let trash = harness
        .argvs()
        .into_iter()
        .find(|argv| argv[1] == "trash")
        .expect("a trash call");
    assert_eq!(
        trash,
        [
            "filesystem",
            "trash",
            format!("{}/{}", remote_folder(), hex()).as_str(),
            "--json"
        ]
    );
    assert!(matches!(
        harness.store.open_published(&locator),
        Err(BlobStoreError::NotFound)
    ));
}

#[test]
fn discard_of_a_copy_that_was_never_uploaded_succeeds_and_a_failed_trash_is_reported() {
    let harness = Harness::new();
    let locator = harness.publish();

    // Nothing remote: the remote "not found" is the expected state.
    harness.store.discard(&locator).expect("discard");
    assert!(!harness.device_copy().exists());

    let again = harness.publish();
    harness.store.upload(&again).expect("upload");
    harness.set_mode(&["trash-fails"]);
    assert_eq!(
        harness.store.discard(&again),
        Err(BlobStoreError::Unavailable)
    );
    assert!(
        harness.remote_root().join(hex()).exists(),
        "nothing was trashed"
    );
}

/// The variables the CLI may see: what libsecret needs (and, on Windows,
/// the profile and system root), the locale, and the three pinned ones.
const ALLOWED: [&str; 11] = [
    "HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "SYSTEMROOT",
    "LC_ALL",
    "PROTON_DRIVE_CREDENTIALS_STORE",
    "PROTON_DRIVE_LOG_LEVEL",
    "PROTON_DRIVE_CACHE_DIR",
];

#[test]
fn the_cli_sees_only_the_pinned_environment() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");
    let cache = harness.tmp.0.join("cache").join("proton");

    let calls = harness.calls();
    assert!(!calls.is_empty());
    for call in &calls {
        let env = call["env"].as_object().expect("env");
        assert_eq!(env["PROTON_DRIVE_CREDENTIALS_STORE"], "keychain");
        assert_eq!(env["PROTON_DRIVE_LOG_LEVEL"], "ERROR");
        assert_eq!(
            env["PROTON_DRIVE_CACHE_DIR"],
            cache.to_str().expect("utf-8")
        );
        for key in env.keys() {
            assert!(
                ALLOWED.contains(&key.as_str()) || cfg!(windows),
                "an unexpected variable reached the CLI: {key}"
            );
        }
        for forbidden in ["PROTON_DRIVE_BASE_URL", "PROTON_DRIVE_UNSAFE_CACHE", "PATH"] {
            assert!(!env.contains_key(forbidden), "{forbidden} reached the CLI");
        }
    }
}

#[test]
fn every_call_has_arguments_and_json_and_never_verbose() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");
    harness.store.confirm(&locator).expect("confirm");
    std::fs::remove_file(harness.device_copy()).expect("remove the device copy");
    drop(harness.store.open_published(&locator).expect("download"));
    harness.store.discard(&locator).expect("discard");

    let argvs = harness.argvs();
    assert!(argvs.len() >= 6);
    for argv in &argvs {
        assert_eq!(argv[0], "filesystem", "never the REPL: {argv:?}");
        assert!(argv.iter().any(|arg| arg == "--json"), "{argv:?}");
        assert!(!argv.iter().any(|arg| arg == "-v"), "{argv:?}");
    }
}

#[test]
fn two_threads_never_run_the_cli_at_the_same_time() {
    let harness = Harness::new();
    let locator = harness.publish();
    harness.store.upload(&locator).expect("upload");

    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                for _ in 0..4 {
                    harness.store.confirm(&locator).expect("confirm");
                }
            });
        }
    });

    assert!(harness.count("list") >= 8);
    assert!(
        !harness.fake().join("overlap").exists(),
        "two CLI calls overlapped"
    );
}

#[test]
fn output_past_the_cap_is_unavailable_and_stops_the_call() {
    let harness = Harness::with(Some(CliLimits {
        stdout_limit: 64 * 1024,
        ..CliLimits::default()
    }));
    let locator = harness.publish();
    harness.set_mode(&["flood"]);

    assert_eq!(
        harness.store.confirm(&locator),
        Err(BlobStoreError::Unavailable)
    );
    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unavailable)
    );
}

#[test]
fn a_call_past_the_deadline_is_killed_and_unavailable() {
    let harness = Harness::with(Some(CliLimits {
        deadline: Duration::from_millis(400),
        transfer_deadline: Duration::from_millis(400),
        ..CliLimits::default()
    }));
    let locator = harness.publish();
    harness.set_mode(&["hang"]);

    let started = Instant::now();
    assert_eq!(
        harness.store.confirm(&locator),
        Err(BlobStoreError::Unavailable)
    );
    assert_eq!(
        harness.store.upload(&locator),
        Err(BlobStoreError::Unavailable)
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the fake sleeps for a minute; the deadline must cut it short"
    );
}

/// The deadline starts when the call holds the lock: a call queued behind a
/// call that uses its whole deadline still gets its own.
#[test]
fn time_queued_behind_another_call_does_not_count_against_the_deadline() {
    let harness = Harness::with(Some(CliLimits {
        deadline: Duration::from_millis(1500),
        transfer_deadline: Duration::from_millis(1500),
        ..CliLimits::default()
    }));
    let locator = harness.publish();
    harness.set_mode(&["hang"]);

    std::thread::scope(|scope| {
        let first = scope.spawn(|| harness.store.confirm(&locator));
        // The first call is running (it has been recorded) and hangs: the
        // fake read its mode before recording itself, so clearing the mode
        // now cannot un-hang it, and the queued call does not hang.
        let waited = Instant::now();
        while harness.count("list") == 0 {
            assert!(waited.elapsed() < Duration::from_secs(10), "no first call");
            std::thread::sleep(Duration::from_millis(10));
        }
        harness.set_mode(&[]);
        let second = scope.spawn(|| harness.store.confirm(&locator));

        assert_eq!(
            first.join().expect("first"),
            Err(BlobStoreError::Unavailable)
        );
        assert_ne!(
            second.join().expect("second"),
            Err(BlobStoreError::Unavailable),
            "the queued call never got its own deadline"
        );
    });
}

/// The harness reads the fake's call log while a call may still be writing
/// its record (the queued-call test polls it): a line without its newline
/// is not a record yet, and is skipped instead of failing the parse.
#[test]
fn a_call_record_still_being_written_is_not_read() {
    let harness = Harness::new();
    std::fs::create_dir_all(harness.fake()).expect("fake dir");
    std::fs::write(
        harness.fake().join("calls.jsonl"),
        "{\"argv\":[\"proton-drive\",\"list\"],\"env\":{}}\n{\"argv\":[\"proton-drive\",\"li",
    )
    .expect("call log");

    assert_eq!(harness.count("list"), 1, "only the complete record counts");
}

#[test]
fn a_binary_that_cannot_start_is_unavailable() {
    let tmp = TempDir::new();
    let device = DeviceAssetPath::open(&tmp.0.join("device"), &[]).expect("device path");
    let local = LocalDirBlobStore::open(&device, AssetRootId::new(ROOT).expect("root"));
    let store = ProtonDriveCliBlobStore::new(
        tmp.0.join("no-such-proton-drive"),
        local,
        &device,
        AssetRootId::new(ROOT).expect("root"),
        tmp.0.join("cache"),
        Sha256Digest([0; 32]),
    );
    let mut staged = store.stage(&identity()).expect("stage");
    staged.write_all(BODY).expect("write");
    let locator = staged.commit().expect("commit");

    assert_eq!(store.upload(&locator), Err(BlobStoreError::Unavailable));
    assert_eq!(store.confirm(&locator), Err(BlobStoreError::Unavailable));
}

/// A store over a copy of the fake at `tmp/bin/proton-drive`, approved with
/// `approved`, and one committed device copy to call it about.
fn store_over_a_copy(
    tmp: &TempDir,
    approved: Sha256Digest,
) -> (ProtonDriveCliBlobStore, ProviderLocator, PathBuf) {
    let (fake, _) = fake_proton_drive();
    let binary = tmp
        .0
        .join("bin")
        .join(format!("proton-drive{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(binary.parent().expect("parent")).expect("bin dir");
    std::fs::copy(fake, &binary).expect("copy of the fake");
    let device = DeviceAssetPath::open(&tmp.0.join("device"), &[]).expect("device path");
    let local = LocalDirBlobStore::open(&device, AssetRootId::new(ROOT).expect("root"));
    let store = ProtonDriveCliBlobStore::new(
        binary.clone(),
        local,
        &device,
        AssetRootId::new(ROOT).expect("root"),
        tmp.0.join("cache"),
        approved,
    );
    let mut staged = store.stage(&identity()).expect("stage");
    staged.write_all(BODY).expect("write");
    let locator = staged.commit().expect("commit");
    (store, locator, binary)
}

/// Put an executable at `path` (through a rename, as a swap would) that
/// leaves `marker` behind when it runs.
#[cfg(target_os = "linux")]
fn swap_in_a_marker_script(path: &Path, marker: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let staged = path.with_extension("swap");
    std::fs::write(
        &staged,
        format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    )
    .expect("script");
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).expect("mode");
    std::fs::rename(&staged, path).expect("swap");
}

/// #274: the call runs the bytes that were approved, never whatever the path
/// holds by then. The path is swapped after the first call sealed the copy.
#[cfg(target_os = "linux")]
#[test]
fn a_binary_swapped_after_the_check_does_not_run() {
    use sha2::{Digest, Sha256};
    let tmp = TempDir::new();
    let (_, approved) = fake_proton_drive();
    let (store, locator, binary) = store_over_a_copy(&tmp, approved);
    let marker = tmp.0.join("swapped-binary-ran");
    assert_eq!(store.upload(&locator), Ok(()), "the approved bytes run");

    swap_in_a_marker_script(&binary, &marker);
    assert_ne!(
        Sha256::digest(std::fs::read(&binary).expect("swapped")).as_slice(),
        approved.0.as_slice(),
        "the path now holds other bytes"
    );

    assert!(
        store
            .confirm(&locator)
            .expect("the sealed copy answers")
            .is_some(),
        "the sealed copy still confirms the object"
    );
    assert!(!marker.exists(), "the swapped binary never ran");
}

/// #274, #280: a binary swapped in before the first call (the CLI updated in
/// place after the approval) is `Unapproved`, on every call, and runs
/// nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_binary_that_is_not_the_approved_one_never_runs() {
    let tmp = TempDir::new();
    let (_, approved) = fake_proton_drive();
    let (store, locator, binary) = store_over_a_copy(&tmp, approved);
    let marker = tmp.0.join("swapped-binary-ran");
    swap_in_a_marker_script(&binary, &marker);

    assert_eq!(store.upload(&locator), Err(BlobStoreError::Unapproved));
    assert_eq!(store.confirm(&locator), Err(BlobStoreError::Unapproved));
    assert!(!marker.exists(), "the swapped binary never ran");
    assert!(
        !tmp.0
            .join("cache")
            .join("fake")
            .join("calls.jsonl")
            .exists(),
        "the approved binary did not run either"
    );
}

/// #280: a binary the prober accepts (the real fake CLI), approved under
/// another digest, is `Unapproved` on every platform, so the shell can tell
/// the user to re-approve it, and nothing ran. Only the digest comparison
/// rejects it.
#[test]
fn a_launchable_binary_under_another_digest_is_unapproved_and_never_runs() {
    let tmp = TempDir::new();
    let (_, approved) = fake_proton_drive();
    assert_ne!(approved, Sha256Digest([9; 32]), "the digest really differs");
    let (store, locator, _) = store_over_a_copy(&tmp, Sha256Digest([9; 32]));

    assert_eq!(store.upload(&locator), Err(BlobStoreError::Unapproved));
    assert_eq!(store.confirm(&locator), Err(BlobStoreError::Unapproved));
    assert!(
        !tmp.0
            .join("cache")
            .join("fake")
            .join("calls.jsonl")
            .exists(),
        "the fake never ran: it would have recorded its call"
    );
    assert_eq!(
        std::fs::read(tmp.0.join("device").join(hex())).expect("the device copy"),
        BODY,
        "the refusal left the device copy as it was"
    );
}

#[test]
fn the_adapter_declares_its_capabilities() {
    let capabilities = Harness::new().store.capabilities();

    assert_eq!(capabilities.adapter_id, "proton-drive-cli");
    assert_eq!(capabilities.publish_mode.as_str(), "copy");
    assert_eq!(capabilities.confirmation_kind, "list-with-size");
    assert_eq!(capabilities.object_limit, None);
    assert!(!capabilities.native_placeholder);
}
