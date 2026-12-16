//! `ProtonDriveCliBlobStore`: the initial Linux heavy-asset provider
//! (ADR-0003 items 7-8; HAP-001 slice 5c), a `BlobStorePort` over the
//! official Proton Drive CLI.
//!
//! The device copy is the wrapped [`LocalDirBlobStore`]'s: `stage` and
//! `commit` delegate to it, so the committed copy is `<device asset
//! path>/<publication hex>` and its locator is that store's
//! `local-dir:<asset root id>/<publication hex>`. Everything remote goes
//! through the CLI at an absolute path the caller approved (never looked up
//! in `PATH`; approval is the shell's concern), with the environment and
//! bounds of [`crate::proton_drive_cli`]'s runner.
//!
//! Remote layout (S5): `/my-files/Omnifrons/<asset root id>/<publication
//! hex>`, no user-chosen names or paths. The committed device copy is
//! already named by its hex, so `upload` sends that file itself: the CLI
//! names the remote file by the local basename, and no temporary copy or
//! link is needed.
//!
//! Operations, each one explicit CLI call (`--json` always):
//!
//! | Port call | CLI |
//! | --- | --- |
//! | `upload` | `list` to find a missing `Omnifrons` / asset-root folder, `create-folder` one level at a time, then `upload <committed file> <root folder> -f create-new-revision -d skip -t` |
//! | `confirm` | `list <root folder>`; an entry with a readable name equal to the hex, type `file`, and `activeRevision.claimedSize` equal to the committed size |
//! | `open_published` | the device copy when it exists; otherwise `download <remote file> <scratch dir> -f remove` |
//! | `open_published_within` | the same, bounded: the device copy when it exists; otherwise `list <root folder>` (an object claiming more than the bound is refused), then the download with the scratch directory watched, killing the call past the bound |
//! | `discard` | the local discard, then `trash <remote file>` |
//!
//! Confirmation is by size only, by decision (D6): the claimed SHA-1 is
//! computed by the uploading client and so proves nothing independent;
//! hydration verifies the SHA-256 itself.
//!
//! Failures map to the port's closed variants, never carrying a path or
//! stderr text: a missing session (`You need to login
//! first`, whether on stderr or in a failed item's text) is `Unprovisioned`;
//! a timeout, a spawn failure, an output past its cap, a non-zero exit or
//! an unreadable output is `Unavailable` (retryable); a `Node not found` is
//! `NotFound` on a download or a trash and "not there yet" (`None`) on a
//! confirm. The CLI prints no machine-readable error kind, so this adapter
//! treats every other failure as retryable and
//! leaves retrying to an explicit user action (HAP-001-R30). A binary whose
//! digest is not the approved one (the CLI updated in place) is `Unapproved`:
//! nothing ran, and nothing will until the user re-approves it. The one `Refused` it
//! produces is a bounded open (`open_published_within`) of an object larger
//! than the bound, which retrying cannot fix.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use omnifrons_app::blob_store::{
    BlobStoreError, BlobStorePort, DeviceAssetPath, ProviderCapabilities, ProviderConfirmation,
    PublishMode, QuotaVisibility, StagedObject,
};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::publication::{AssetRootId, ProviderLocator, PublicationIdentity};

use crate::LocalDirBlobStore;
use crate::proton_drive_cli::{
    Class, Failure, Output, Runner, classify, owner_only_builder, parse_listing, parse_summary,
    parse_trash,
};

pub use crate::proton_drive_cli::CliLimits;

/// The remote folder every asset root lives under.
const REMOTE_BASE: &str = "/my-files/Omnifrons";

/// The Proton Drive CLI as a heavy-asset provider.
pub struct ProtonDriveCliBlobStore {
    local: LocalDirBlobStore,
    device_root: PathBuf,
    asset_root_id: AssetRootId,
    binary: PathBuf,
    cache_dir: PathBuf,
    approved: Sha256Digest,
    runner: Runner,
}

impl ProtonDriveCliBlobStore {
    /// This adapter's id, as the Catalog record carries it.
    pub const ADAPTER_ID: &'static str = "proton-drive-cli";

    /// The confirmation this adapter declares: a remote listing showing the
    /// object with the committed size.
    pub const CONFIRMATION_KIND: &'static str = "list-with-size";

    /// A provider that sends `local`'s committed copies (at `device_path`,
    /// the path `local` was opened over) to Proton Drive under
    /// `asset_root_id`, through the CLI at `binary`, an absolute path the
    /// caller has approved. `cache_dir` is the CLI's cache, data and log
    /// directory (`PROTON_DRIVE_CACHE_DIR`) and this adapter's download
    /// scratch; it is created owner-only on first use.
    ///
    /// `approved` is the SHA-256 the approval of `binary` recorded. On Linux
    /// the binary is read once into a sealed in-memory copy that must hash
    /// to it, and every call runs that copy: a file put at `binary`'s path
    /// afterwards never runs, and a binary that does not match makes every
    /// call `Unapproved` (the user must re-approve it). Elsewhere the binary
    /// is hashed at first use and again before a spawn when its length or
    /// modification time changed, with the same refusal; it is still spawned
    /// by its path (a residual: docs/threat-model.md, HAR-4).
    ///
    /// `device_path` is a parameter of its own because the committed file's
    /// path is the argument of `upload`, and `LocalDirBlobStore` exposes no
    /// path.
    #[must_use]
    pub fn new(
        binary: PathBuf,
        local: LocalDirBlobStore,
        device_path: &DeviceAssetPath,
        asset_root_id: AssetRootId,
        cache_dir: PathBuf,
        approved: Sha256Digest,
    ) -> Self {
        Self {
            local,
            device_root: device_path.path().to_path_buf(),
            asset_root_id,
            runner: Runner::new(
                binary.clone(),
                cache_dir.clone(),
                CliLimits::default(),
                approved,
            ),
            binary,
            cache_dir,
            approved,
        }
    }

    /// The same provider with other call bounds (a test's).
    #[must_use]
    pub fn with_limits(mut self, limits: CliLimits) -> Self {
        self.runner = Runner::new(
            self.binary.clone(),
            self.cache_dir.clone(),
            limits,
            self.approved,
        );
        self
    }

    /// The publication hex a locator of this adapter names, or `None` for a
    /// foreign one (another adapter's, another asset root's, or anything not
    /// exactly 64 hex characters after the prefix).
    fn parse_locator(&self, locator: &ProviderLocator) -> Option<String> {
        let prefix = format!("{}:{}/", LocalDirBlobStore::ADAPTER_ID, self.asset_root_id);
        let hex = locator.as_str().strip_prefix(&prefix)?;
        PublicationIdentity::from_hex(hex).map(|identity| identity.to_hex())
    }

    /// The committed device copy's path and size, or `NotFound` when it is
    /// gone.
    fn committed(&self, hex: &str) -> Result<(PathBuf, u64), BlobStoreError> {
        let path = self.device_root.join(hex);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok((path, metadata.len())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(BlobStoreError::NotFound)
            }
            Ok(_) | Err(_) => Err(BlobStoreError::ReadFailed),
        }
    }

    fn root_folder(&self) -> String {
        format!("{REMOTE_BASE}/{}", self.asset_root_id)
    }

    fn remote_file(&self, hex: &str) -> String {
        format!("{}/{hex}", self.root_folder())
    }

    /// Run one CLI call. A missing session is `Unprovisioned` whatever the
    /// call was; every other outcome, a non-zero exit included, is the
    /// caller's to interpret.
    fn invoke(&self, args: &[OsString], class: Class) -> Result<Output, BlobStoreError> {
        let output = self.runner.run(args, class)?;
        Self::checked(output)
    }

    /// [`Self::invoke`] for a transfer whose writes under `bound.0` may not
    /// total more than `bound.1` bytes.
    fn invoke_within(
        &self,
        args: &[OsString],
        bound: (&Path, u64),
    ) -> Result<Output, BlobStoreError> {
        Self::checked(self.runner.run_within(args, Class::Transfer, bound)?)
    }

    fn checked(output: Output) -> Result<Output, BlobStoreError> {
        if !output.success() && classify(&output.stderr) == Failure::LoggedOut {
            return Err(BlobStoreError::Unprovisioned);
        }
        Ok(output)
    }

    /// The size the remote listing claims for `hex`: `NotFound` when the
    /// folder or the file is not there, `None` when the file claims no size.
    fn remote_claimed_size(&self, hex: &str) -> Result<Option<u64>, BlobStoreError> {
        let args = filesystem("list", &[OsStr::new(&self.root_folder())]);
        let output = self.invoke(&args, Class::Quick)?;
        if !output.success() {
            return Err(match classify(&output.stderr) {
                Failure::NotFound => BlobStoreError::NotFound,
                _ => BlobStoreError::Unavailable,
            });
        }
        let listing = parse_listing(&output.stdout).ok_or(BlobStoreError::Unavailable)?;
        listing
            .file(hex)
            .map(|file| file.claimed_size)
            .ok_or(BlobStoreError::NotFound)
    }

    /// The device copy when it exists; otherwise the remote copy downloaded
    /// into scratch, bounded by `max_size` when there is one.
    fn open_bounded(
        &self,
        locator: &ProviderLocator,
        max_size: Option<u64>,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        let hex = self
            .parse_locator(locator)
            .ok_or(BlobStoreError::ForeignLocator)?;
        match self.local.open_published(locator) {
            Err(BlobStoreError::NotFound) => {}
            other => return other,
        }
        if let Some(max) = max_size {
            // Before any byte moves: an object that claims more than the
            // bound is never downloaded.
            if self
                .remote_claimed_size(&hex)?
                .is_some_and(|claimed| claimed > max)
            {
                return Err(BlobStoreError::Refused);
            }
        }
        let scratch =
            ScratchDir::create(&self.cache_dir).map_err(|_| BlobStoreError::Unavailable)?;
        let downloaded = self.download(&hex, &scratch.path, max_size)?;
        let file = File::open(downloaded).map_err(|_| BlobStoreError::ReadFailed)?;
        Ok(Box::new(ScratchReader {
            file,
            _scratch: scratch,
        }))
    }
}

/// `["filesystem", command, ...operands, "--json"]` as an argv.
fn filesystem(command: &str, operands: &[&OsStr]) -> Vec<OsString> {
    let mut args = vec![OsString::from("filesystem"), OsString::from(command)];
    args.extend(operands.iter().map(|operand| (*operand).to_os_string()));
    args.push(OsString::from("--json"));
    args
}

impl ProtonDriveCliBlobStore {
    /// Whether the remote folder at `path` exists: a listing that succeeds
    /// says so, a "Node not found" says it does not.
    fn folder_exists(&self, path: &str) -> Result<bool, BlobStoreError> {
        let output = self.invoke(&filesystem("list", &[OsStr::new(path)]), Class::Quick)?;
        if output.success() {
            Ok(true)
        } else if classify(&output.stderr) == Failure::NotFound {
            Ok(false)
        } else {
            Err(BlobStoreError::Unavailable)
        }
    }

    fn create_folder(&self, parent: &str, name: &str) -> Result<(), BlobStoreError> {
        let args = filesystem("create-folder", &[OsStr::new(parent), OsStr::new(name)]);
        if self.invoke(&args, Class::Quick)?.success() {
            Ok(())
        } else {
            Err(BlobStoreError::Unavailable)
        }
    }

    /// Make `/my-files/Omnifrons/<asset root id>` exist, creating a missing
    /// level at a time (the CLI's `create-folder` is not recursive) after a
    /// listing showed it absent.
    fn ensure_root_folder(&self) -> Result<(), BlobStoreError> {
        if !self.folder_exists(REMOTE_BASE)? {
            self.create_folder("/my-files", "Omnifrons")?;
            return self.create_folder(REMOTE_BASE, self.asset_root_id.as_str());
        }
        if !self.folder_exists(&self.root_folder())? {
            self.create_folder(REMOTE_BASE, self.asset_root_id.as_str())?;
        }
        Ok(())
    }

    /// Trash the remote copy of `hex`: `NotFound` when there is none.
    fn trash_remote(&self, hex: &str) -> Result<(), BlobStoreError> {
        let args = filesystem("trash", &[OsStr::new(&self.remote_file(hex))]);
        let output = self.invoke(&args, Class::Quick)?;
        if !output.success() {
            return Err(match classify(&output.stderr) {
                Failure::NotFound => BlobStoreError::NotFound,
                _ => BlobStoreError::Unavailable,
            });
        }
        match parse_trash(&output.stdout) {
            Some(true) => Ok(()),
            _ => Err(BlobStoreError::Unavailable),
        }
    }

    /// Download the remote copy of `hex` into `scratch` and return the file's
    /// path. The summary must show exactly one transferred item.
    ///
    /// With `max_size`, the scratch directory is watched while the CLI runs:
    /// a transfer that writes more than that is killed and refused.
    fn download(
        &self,
        hex: &str,
        scratch: &Path,
        max_size: Option<u64>,
    ) -> Result<PathBuf, BlobStoreError> {
        let mut args = filesystem(
            "download",
            &[OsStr::new(&self.remote_file(hex)), scratch.as_os_str()],
        );
        args.extend([OsString::from("-f"), OsString::from("remove")]);
        let output = match max_size {
            Some(max) => self.invoke_within(&args, (scratch, max))?,
            None => self.invoke(&args, Class::Transfer)?,
        };
        if output.exceeded {
            return Err(BlobStoreError::Refused);
        }
        if !output.success() {
            return Err(match classify(&output.stderr) {
                Failure::NotFound => BlobStoreError::NotFound,
                _ => BlobStoreError::Unavailable,
            });
        }
        match parse_summary(&output.stdout) {
            Some(summary) if summary.failed_items == 0 && summary.transferred_items == 1 => {
                Ok(scratch.join(hex))
            }
            _ => Err(BlobStoreError::Unavailable),
        }
    }
}

/// A fresh owner-only directory under the cache directory, removed with its
/// contents when dropped. Never reuses a name that exists.
struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn create(cache_dir: &Path) -> std::io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        owner_only_builder(true).create(cache_dir)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut last = None;
        for _ in 0..16 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = cache_dir.join(format!(
                "omnifrons-proton-scratch-{}-{nanos}-{n}",
                std::process::id()
            ));
            match owner_only_builder(false).create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no unique scratch name")))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A downloaded copy being read: the scratch directory, and with it the
/// file, goes when the reader does (the file closes first).
struct ScratchReader {
    file: File,
    _scratch: ScratchDir,
}

impl Read for ScratchReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl BlobStorePort for ProtonDriveCliBlobStore {
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            adapter_id: Self::ADAPTER_ID.to_string(),
            publish_mode: PublishMode::Copy,
            confirmation_kind: Self::CONFIRMATION_KIND.to_string(),
            object_limit: None,
            quota_visibility: QuotaVisibility::Unknown,
            native_placeholder: false,
        }
    }

    fn stage(
        &self,
        identity: &PublicationIdentity,
    ) -> Result<Box<dyn StagedObject + '_>, BlobStoreError> {
        self.local.stage(identity)
    }

    /// The device copy when it exists; otherwise the remote copy, downloaded
    /// into an owner-only scratch directory under the cache directory that
    /// goes when the reader is dropped. The bytes are not verified here:
    /// hydration verifies the digest.
    fn open_published(
        &self,
        locator: &ProviderLocator,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        self.open_bounded(locator, None)
    }

    /// [`Self::open_published`] for an object of at most `max_size` bytes:
    /// a remote copy whose listing claims more is refused before any
    /// download, and a download that writes more than `max_size` (a listing
    /// that understated it) is killed with its process group and its scratch
    /// removed. Both are [`BlobStoreError::Refused`].
    fn open_published_within(
        &self,
        locator: &ProviderLocator,
        max_size: u64,
    ) -> Result<Box<dyn Read + '_>, BlobStoreError> {
        self.open_bounded(locator, Some(max_size))
    }

    /// Remove the device copy and trash the remote one. Both are attempted;
    /// the remote "not found" (nothing was uploaded) is the expected state
    /// of a copy discarded before upload and leaves the local result
    /// standing. A local failure is reported first; a remote failure
    /// (`Unprovisioned`, `Unavailable`) is reported after the local copy is
    /// already gone, and a retry then reports the remote part alone.
    fn discard(&self, locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        let hex = self
            .parse_locator(locator)
            .ok_or(BlobStoreError::ForeignLocator)?;
        let local = self.local.discard(locator);
        let remote = self.trash_remote(&hex);
        match (local, remote) {
            (Err(error @ BlobStoreError::WriteFailed), _) => Err(error),
            (_, Ok(())) => Ok(()),
            (local, Err(BlobStoreError::NotFound)) => local,
            (_, Err(error)) => Err(error),
        }
    }

    /// Send the committed device copy to `/my-files/Omnifrons/<asset root
    /// id>/`, creating the folders first. Safe to repeat: a copy already
    /// there with the same content is skipped by the CLI (exit 0), and a
    /// changed one becomes a new revision. Success is never a confirmation.
    ///
    /// A missing session is `Unprovisioned` (on stderr, or in a failed
    /// item's text); a non-zero exit, a failed item, or an unreadable
    /// summary is `Unavailable`.
    fn upload(&self, locator: &ProviderLocator) -> Result<(), BlobStoreError> {
        let hex = self
            .parse_locator(locator)
            .ok_or(BlobStoreError::ForeignLocator)?;
        let (committed, _) = self.committed(&hex)?;
        self.ensure_root_folder()?;
        let mut args = filesystem(
            "upload",
            &[committed.as_os_str(), OsStr::new(&self.root_folder())],
        );
        args.extend(
            ["-f", "create-new-revision", "-d", "skip", "-t"]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.invoke(&args, Class::Transfer)?;
        // A failed item prints its summary and then exits 1, so the summary
        // is read whatever the exit status says.
        let summary = parse_summary(&output.stdout);
        if output.success() {
            return match summary {
                Some(summary)
                    if summary.failed_items == 0
                        && summary.transferred_items + summary.skipped_items >= 1 =>
                {
                    Ok(())
                }
                Some(summary) if summary.failed_for_login() => Err(BlobStoreError::Unprovisioned),
                _ => Err(BlobStoreError::Unavailable),
            };
        }
        match summary {
            Some(summary) if summary.failed_for_login() => Err(BlobStoreError::Unprovisioned),
            _ => Err(BlobStoreError::Unavailable),
        }
    }

    /// `list` of the asset-root folder, and the declared confirmation only
    /// when an entry has a readable name equal to the hex, type `file`, and
    /// a claimed size equal to the committed copy's. A missing folder is
    /// still pending (`None`), not an error.
    fn confirm(
        &self,
        locator: &ProviderLocator,
    ) -> Result<Option<ProviderConfirmation>, BlobStoreError> {
        let hex = self
            .parse_locator(locator)
            .ok_or(BlobStoreError::ForeignLocator)?;
        let (_, size) = self.committed(&hex)?;
        let args = filesystem("list", &[OsStr::new(&self.root_folder())]);
        let output = self.invoke(&args, Class::Quick)?;
        if !output.success() {
            return match classify(&output.stderr) {
                Failure::NotFound => Ok(None),
                _ => Err(BlobStoreError::Unavailable),
            };
        }
        let listing = parse_listing(&output.stdout).ok_or(BlobStoreError::Unavailable)?;
        Ok(listing.has_file(&hex, size).then(|| ProviderConfirmation {
            kind: Self::CONFIRMATION_KIND.to_string(),
        }))
    }
}
