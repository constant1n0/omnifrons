//! `FsCheckpointStore`: the real `omnifrons_app::switch::CheckpointStore`
//! of the same-device switch (checkpoint-and-restart switching). The shell
//! keeps it at `<app local data dir>/switch-checkpoints`, beside the
//! harness logs and never under a project: a checkpoint under the
//! workspace would land in the very inventory it records.
//!
//! **One file per checkpoint.** A sealed text is `<id>.checkpoint`, with
//! the id `checkpoint-<unix seconds>-<counter>`, a valid
//! [`CheckpointId`]: the counter is process-wide, and the final name is
//! reserved with an exclusive create first, so a save never replaces an
//! earlier checkpoint, even one a previous process wrote in the same
//! second. The text then goes to a sibling temporary file, synced, and
//! renamed over the reservation, and the directory is synced where the
//! platform allows.
//!
//! **A terminal outcome.** The outcome of a switch is its token
//! (`claimed`, `uncertain` or `aborted`) in the sibling `<id>.outcome`,
//! written once and never replaced: the token goes to a synced temporary
//! file, which is then hard-linked to the final name. A hard link fails
//! when the name exists (on Linux, macOS and NTFS alike), so of two
//! outcomes racing on one switch exactly one is linked, atomically, and a
//! reader sees a whole token or none. On a filesystem without hard links
//! (FAT, exFAT, some network or FUSE mounts) a link that fails for any
//! reason but a taken name falls back to creating the final name
//! exclusively (`create_new`) and writing the token into it: the first
//! outcome still wins, but a reader may briefly see a half-written token,
//! which is not one and so reads as `Unavailable`, failing closed. A write
//! that fails there removes the file, and nothing is recorded; a sync that
//! fails after a whole write keeps it, since another recorder may already
//! have been answered from it, and only tells this recorder `Unavailable`.
//! So does a directory sync that fails once the outcome is linked: the
//! link stays, and any later record, the same outcome or a different one,
//! syncs the directory again before it is answered: the same one is then
//! acknowledged and a different one refused with `Concluded`, and while the
//! sync still fails both are `Unavailable`, so an outcome the store
//! reported is eventually durable (#333).
//! A crash during that write, or on Windows a reader holding the file open
//! when a failed write removes it, leaves a partial token, which reads as
//! `Unavailable` until the checkpoint is pruned. A link or create that
//! finds the name taken reads the token there: the same outcome is
//! acknowledged, another is refused with `Concluded`, and a token that is
//! not one is `Unavailable` and stays. The temporary file is removed once
//! linked, created or refused; a crash before that leaves it, and a later
//! save reclaims it once stale, as it does every temporary file.
//!
//! **A started mark.** Before the shell spawns a target it marks the switch
//! started (`CheckpointStore::mark_started`): the token `started` in the
//! sibling `<id>.started`, written exactly as an outcome is (a synced
//! temporary file hard-linked to the final name, the same fallback without
//! hard links), so a reader sees the whole token or no file, and marking
//! again is acknowledged. The mark is never removed but with its
//! checkpoint, so an interruption after the spawn and before the outcome
//! leaves it behind, and `is_started` then says the target may have run. A
//! file that is not the token reads as `Unavailable`, failing closed.
//!
//! **Owner-only.** The directory is `0700` and every file `0600` on unix
//! (Windows keeps the default ACLs of the user's data directory).
//!
//! **Bounded.** Only the newest [`FsCheckpointStore::RETAINED`]
//! checkpoints are kept: each save prunes the oldest, with their outcome and
//! started files, but never the checkpoint it has just written. Oldest is by the
//! numbers of the id, seconds then counter, except that an id dated more
//! than five minutes after the time now (written while the clock ran
//! ahead, before it was set back) counts as older than every other id: a
//! lasting rewind then prunes the future-dated checkpoints first instead
//! of every save made after it, while a clock stepped back by less than
//! that orders every id by its numbers, so prune still deletes the oldest
//! and never one of the recent checkpoints. The ids keep their format, so
//! a checkpoint stored by an earlier version is ordered the same way. Only
//! a name the store writes is counted or pruned:
//! `checkpoint-<seconds>-<counter>.checkpoint`, each
//! number in plain decimal (ASCII digits, no sign, no leading zero but for
//! `0` itself, within `u64`). A name of another shape is not ours and is
//! left alone. A load reads at most [`FsCheckpointStore::MAX_BYTES`].
//!
//! **Reservations.** A save reserves its name with an empty
//! `<id>.checkpoint` before the sealed text replaces it, so an empty file
//! is no checkpoint yet: [`CheckpointStore::list`] skips it, and a later
//! save removes one last modified over an hour ago (a crash between the
//! reserve and the replace left it), as it does a stale temporary file.
//! Only an empty file named as a checkpoint is removed that way; a
//! non-empty one, malformed or not, is never.
//!
//! **Listing.** [`CheckpointStore::list`] gives the checkpoints newest first,
//! in the reverse of the order prune deletes in. Only a regular file
//! (`symlink_metadata`, so no symlink) named as the store writes it is
//! listed, within the same scan cap; a directory that does not exist yet
//! lists none. It reads nothing but the directory's entries, and an entry
//! the directory read cannot give fails the listing as `Unavailable`
//! rather than shortening it.
//!
//! No error carries a path: the port's errors are `NotFound`,
//! `Unavailable` and `Concluded`.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use omnifrons_app::switch::{CheckpointId, CheckpointStore, CheckpointStoreError, SwitchOutcome};

use crate::fs_snapshot_store::create_owner_only_dir;

/// The process-wide counter behind checkpoint ids.
static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The process-wide sequence behind temporary names.
static PART_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// The name every temporary file starts with, and its extension.
const TEMPORARY_PREFIX: &str = ".checkpoint.";
const TEMPORARY_EXTENSION: &str = "part";

/// How old a temporary file must be before a later save removes it: a
/// crash between the temporary write and its rename or link, or between
/// a link and the temporary file's removal, leaves one.
const STALE_TEMPORARY_AGE: Duration = Duration::from_hours(1);

/// How many names one save tries before giving up.
const MAX_RESERVATION_ATTEMPTS: u32 = 1_000;

/// The most directory entries one prune looks at.
const MAX_SCANNED_ENTRIES: usize = 4096;

/// The most bytes an outcome read takes: more than the longest token, so a
/// longer file is seen as not a token rather than cut to one.
const MAX_OUTCOME_BYTES: u64 = 16;

/// The token a started mark holds.
const STARTED_TOKEN: &[u8] = b"started";

/// Every outcome, so its token can be read back.
const OUTCOMES: [SwitchOutcome; 3] = [
    SwitchOutcome::Claimed,
    SwitchOutcome::Uncertain,
    SwitchOutcome::Aborted,
];

/// The checkpoint store under one directory. Stateless beyond it: every
/// call re-reads the directory, which is created owner-only on the first
/// save.
#[derive(Debug, Clone)]
pub struct FsCheckpointStore {
    dir: PathBuf,
}

impl FsCheckpointStore {
    /// The store's directory name under the application-data directory.
    pub const DIR_NAME: &'static str = "switch-checkpoints";
    /// A sealed checkpoint's extension.
    pub const EXTENSION: &'static str = "checkpoint";
    /// An outcome file's extension.
    pub const OUTCOME_EXTENSION: &'static str = "outcome";
    /// A started mark's extension.
    pub const STARTED_EXTENSION: &'static str = "started";
    /// The most checkpoints kept.
    pub const RETAINED: usize = 16;
    /// The most bytes a load reads.
    pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

    /// The store at `<app_local_data_dir>/switch-checkpoints`.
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

    fn file(&self, id: &CheckpointId, extension: &str) -> PathBuf {
        self.dir.join(format!("{id}.{extension}"))
    }

    /// Create the first free id's file exclusively, owner-only.
    fn reserve(&self) -> std::io::Result<(CheckpointId, PathBuf)> {
        let seconds = unix_seconds();
        for _ in 0..MAX_RESERVATION_ATTEMPTS {
            let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
            let id = CheckpointId::new(format!("checkpoint-{seconds}-{counter}"))
                .map_err(|_| std::io::Error::other("invalid checkpoint id"))?;
            let path = self.file(&id, Self::EXTENSION);
            match owner_only_options().open(&path) {
                Ok(_) => return Ok((id, path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::other("no free checkpoint id"))
    }

    fn save_text(&self, sealed: &str) -> std::io::Result<CheckpointId> {
        create_owner_only_dir(&self.dir)?;
        let (id, reserved) = self.reserve()?;
        if let Err(error) = replace_owner_only(&self.dir, &reserved, sealed.as_bytes()) {
            let _ = std::fs::remove_file(&reserved);
            return Err(error);
        }
        sync_dir(&self.dir);
        self.prune(&id);
        reclaim_stale_temporaries(&self.dir);
        Ok(id)
    }

    /// Delete the oldest checkpoints beyond [`Self::RETAINED`], in
    /// [`retention_order`], with their outcome files, never `fresh`: the
    /// one this save has just written can sort oldest (beside others of the
    /// same second whose counter ran further, in another process), and the
    /// oldest other is deleted in its place. Best effort: a file that
    /// cannot be deleted is left for the next save.
    ///
    /// The time now is read after the listing: every checkpoint listed was
    /// dated before it was created, so one that another save writes
    /// meanwhile is never taken for future-dated unless the clock is set
    /// back in between, by more than the margin.
    fn prune(&self, fresh: &CheckpointId) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut checkpoints: Vec<((u64, u64), String)> = entries
            .take(MAX_SCANNED_ENTRIES)
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|name| {
                let stem = name.strip_suffix(&format!(".{}", Self::EXTENSION))?;
                Some((order_key(stem)?, stem.to_string()))
            })
            .collect();
        let now = unix_seconds();
        checkpoints.sort_by_key(|&(key, _)| retention_order(key, now));
        let excess = checkpoints.len().saturating_sub(Self::RETAINED);
        let others = checkpoints
            .into_iter()
            .filter(|(_, stem)| stem.as_str() != fresh.as_str());
        for (_, stem) in others.take(excess) {
            let _ = std::fs::remove_file(self.dir.join(format!("{stem}.{}", Self::EXTENSION)));
            let _ =
                std::fs::remove_file(self.dir.join(format!("{stem}.{}", Self::OUTCOME_EXTENSION)));
            let _ =
                std::fs::remove_file(self.dir.join(format!("{stem}.{}", Self::STARTED_EXTENSION)));
        }
    }
}

impl CheckpointStore for FsCheckpointStore {
    fn save(&self, sealed: &str) -> Result<CheckpointId, CheckpointStoreError> {
        self.save_text(sealed)
            .map_err(|_| CheckpointStoreError::Unavailable)
    }

    fn load(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError> {
        let file = std::fs::File::open(self.file(id, Self::EXTENSION))
            .map_err(|error| not_found_or(&error))?;
        let mut text = String::new();
        file.take(Self::MAX_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|_| CheckpointStoreError::Unavailable)?;
        if text.len() as u64 > Self::MAX_BYTES {
            return Err(CheckpointStoreError::Unavailable);
        }
        Ok(text)
    }

    fn outcome(&self, id: &CheckpointId) -> Result<Option<SwitchOutcome>, CheckpointStoreError> {
        std::fs::metadata(self.file(id, Self::EXTENSION)).map_err(|error| not_found_or(&error))?;
        read_outcome(&self.file(id, Self::OUTCOME_EXTENSION))
    }

    fn record_outcome(
        &self,
        id: &CheckpointId,
        outcome: SwitchOutcome,
    ) -> Result<(), CheckpointStoreError> {
        self.record_outcome_with(id, outcome, OutcomeSteps::REAL)
    }

    fn mark_started(&self, id: &CheckpointId) -> Result<(), CheckpointStoreError> {
        self.mark_started_with(id, OutcomeSteps::REAL)
    }

    fn is_started(&self, id: &CheckpointId) -> Result<bool, CheckpointStoreError> {
        std::fs::metadata(self.file(id, Self::EXTENSION)).map_err(|error| not_found_or(&error))?;
        read_started(&self.file(id, Self::STARTED_EXTENSION))
    }

    fn list(&self) -> Result<Vec<CheckpointId>, CheckpointStoreError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(CheckpointStoreError::Unavailable),
        };
        let suffix = format!(".{}", Self::EXTENSION);
        let mut checkpoints: Vec<((u64, u64), CheckpointId)> = Vec::new();
        for entry in entries.take(MAX_SCANNED_ENTRIES) {
            // An entry the directory read could not give is a read that
            // failed part way: an error, never a silently shorter list.
            let entry = entry.map_err(|_| CheckpointStoreError::Unavailable)?;
            // A regular file only: `symlink_metadata` does not follow a
            // link, and a directory or a link is never a checkpoint. A file
            // of no bytes is a reservation a save has not sealed yet (or
            // one a crash left): not a checkpoint, so not listed.
            if !std::fs::symlink_metadata(entry.path())
                .is_ok_and(|metadata| metadata.file_type().is_file() && metadata.len() > 0)
            {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Some(stem) = name.strip_suffix(&suffix) else {
                continue;
            };
            // Only a name the store writes, as prune counts it: one that
            // has a place in the order.
            let (Some(key), Ok(id)) = (order_key(stem), CheckpointId::new(stem)) else {
                continue;
            };
            checkpoints.push((key, id));
        }
        let now = unix_seconds();
        checkpoints.sort_by_key(|&(key, _)| std::cmp::Reverse(retention_order(key, now)));
        Ok(checkpoints.into_iter().map(|(_, id)| id).collect())
    }
}

/// The step that hard-links a temporary file to its final name.
type Link = fn(&Path, &Path) -> std::io::Result<()>;
/// The step that writes the token into the final name the fallback created.
type WriteStep = fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>;
/// The step that syncs the final name the fallback created.
type SyncStep = fn(&std::fs::File) -> std::io::Result<()>;

/// The filesystem steps an outcome record takes: the real ones, or
/// stand-ins a unit test injects.
#[derive(Clone, Copy)]
struct OutcomeSteps {
    link: Link,
    write: WriteStep,
    sync: SyncStep,
    /// The directory sync that makes an outcome's or a started mark's entry
    /// durable.
    sync_dir: DirSyncStep,
}

/// The step that syncs the store's directory.
type DirSyncStep = fn(&Path) -> std::io::Result<()>;

impl OutcomeSteps {
    const REAL: Self = Self {
        link: |original, link| std::fs::hard_link(original, link),
        write: |file, bytes| file.write_all(bytes),
        sync: |file| file.sync_all(),
        sync_dir: try_sync_dir,
    };
}

impl FsCheckpointStore {
    /// [`CheckpointStore::record_outcome`] through `steps`.
    fn record_outcome_with(
        &self,
        id: &CheckpointId,
        outcome: SwitchOutcome,
        steps: OutcomeSteps,
    ) -> Result<(), CheckpointStoreError> {
        std::fs::metadata(self.file(id, Self::EXTENSION)).map_err(|error| not_found_or(&error))?;
        let target = self.file(id, Self::OUTCOME_EXTENSION);
        // An outcome is answered once its entry is durable: a directory that
        // cannot be synced answers `Unavailable`, as a started mark's does,
        // so a power loss never takes away an outcome that was reported. The
        // link stays, and the same outcome again is synced again, then
        // acknowledged.
        let durable = || (steps.sync_dir)(&self.dir).map_err(|_| CheckpointStoreError::Unavailable);
        // An outcome already recorded is found by reading alone, so a
        // directory that takes no new file (a full or read-only volume)
        // still answers it; only a missing one is linked, and a recorder
        // that loses the race finds the winner's below.
        let mut existing = read_outcome(&target)?;
        if existing.is_none() {
            let linked = link_owner_only(&self.dir, &target, outcome.as_str().as_bytes(), steps)
                .map_err(|_| CheckpointStoreError::Unavailable)?;
            if linked {
                return durable();
            }
            existing = read_outcome(&target)?;
        }
        match existing {
            Some(existing) if existing == outcome => durable(),
            // The first outcome stands, but the refusal is answered only
            // once its entry is durable too: whoever touches an outcome
            // whose directory sync failed (#333) syncs it again, so it is
            // eventually durable. Until then the refusal is `Unavailable`.
            Some(existing) => durable().and(Err(CheckpointStoreError::Concluded(existing))),
            // Taken when linked or created, gone since: a prune, or a
            // fallback create whose write failed, removed it, so what it
            // held is unknown.
            None => Err(CheckpointStoreError::Unavailable),
        }
    }
}

impl FsCheckpointStore {
    /// [`CheckpointStore::mark_started`] through `steps`: the same atomic
    /// link as an outcome, whose result is the mark either way (linked now,
    /// or already there), once what is there reads as the token.
    fn mark_started_with(
        &self,
        id: &CheckpointId,
        steps: OutcomeSteps,
    ) -> Result<(), CheckpointStoreError> {
        std::fs::metadata(self.file(id, Self::EXTENSION)).map_err(|error| not_found_or(&error))?;
        let target = self.file(id, Self::STARTED_EXTENSION);
        let linked = link_owner_only(&self.dir, &target, STARTED_TOKEN, steps)
            .map_err(|_| CheckpointStoreError::Unavailable)?;
        // Taken when linked, or gone since.
        if !linked && !read_started(&target)? {
            return Err(CheckpointStoreError::Unavailable);
        }
        // The spawn this mark guards waits for its entry to be durable: a
        // directory that cannot be synced answers `Unavailable`, so nothing
        // is spawned on a mark a power loss could take away (Codex review of
        // #311). A mark already there is synced again for the same reason.
        (steps.sync_dir)(&self.dir).map_err(|_| CheckpointStoreError::Unavailable)
    }
}

/// Whether a started mark is at `path`: `false` with nothing there.
///
/// Any mark counts, the token or not: a mark cut short by a crash mid-write
/// (on a filesystem without hard links it is created, then written) was
/// still begun before the spawn it guards, so reading it as started costs
/// at worst an `uncertain` restart, never a checkpoint stuck unreadable.
///
/// # Errors
///
/// `Unavailable` when whether anything is there cannot be told.
fn read_started(path: &Path) -> Result<bool, CheckpointStoreError> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(CheckpointStoreError::Unavailable),
    }
}

/// The outcome whose token the file at `path` holds, or `None` with no
/// file there.
///
/// # Errors
///
/// `Unavailable` when it cannot be read, or holds anything but a token.
fn read_outcome(path: &Path) -> Result<Option<SwitchOutcome>, CheckpointStoreError> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CheckpointStoreError::Unavailable),
    };
    let mut token = Vec::new();
    file.take(MAX_OUTCOME_BYTES)
        .read_to_end(&mut token)
        .map_err(|_| CheckpointStoreError::Unavailable)?;
    OUTCOMES
        .into_iter()
        .find(|outcome| outcome.as_str().as_bytes() == token.as_slice())
        .map(Some)
        .ok_or(CheckpointStoreError::Unavailable)
}

/// `NotFound` for a missing file, `Unavailable` for any other failure.
fn not_found_or(error: &std::io::Error) -> CheckpointStoreError {
    if error.kind() == std::io::ErrorKind::NotFound {
        CheckpointStoreError::NotFound
    } else {
        CheckpointStoreError::Unavailable
    }
}

/// The unix second now: the clock every checkpoint id is dated by, and the
/// one prune tells a future-dated id by.
fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

/// The numbers of a checkpoint id `checkpoint-<seconds>-<counter>` as the
/// store writes it, or `None` for any other name: see [`store_number`].
fn order_key(stem: &str) -> Option<(u64, u64)> {
    let rest = stem.strip_prefix("checkpoint-")?;
    let (seconds, counter) = rest.split_once('-')?;
    Some((store_number(seconds)?, store_number(counter)?))
}

/// `text` as a number the store writes with `{}`: ASCII digits only, at
/// least one, no sign, no leading zero unless it is `0` itself, within
/// `u64`. `u64::from_str` alone would take `+1` and `007`, names the store
/// never writes.
fn store_number(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if canonical { text.parse().ok() } else { None }
}

/// How far past the time now an id's seconds may run and still count as
/// present: a clock stepped back by less than this orders the ids written
/// before the step by their numbers, as if it had not moved.
const FUTURE_MARGIN_SECONDS: u64 = 300;

/// The order prune deletes in, oldest first: an id dated more than
/// [`FUTURE_MARGIN_SECONDS`] after `now` before every other id, and either
/// group by seconds then counter. The store writes each `(seconds,
/// counter)` under one name, so no two checkpoints tie.
fn retention_order((seconds, counter): (u64, u64), now: u64) -> (bool, u64, u64) {
    let present = seconds <= now.saturating_add(FUTURE_MARGIN_SECONDS);
    (present, seconds, counter)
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

/// Write `bytes` to a fresh owner-only temporary file in `dir`, sync it,
/// and give back its path: a name [`reclaim_stale_temporaries`] reclaims.
/// The file is removed when the write fails.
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

/// Write `bytes` to a fresh owner-only temporary file in `dir`, sync it,
/// and rename it over `target`. The temporary file is removed on failure.
fn replace_owner_only(dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = write_temporary(dir, bytes)?;
    let renamed = std::fs::rename(&temp, target);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

/// Write `bytes` to a fresh owner-only temporary file in `dir`, sync it,
/// and hard-link it to `target`, which a hard link never replaces: `true`
/// once linked, `false` when `target` already exists. A link that fails
/// for another reason (a filesystem without hard links: FAT, exFAT, some
/// network or FUSE mounts) falls back to [`create_owner_only`], exclusive
/// too. The temporary file is removed on every path; the link keeps the
/// content.
fn link_owner_only(
    dir: &Path,
    target: &Path,
    bytes: &[u8],
    steps: OutcomeSteps,
) -> std::io::Result<bool> {
    let temp = write_temporary(dir, bytes)?;
    let linked = match (steps.link)(&temp, target) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => create_owner_only(target, bytes, steps),
    };
    let _ = std::fs::remove_file(&temp);
    linked
}

/// Create `target` exclusively, owner-only, write `bytes` to it and sync
/// it: `true` once written and synced, `false` when `target` already
/// exists. Until the write ends a reader sees a partial token, which is not
/// a token (none is a prefix of another), so no recorder can be answered
/// from it: a file whose write fails is removed, and nothing is recorded.
/// Once the token is whole another recorder may have read it and been
/// answered, so a sync that fails then keeps the file and is an error: the
/// recorder does not know the outcome is durable, and no one is
/// contradicted.
fn create_owner_only(target: &Path, bytes: &[u8], steps: OutcomeSteps) -> std::io::Result<bool> {
    let mut file = match owner_only_options().open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    if let Err(error) = (steps.write)(&mut file, bytes) {
        drop(file);
        let _ = std::fs::remove_file(target);
        return Err(error);
    }
    (steps.sync)(&file)?;
    Ok(true)
}

/// Whether `entry`, named `name`, is a reservation no sealed text replaced:
/// a regular file of no bytes, named as the store writes a checkpoint.
/// Nothing else is one, so nothing else is ever reclaimed as one.
fn is_empty_reservation(entry: &std::fs::DirEntry, name: &str) -> bool {
    name.strip_suffix(&format!(".{}", FsCheckpointStore::EXTENSION))
        .is_some_and(|stem| order_key(stem).is_some())
        && std::fs::symlink_metadata(entry.path())
            .is_ok_and(|metadata| metadata.file_type().is_file() && metadata.len() == 0)
}

/// Remove temporary files, and reservations no sealed text replaced, in
/// `dir` last modified over [`STALE_TEMPORARY_AGE`] ago: a save seals a
/// reservation within moments, so one that old was left by a crash between
/// the reserve and the replace. A fresh one may belong to a save in
/// progress, so it stays.
fn reclaim_stale_temporaries(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.take(MAX_SCANNED_ENTRIES).flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_temporary = name.starts_with(TEMPORARY_PREFIX)
            && name.ends_with(&format!(".{TEMPORARY_EXTENSION}"));
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > STALE_TEMPORARY_AGE);
        if stale && (is_temporary || is_empty_reservation(&entry, &name)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Sync `dir` so a rename survives a crash. Best effort: not every
/// platform can open a directory.
/// Sync `dir` so the entries just linked in it are durable; on platforms
/// without a directory sync there is nothing to do.
///
/// # Errors
///
/// The directory cannot be opened or synced.
// The step's signature is fixed by [`DirSyncStep`]; off Unix it cannot fail.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn try_sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    //! The outcome record on a filesystem without hard links, and its
    //! fallback's failing write or sync, through injected steps: the
    //! integration tests reach only the real ones. And the retention
    //! order's margin at its exact bounds, which a test against the real
    //! clock cannot pin.

    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{CheckpointStore as _, CheckpointStoreError, FsCheckpointStore, Path, PathBuf};
    use super::{FUTURE_MARGIN_SECONDS, Link, OutcomeSteps, SwitchOutcome, retention_order};

    /// A drop-guard temp directory, outside the worktree.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-checkpoint-store-unit-{}-{label}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }

        fn store(&self) -> FsCheckpointStore {
            FsCheckpointStore::under(&self.0)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The link step of a Linux FAT or exFAT mount: the VFS refuses a link
    /// on a filesystem without one with `EPERM`.
    fn permission_denied(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(ErrorKind::PermissionDenied.into())
    }

    /// The link step of a macOS FAT mount, which answers `ENOTSUP`.
    fn unsupported(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(ErrorKind::Unsupported.into())
    }

    const FAILING_LINKS: [(&str, Link); 2] = [
        ("permission-denied", permission_denied),
        ("unsupported", unsupported),
    ];

    /// The real steps but `link`.
    fn linking(link: Link) -> OutcomeSteps {
        OutcomeSteps {
            link,
            ..OutcomeSteps::REAL
        }
    }

    /// The names in `store`'s directory: the checkpoint and its outcome,
    /// and any temporary file left over.
    fn names(store: &FsCheckpointStore) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(store.dir())
            .expect("list the store")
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
    fn without_hard_links_the_first_outcome_is_created_exclusively_and_still_wins() {
        for (label, link) in FAILING_LINKS {
            let temp = TempDir::new(label);
            let store = temp.store();
            let id = store.save("sealed").expect("save");

            assert_eq!(
                store.record_outcome_with(&id, SwitchOutcome::Claimed, linking(link)),
                Ok(()),
                "{label}: a link that fails falls back to an exclusive create"
            );
            assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Claimed)));
            assert_eq!(
                store.record_outcome_with(&id, SwitchOutcome::Claimed, linking(link)),
                Ok(()),
                "{label}: the same outcome again is acknowledged"
            );
            assert_eq!(
                store.record_outcome_with(&id, SwitchOutcome::Aborted, linking(link)),
                Err(CheckpointStoreError::Concluded(SwitchOutcome::Claimed)),
                "{label}: another outcome is refused with the first"
            );
            let outcome_file = store.file(&id, FsCheckpointStore::OUTCOME_EXTENSION);
            assert_eq!(
                std::fs::read_to_string(outcome_file).expect("outcome"),
                "claimed"
            );
            assert_eq!(names(&store).len(), 2, "{label}: no temporary file remains");
        }
    }

    /// Outcomes racing on one checkpoint without hard links: exactly one is
    /// kept whole, and no caller is told another outcome won. A caller that
    /// reads the winner's file before its token is whole sees `Unavailable`
    /// and fails closed.
    #[test]
    fn without_hard_links_racing_outcomes_keep_exactly_one() {
        for (label, link) in FAILING_LINKS {
            let temp = TempDir::new(&format!("race-{label}"));
            let store = temp.store();
            let id = store.save("sealed").expect("save");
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
                                (
                                    outcome,
                                    store.record_outcome_with(id, outcome, linking(link)),
                                )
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
            for (outcome, result) in &results {
                match result {
                    Ok(()) => assert_eq!(*outcome, kept, "{label}: only the kept one is Ok"),
                    Err(CheckpointStoreError::Concluded(existing)) => {
                        assert_ne!(*outcome, kept, "{label}");
                        assert_eq!(*existing, kept, "{label}: refused with the kept one");
                    }
                    Err(CheckpointStoreError::Unavailable) => {}
                    Err(other) => panic!("{label}: {outcome:?} got {other:?}"),
                }
            }
            assert!(
                results
                    .iter()
                    .any(|(outcome, result)| *outcome == kept && result.is_ok()),
                "{label}: the caller whose outcome was kept is acknowledged"
            );
            let outcome_file = store.file(&id, FsCheckpointStore::OUTCOME_EXTENSION);
            assert_eq!(
                std::fs::read_to_string(outcome_file).expect("outcome"),
                kept.as_str()
            );
            assert_eq!(names(&store).len(), 2, "{label}: no temporary file remains");
        }
    }

    /// The mark takes the outcome's route: without hard links it is
    /// created exclusively and still reads back, marking again is
    /// acknowledged, and no temporary file remains.
    #[test]
    fn without_hard_links_the_mark_is_created_exclusively_and_still_reads_back() {
        for (label, link) in FAILING_LINKS {
            let temp = TempDir::new(&format!("mark-{label}"));
            let store = temp.store();
            let id = store.save("sealed").expect("save");

            assert_eq!(
                store.mark_started_with(&id, linking(link)),
                Ok(()),
                "{label}"
            );
            assert_eq!(store.is_started(&id), Ok(true), "{label}");
            assert_eq!(
                store.mark_started_with(&id, linking(link)),
                Ok(()),
                "{label}: marking again is acknowledged"
            );
            let file = store.file(&id, FsCheckpointStore::STARTED_EXTENSION);
            assert_eq!(std::fs::read_to_string(file).expect("mark"), "started");
            assert_eq!(names(&store).len(), 2, "{label}: no temporary file remains");
        }
    }

    /// A sync that fails after the whole token was written keeps the mark
    /// but tells the caller `Unavailable`, so it spawns nothing, and a later
    /// restart reads the mark (review of 99a3fbd).
    #[test]
    fn a_mark_sync_that_fails_after_a_whole_write_keeps_the_mark() {
        let temp = TempDir::new("mark-sync-fails");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let steps = OutcomeSteps {
            sync: failing_sync,
            ..linking(permission_denied)
        };

        assert_eq!(
            store.mark_started_with(&id, steps),
            Err(CheckpointStoreError::Unavailable),
            "the caller does not know its mark is durable"
        );
        assert_eq!(store.is_started(&id), Ok(true));
    }

    /// A directory sync that fails once the mark is linked answers
    /// `Unavailable`, so the caller spawns nothing: the mark's entry may not
    /// survive a power loss. Acknowledging a mark already there syncs too
    /// (Codex review of #311).
    #[test]
    fn a_mark_whose_directory_sync_fails_is_unavailable() {
        let temp = TempDir::new("mark-dir-sync-fails");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let steps = OutcomeSteps {
            sync_dir: failing_dir_sync,
            ..OutcomeSteps::REAL
        };

        assert_eq!(
            store.mark_started_with(&id, steps),
            Err(CheckpointStoreError::Unavailable),
            "a linked mark whose directory is not synced"
        );
        assert_eq!(
            store.mark_started_with(&id, steps),
            Err(CheckpointStoreError::Unavailable),
            "an existing mark whose directory is not synced"
        );
        assert_eq!(store.mark_started(&id), Ok(()), "a working sync");
    }

    /// How many times [`counting_dir_sync`] ran.
    static SYNCS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A directory sync that works and counts itself.
    fn counting_dir_sync(dir: &Path) -> std::io::Result<()> {
        SYNCS.fetch_add(1, Ordering::SeqCst);
        super::try_sync_dir(dir)
    }

    /// A directory sync that fails.
    fn failing_dir_sync(_: &Path) -> std::io::Result<()> {
        Err(ErrorKind::Other.into())
    }

    /// A write that fails part way leaves no mark, so nothing is marked and
    /// a later attempt is the first.
    #[test]
    fn a_mark_write_that_fails_part_way_removes_the_file_and_marks_nothing() {
        let temp = TempDir::new("mark-write-fails");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let steps = OutcomeSteps {
            write: failing_write,
            ..linking(permission_denied)
        };

        assert_eq!(
            store.mark_started_with(&id, steps),
            Err(CheckpointStoreError::Unavailable)
        );
        assert_eq!(
            names(&store),
            [format!("{id}.{}", FsCheckpointStore::EXTENSION)],
            "no mark file and no temporary file remain"
        );
        assert_eq!(store.is_started(&id), Ok(false));
        assert_eq!(
            store.mark_started_with(&id, linking(permission_denied)),
            Ok(())
        );
        assert_eq!(store.is_started(&id), Ok(true));
    }

    /// A sync that fails after the whole token was written.
    fn failing_sync(_: &std::fs::File) -> std::io::Result<()> {
        Err(ErrorKind::Other.into())
    }

    /// A write that fails after its first two bytes.
    fn failing_write(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
        std::io::Write::write_all(file, &bytes[..2])?;
        Err(ErrorKind::WriteZero.into())
    }

    /// Once the token is whole another recorder may have read it and been
    /// answered from it, so a sync that fails then keeps the file: the
    /// recorder is told `Unavailable`, and the outcome still stands.
    #[test]
    fn a_sync_that_fails_after_a_whole_write_keeps_the_outcome() {
        let temp = TempDir::new("sync-fails");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let steps = OutcomeSteps {
            sync: failing_sync,
            ..linking(permission_denied)
        };

        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Claimed, steps),
            Err(CheckpointStoreError::Unavailable),
            "the recorder does not know its outcome is durable"
        );
        let outcome_file = store.file(&id, FsCheckpointStore::OUTCOME_EXTENSION);
        assert_eq!(
            std::fs::read_to_string(outcome_file).expect("the file is kept"),
            "claimed"
        );
        assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Claimed)));
        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Aborted, linking(permission_denied)),
            Err(CheckpointStoreError::Concluded(SwitchOutcome::Claimed)),
            "a later different outcome is refused with the kept one"
        );
        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Claimed, linking(permission_denied)),
            Ok(())
        );
        assert_eq!(names(&store).len(), 2, "no temporary file remains");
    }

    /// A partial token is not a token, so no recorder can have been
    /// answered from it: a write that fails removes the file, nothing is
    /// recorded, and a later record of any outcome is the first.
    #[test]
    fn a_write_that_fails_part_way_removes_the_file_and_records_nothing() {
        for later in [
            SwitchOutcome::Claimed,
            SwitchOutcome::Uncertain,
            SwitchOutcome::Aborted,
        ] {
            let temp = TempDir::new("write-fails");
            let store = temp.store();
            let id = store.save("sealed").expect("save");
            let steps = OutcomeSteps {
                write: failing_write,
                ..linking(permission_denied)
            };

            assert_eq!(
                store.record_outcome_with(&id, SwitchOutcome::Claimed, steps),
                Err(CheckpointStoreError::Unavailable)
            );
            assert_eq!(
                names(&store),
                [format!("{id}.{}", FsCheckpointStore::EXTENSION)],
                "no outcome file and no temporary file remain"
            );
            assert_eq!(store.outcome(&id), Ok(None), "nothing is recorded");
            assert_eq!(
                store.record_outcome_with(&id, later, linking(permission_denied)),
                Ok(()),
                "{later:?} is recorded after the failed write"
            );
            assert_eq!(store.outcome(&id), Ok(Some(later)));
        }
    }

    /// A directory sync that fails once the outcome is linked answers
    /// `Unavailable`: the entry may not survive a power loss, so the
    /// recorder is not told its outcome stands. The link stays, and a retry
    /// syncs the directory again and answers the same first-wins outcome.
    #[test]
    fn an_outcome_whose_directory_sync_fails_is_unavailable_and_a_retry_syncs_again() {
        let temp = TempDir::new("outcome-dir-sync-fails");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let failing = OutcomeSteps {
            sync_dir: failing_dir_sync,
            ..OutcomeSteps::REAL
        };

        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Aborted, failing),
            Err(CheckpointStoreError::Unavailable),
            "a linked outcome whose directory is not synced"
        );
        assert_eq!(
            store.outcome(&id),
            Ok(Some(SwitchOutcome::Aborted)),
            "the link exists"
        );
        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Aborted, failing),
            Err(CheckpointStoreError::Unavailable),
            "the same outcome again, still not durable"
        );
        assert_eq!(
            store.record_outcome(&id, SwitchOutcome::Claimed),
            Err(CheckpointStoreError::Concluded(SwitchOutcome::Aborted)),
            "a different outcome is refused with the first one once its entry is durable"
        );
        assert_eq!(
            store.record_outcome(&id, SwitchOutcome::Aborted),
            Ok(()),
            "a retry with a working sync answers the same outcome"
        );
        assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Aborted)));
    }

    /// #333: an outcome whose directory entry was never synced is synced
    /// by whatever touches it next, a different outcome included. While the
    /// sync still fails the answer is `Unavailable`, not `Concluded`: the
    /// refusal stands, but the entry is not yet known to survive a power
    /// loss. The first outcome stays, and the next touch with a working
    /// sync both syncs it and answers the first-wins refusal.
    /// A directory that takes no new file (a full or read-only volume)
    /// still answers an outcome already recorded: finding it writes
    /// nothing, so a restart of a concluded switch is refused as concluded
    /// with its outcome, not as an unavailable store (review of #333).
    #[cfg(unix)]
    #[test]
    fn a_recorded_outcome_is_answered_without_writing_in_a_directory_that_takes_no_file() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new("outcome-read-only-dir");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        assert_eq!(store.record_outcome(&id, SwitchOutcome::Claimed), Ok(()));
        let before = names(&store);
        let mode = std::fs::metadata(store.dir()).expect("mode").permissions();
        std::fs::set_permissions(store.dir(), std::fs::Permissions::from_mode(0o500))
            .expect("read-only");
        let probe = store.dir().join("probe");
        if std::fs::File::create(&probe).is_ok() {
            // Running as root, the mode stops no write, so the case cannot
            // be built here.
            let _ = std::fs::remove_file(&probe);
            std::fs::set_permissions(store.dir(), mode).expect("restore");
            return;
        }

        let different = store.record_outcome(&id, SwitchOutcome::Aborted);
        let same = store.record_outcome(&id, SwitchOutcome::Claimed);
        std::fs::set_permissions(store.dir(), mode).expect("restore");

        assert_eq!(
            different,
            Err(CheckpointStoreError::Concluded(SwitchOutcome::Claimed)),
            "a different outcome is refused with the recorded one"
        );
        assert_eq!(same, Ok(()), "the same outcome is acknowledged");
        assert_eq!(names(&store), before, "nothing was written");
    }

    #[test]
    fn a_different_outcome_syncs_an_unsynced_entry_before_it_is_refused() {
        let temp = TempDir::new("outcome-dir-sync-on-conclude");
        let store = temp.store();
        let id = store.save("sealed").expect("save");
        let failing = OutcomeSteps {
            sync_dir: failing_dir_sync,
            ..OutcomeSteps::REAL
        };
        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Claimed, failing),
            Err(CheckpointStoreError::Unavailable),
            "the first outcome is linked but not durable"
        );

        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Aborted, failing),
            Err(CheckpointStoreError::Unavailable),
            "a different outcome whose first one cannot be synced"
        );
        assert_eq!(
            store.outcome(&id),
            Ok(Some(SwitchOutcome::Claimed)),
            "the first outcome stays"
        );

        let counting = OutcomeSteps {
            sync_dir: counting_dir_sync,
            ..OutcomeSteps::REAL
        };
        assert_eq!(
            store.record_outcome_with(&id, SwitchOutcome::Aborted, counting),
            Err(CheckpointStoreError::Concluded(SwitchOutcome::Claimed)),
            "a working sync answers the first-wins refusal"
        );
        assert_eq!(
            SYNCS.load(Ordering::SeqCst),
            1,
            "the refusal synced the directory once"
        );
        assert_eq!(store.outcome(&id), Ok(Some(SwitchOutcome::Claimed)));
    }

    /// An id counts as future-dated only beyond the margin: up to
    /// [`FUTURE_MARGIN_SECONDS`] after now it is ordered by its numbers
    /// with every other present id, and the margin saturates at `u64::MAX`.
    #[test]
    fn an_id_is_future_dated_only_beyond_the_margin() {
        assert_eq!(FUTURE_MARGIN_SECONDS, 300);
        let now = 1_000_000;
        assert_eq!(retention_order((now + 300, 0), now), (true, now + 300, 0));
        assert_eq!(retention_order((now + 301, 0), now), (false, now + 301, 0));
        assert!(
            retention_order((now + 300, 0), now) > retention_order((now - 1, 7), now),
            "within the margin, a later id sorts newer"
        );
        assert!(
            retention_order((now + 301, 0), now) < retention_order((0, 0), now),
            "beyond it, a future-dated id sorts oldest"
        );
        assert_eq!(
            retention_order((u64::MAX, 3), u64::MAX - 1),
            (true, u64::MAX, 3)
        );
    }
}
