//! `LocalDirBlobStore::open_device_copy` (HAP-001-R27, issue #364): the
//! read-only, local-only open of this device's own published copy. A copy
//! is a regular file at `<device asset path>/<publication hex>`; a missing
//! one is `NotFound`; anything else at the path -- a FIFO, a directory, a
//! link -- is refused as `ReadFailed` without blocking.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::LocalDirBlobStore;
use omnifrons_app::blob_store::BlobStoreError;
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::publication::PublicationIdentity;

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-local-dir-test-{}-{label}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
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

#[test]
fn a_regular_file_is_opened_for_reading() {
    let dir = TempDir::new("regular");
    std::fs::write(dir.path().join(identity().to_hex()), b"the bytes").expect("copy");
    let mut file = LocalDirBlobStore::open_device_copy(dir.path(), &identity()).expect("opens");
    let mut body = Vec::new();
    file.read_to_end(&mut body).expect("reads");
    assert_eq!(body, b"the bytes");
}

#[test]
fn a_missing_copy_or_directory_is_not_found_and_nothing_is_created() {
    let dir = TempDir::new("missing");
    assert_eq!(
        LocalDirBlobStore::open_device_copy(dir.path(), &identity()).expect_err("no copy"),
        BlobStoreError::NotFound
    );
    let absent = dir.path().join("no-such-root");
    assert_eq!(
        LocalDirBlobStore::open_device_copy(&absent, &identity()).expect_err("no root"),
        BlobStoreError::NotFound
    );
    assert!(!absent.exists(), "opening creates nothing");
}

#[test]
fn a_directory_at_the_copy_path_is_refused() {
    let dir = TempDir::new("directory");
    std::fs::create_dir(dir.path().join(identity().to_hex())).expect("dir");
    assert_eq!(
        LocalDirBlobStore::open_device_copy(dir.path(), &identity()).expect_err("not a file"),
        BlobStoreError::ReadFailed
    );
}

/// A FIFO with no writer would block a plain `open` forever; the open
/// returns at once, refused, and a link is not followed.
#[cfg(unix)]
#[test]
fn a_fifo_or_a_link_at_the_copy_path_is_refused_without_blocking() {
    let dir = TempDir::new("fifo");
    let fifo = dir.path().join(identity().to_hex());
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo");

    let root = dir.path().to_path_buf();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = LocalDirBlobStore::open_device_copy(&root, &identity());
        let _ = sender.send(result.err());
    });
    let refused = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the open did not block");
    assert_eq!(refused, Some(BlobStoreError::ReadFailed));

    std::fs::remove_file(&fifo).expect("remove the fifo");
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, b"other").expect("target");
    std::os::unix::fs::symlink(&target, &fifo).expect("link");
    assert_eq!(
        LocalDirBlobStore::open_device_copy(dir.path(), &identity()).expect_err("a link"),
        BlobStoreError::ReadFailed
    );
}
