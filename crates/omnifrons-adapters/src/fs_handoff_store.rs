//! `FsHandoffStore`: the real `omnifrons_app::handoff::store::HandoffStore`
//! of the portable-work handoff, modelled on [`crate::FsCheckpointStore`].
//! The shell keeps it at `<app local data dir>/handoffs`, never under a
//! project.
//!
//! **Layout.** `sent/<handoff id>.record` and `received/<handoff id>.record`
//! hold one record per handoff and role (a handoff id is a valid file name
//! on every platform); `<id>.terminal` beside it holds `claimed` or
//! `aborted`; `consent/<key>.consent` holds one consent digest per remote,
//! as 64 hex digits, under a key that is itself a digest.
//!
//! **Atomic replace.** A record or consent goes to a fresh owner-only
//! temporary file in the same directory, is synced, and is renamed over
//! the final name; the directory is synced where the platform allows. A
//! reader sees the old text or the new, never a mix.
//!
//! **A terminal state, once.** The token goes to a synced temporary file
//! that is hard-linked to `<id>.terminal`; a link never replaces a name,
//! so of two terminal states racing exactly one is recorded. On a file
//! system without hard links the final name is created exclusively and
//! written (the first still wins; a token left half-written by a crash
//! reads as `Malformed`, which every caller refuses as it does
//! `Unavailable`, and which the discard may set aside), as the checkpoint
//! store does.
//!
//! **Discard.** [`HandoffStore::discard`] sets a record and its terminal
//! marker aside in `<role>/discarded/<id>.<n>.record` and
//! `<id>.<n>.terminal` (one discard shares one `<n>`), in three steps: hard
//! link the record, hard link the marker, then unlink the record and the
//! marker. A link never replaces a name, and there is no rename or copy
//! fallback: any link failure other than a source already gone is a clean
//! `Unavailable` with nothing moved (the record link already made is
//! removed again), because every supported data directory (ext4, APFS,
//! NTFS) has hard links. A file already gone is not an error, so a repeat
//! is idempotent. One case is not atomic: if unlinking the marker fails
//! after the record was unlinked, the call fails with `Unavailable` and the
//! marker stays in the role's directory without its record. It is invisible
//! to the list, a later `prune` removes it once it falls outside the
//! retained count, and no data is lost, as the discarded
//! copies are complete. Listing and pruning read only the role's own
//! directory, never `discarded/`.
//!
//! **Owner-only.** Directories are `0700` and files `0600` on unix.
//!
//! **Bounded.** A record read takes at most [`FsHandoffStore::MAX_BYTES`].
//! Each terminal state recorded prunes the oldest ended handoffs of its
//! role beyond [`FsHandoffStore::RETAINED`]; a handoff that has not ended
//! is never pruned, so a failed publish keeps its record (HTP-001-R12),
//! and neither is the one whose terminal state was just recorded, so a
//! claim that succeeded stays listed and resumable.
//!
//! No error carries a path: the port's errors are `NotFound`,
//! `Unavailable` (an I/O failure), `Malformed` (a stored file that was read
//! but is not valid text for this version: not UTF-8, over the size cap, or a
//! marker naming no state) and `Concluded`.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_app::handoff::store::{ConsentKey, HandoffStore, HandoffStoreError, Role, Terminal};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::ids::HandoffId;

use crate::fs_snapshot_store::create_owner_only_dir;

/// The process-wide sequence behind temporary names.
static PART_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// The name every temporary file starts with, and its extension.
const TEMPORARY_PREFIX: &str = ".handoff.";
const TEMPORARY_EXTENSION: &str = "part";

/// More than the longest terminal token, so a longer file is not one.
const MAX_TERMINAL_BYTES: u64 = 16;

/// One byte more than a consent digest's hex (64 characters), so a longer
/// file is read no further and is not one.
const MAX_CONSENT_BYTES: u64 = 65;

/// The most directory entries one listing or prune looks at.
const MAX_SCANNED_ENTRIES: usize = 16_384;

/// The handoff store under one directory. Stateless beyond it.
#[derive(Debug, Clone)]
pub struct FsHandoffStore {
    dir: PathBuf,
}

impl FsHandoffStore {
    /// The store's directory name under the application-data directory.
    pub const DIR_NAME: &'static str = "handoffs";
    /// A record's extension.
    pub const RECORD_EXTENSION: &'static str = "record";
    /// A terminal state's extension.
    pub const TERMINAL_EXTENSION: &'static str = "terminal";
    /// A consent digest's extension.
    pub const CONSENT_EXTENSION: &'static str = "consent";
    /// The folder, inside a role's directory, that holds discarded handoffs.
    pub const DISCARDED_DIR: &'static str = "discarded";
    /// The most ended handoffs kept per role.
    pub const RETAINED: usize = 64;
    /// The most bytes a record read takes: a manifest at its entry cap.
    pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

    /// The store at `<app_local_data_dir>/handoffs`.
    #[must_use]
    pub fn under(app_local_data_dir: &Path) -> Self {
        Self {
            dir: app_local_data_dir.join(Self::DIR_NAME),
        }
    }

    /// The store's directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn role_dir(&self, role: Role) -> PathBuf {
        self.dir.join(role.as_str())
    }

    fn file(&self, role: Role, id: &HandoffId, extension: &str) -> PathBuf {
        self.role_dir(role).join(format!("{id}.{extension}"))
    }

    fn consent_file(&self, key: &ConsentKey) -> PathBuf {
        self.dir
            .join("consent")
            .join(format!("{}.{}", key.as_str(), Self::CONSENT_EXTENSION))
    }

    /// The ids under `role` whose file has `extension`, ascending.
    fn ids(&self, role: Role, extension: &str) -> std::io::Result<Vec<HandoffId>> {
        let entries = match std::fs::read_dir(self.role_dir(role)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let suffix = format!(".{extension}");
        let mut ids: Vec<HandoffId> = entries
            .take(MAX_SCANNED_ENTRIES)
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|name| HandoffId::parse(name.strip_suffix(&suffix)?).ok())
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Delete the oldest ended handoffs of `role` beyond [`Self::RETAINED`],
    /// never `spare`: the handoff whose terminal marker was just recorded
    /// stays, whatever its id says about its age, so a claim that just
    /// succeeded is still listed and resumable. Best effort: a file that
    /// cannot be deleted stays for the next prune.
    fn prune(&self, role: Role, spare: &HandoffId) {
        let Ok(ended) = self.ids(role, Self::TERMINAL_EXTENSION) else {
            return;
        };
        let excess = ended.len().saturating_sub(Self::RETAINED);
        for id in ended.iter().filter(|id| *id != spare).take(excess) {
            let _ = std::fs::remove_file(self.file(role, id, Self::RECORD_EXTENSION));
            let _ = std::fs::remove_file(self.file(role, id, Self::TERMINAL_EXTENSION));
        }
    }
}

impl HandoffStore for FsHandoffStore {
    fn save(&self, role: Role, id: &HandoffId, record: &str) -> Result<(), HandoffStoreError> {
        let dir = self.role_dir(role);
        create_owner_only_dir(&dir)
            .and_then(|()| {
                replace_owner_only(
                    &dir,
                    &self.file(role, id, Self::RECORD_EXTENSION),
                    record.as_bytes(),
                )
            })
            .map_err(|_| HandoffStoreError::Unavailable)?;
        sync_dir(&dir);
        Ok(())
    }

    fn load(&self, role: Role, id: &HandoffId) -> Result<String, HandoffStoreError> {
        let file = std::fs::File::open(self.file(role, id, Self::RECORD_EXTENSION))
            .map_err(|error| not_found_or(&error))?;
        let mut text = String::new();
        file.take(Self::MAX_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| malformed_or_unavailable(&error))?;
        if text.len() as u64 > Self::MAX_BYTES {
            return Err(HandoffStoreError::Malformed);
        }
        Ok(text)
    }

    fn list(&self, role: Role) -> Result<Vec<HandoffId>, HandoffStoreError> {
        self.ids(role, Self::RECORD_EXTENSION)
            .map_err(|_| HandoffStoreError::Unavailable)
    }

    fn terminal(&self, role: Role, id: &HandoffId) -> Result<Option<Terminal>, HandoffStoreError> {
        std::fs::metadata(self.file(role, id, Self::RECORD_EXTENSION))
            .map_err(|error| not_found_or(&error))?;
        read_terminal(&self.file(role, id, Self::TERMINAL_EXTENSION))
    }

    fn record_terminal(
        &self,
        role: Role,
        id: &HandoffId,
        terminal: Terminal,
    ) -> Result<(), HandoffStoreError> {
        std::fs::metadata(self.file(role, id, Self::RECORD_EXTENSION))
            .map_err(|error| not_found_or(&error))?;
        let target = self.file(role, id, Self::TERMINAL_EXTENSION);
        let dir = self.role_dir(role);
        let linked = link_owner_only(&dir, &target, terminal.as_str().as_bytes())
            .map_err(|_| HandoffStoreError::Unavailable)?;
        if linked {
            sync_dir(&dir);
            self.prune(role, id);
            return Ok(());
        }
        match read_terminal(&target)? {
            Some(existing) if existing == terminal => Ok(()),
            Some(existing) => Err(HandoffStoreError::Concluded(existing)),
            None => Err(HandoffStoreError::Unavailable),
        }
    }

    fn discard(&self, role: Role, id: &HandoffId) -> Result<(), HandoffStoreError> {
        let record = self.file(role, id, Self::RECORD_EXTENSION);
        let marker = self.file(role, id, Self::TERMINAL_EXTENSION);
        let (record_there, marker_there) = (present(&record)?, present(&marker)?);
        if !record_there && !marker_there {
            return Ok(());
        }
        let dir = self.role_dir(role).join(Self::DISCARDED_DIR);
        create_owner_only_dir(&dir).map_err(|_| HandoffStoreError::Unavailable)?;
        let suffix = free_discard_suffix(&dir, id)?;
        let name = |extension: &str| dir.join(format!("{id}.{suffix}.{extension}"));
        let (record_aside, marker_aside) =
            (name(Self::RECORD_EXTENSION), name(Self::TERMINAL_EXTENSION));
        // Link both files before unlinking either, so that a failure to
        // link anything leaves the store as it was.
        let record_linked = record_there && link_aside(&record, &record_aside)?;
        let marker_linked = if marker_there {
            match link_aside(&marker, &marker_aside) {
                Ok(linked) => linked,
                Err(error) => {
                    if record_linked {
                        let _ = std::fs::remove_file(&record_aside);
                    }
                    return Err(error);
                }
            }
        } else {
            false
        };
        if record_linked && let Err(error) = unlink(&record) {
            let _ = std::fs::remove_file(&record_aside);
            if marker_linked {
                let _ = std::fs::remove_file(&marker_aside);
            }
            return Err(error);
        }
        // A failure here strands the marker beside the listing: it is
        // invisible to `list`, a later `prune` removes it once it falls
        // outside the retained count, and the discarded copies
        // are complete.
        if marker_linked {
            unlink(&marker)?;
        }
        sync_dir(&dir);
        sync_dir(&self.role_dir(role));
        Ok(())
    }

    /// The granted digest, read only up to [`MAX_CONSENT_BYTES`]: a file
    /// that is longer, or is not exactly a digest's hex, is `Malformed`.
    fn consent(&self, key: &ConsentKey) -> Result<Option<Sha256Digest>, HandoffStoreError> {
        let file = match std::fs::File::open(self.consent_file(key)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(HandoffStoreError::Unavailable),
        };
        let mut text = String::new();
        file.take(MAX_CONSENT_BYTES)
            .read_to_string(&mut text)
            .map_err(|error| malformed_or_unavailable(&error))?;
        Sha256Digest::from_hex(&text)
            .filter(|digest| digest.to_hex() == text)
            .map(Some)
            .ok_or(HandoffStoreError::Malformed)
    }

    fn save_consent(
        &self,
        key: &ConsentKey,
        digest: &Sha256Digest,
    ) -> Result<(), HandoffStoreError> {
        let dir = self.dir.join("consent");
        create_owner_only_dir(&dir)
            .and_then(|()| {
                replace_owner_only(&dir, &self.consent_file(key), digest.to_hex().as_bytes())
            })
            .map_err(|_| HandoffStoreError::Unavailable)?;
        sync_dir(&dir);
        Ok(())
    }
}

/// Whether a file exists at `path`; a failure to tell is `Unavailable`.
fn present(path: &Path) -> Result<bool, HandoffStoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(HandoffStoreError::Unavailable),
    }
}

/// The most discards of one handoff a folder is searched for a free name.
const MAX_DISCARD_SUFFIX: u32 = 10_000;

/// The least counter for which neither `<id>.<n>.record` nor
/// `<id>.<n>.terminal` exists in `dir`, so one discard shares one suffix.
fn free_discard_suffix(dir: &Path, id: &HandoffId) -> Result<u32, HandoffStoreError> {
    for suffix in 0..MAX_DISCARD_SUFFIX {
        let taken = [
            FsHandoffStore::RECORD_EXTENSION,
            FsHandoffStore::TERMINAL_EXTENSION,
        ]
        .iter()
        .try_fold(false, |taken, extension| {
            present(&dir.join(format!("{id}.{suffix}.{extension}"))).map(|there| taken || there)
        })?;
        if !taken {
            return Ok(suffix);
        }
    }
    Err(HandoffStoreError::Unavailable)
}

/// Hard-link `from` to the new name `to`, which never replaces a file:
/// `Ok(true)` when linked, `Ok(false)` when `from` is already gone. Any other
/// failure, including a file system without hard links, is `Unavailable`
/// with nothing linked; there is no copy or rename fallback.
fn link_aside(from: &Path, to: &Path) -> Result<bool, HandoffStoreError> {
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(HandoffStoreError::Unavailable),
    }
}

/// Remove `path`; a file already gone is not an error.
fn unlink(path: &Path) -> Result<(), HandoffStoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(HandoffStoreError::Unavailable),
    }
}

/// The terminal state the file at `path` holds, `None` without a file.
fn read_terminal(path: &Path) -> Result<Option<Terminal>, HandoffStoreError> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(HandoffStoreError::Unavailable),
    };
    let mut token = String::new();
    file.take(MAX_TERMINAL_BYTES)
        .read_to_string(&mut token)
        .map_err(|error| malformed_or_unavailable(&error))?;
    Terminal::parse(&token)
        .map(Some)
        .ok_or(HandoffStoreError::Malformed)
}

/// A read that found bytes that are not UTF-8 read a malformed file; any
/// other failure is the store's.
fn malformed_or_unavailable(error: &std::io::Error) -> HandoffStoreError {
    if error.kind() == std::io::ErrorKind::InvalidData {
        HandoffStoreError::Malformed
    } else {
        HandoffStoreError::Unavailable
    }
}

fn not_found_or(error: &std::io::Error) -> HandoffStoreError {
    if error.kind() == std::io::ErrorKind::NotFound {
        HandoffStoreError::NotFound
    } else {
        HandoffStoreError::Unavailable
    }
}

/// Exclusive-create, owner-only open options.
fn owner_only_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// A fresh owner-only temporary file in `dir` holding `bytes`, synced.
fn write_temporary(dir: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let sequence = PART_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        "{TEMPORARY_PREFIX}{}-{sequence}.{TEMPORARY_EXTENSION}",
        std::process::id()
    ));
    let mut file = owner_only_options().open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_data());
    drop(file);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(temp)
}

/// Write `bytes` to a temporary file in `dir` and rename it over `target`.
fn replace_owner_only(dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = write_temporary(dir, bytes)?;
    let renamed = std::fs::rename(&temp, target);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

/// Write `bytes` to a temporary file in `dir` and hard-link it to
/// `target`: `true` once linked, `false` when `target` exists. Without
/// hard links, `target` is created exclusively and written instead.
fn link_owner_only(dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let temp = write_temporary(dir, bytes)?;
    let linked = match std::fs::hard_link(&temp, target) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => create_owner_only(target, bytes),
    };
    let _ = std::fs::remove_file(&temp);
    linked
}

/// Create `target` exclusively and write `bytes`: `false` when it exists.
/// A failed write removes it, so nothing is recorded.
fn create_owner_only(target: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let mut file = match owner_only_options().open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(target);
        return Err(error);
    }
    file.sync_all()?;
    Ok(true)
}

/// Sync `dir` so a rename survives a crash. Best effort.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}
