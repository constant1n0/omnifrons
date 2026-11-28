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
//! platform allows. The outcome of a switch is its token (`claimed`,
//! `uncertain` or `aborted`) in the sibling `<id>.outcome`, written the
//! same way (temporary file, then rename), so a reader sees the old token
//! or the new one and never a part of either.
//!
//! **Owner-only.** The directory is `0700` and every file `0600` on unix
//! (Windows keeps the default ACLs of the user's data directory).
//!
//! **Bounded.** Only the newest [`FsCheckpointStore::RETAINED`]
//! checkpoints are kept: each save prunes the oldest, ordered by the
//! numeric parts of their ids, with their outcome files. A name of
//! another shape is not ours and is left alone. A load reads at most
//! [`FsCheckpointStore::MAX_BYTES`].
//!
//! No error carries a path: the port's errors are `NotFound` and
//! `Unavailable`.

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
/// crash between the temporary write and the rename leaves one.
const STALE_TEMPORARY_AGE: Duration = Duration::from_hours(1);

/// How many names one save tries before giving up.
const MAX_RESERVATION_ATTEMPTS: u32 = 1_000;

/// The most directory entries one prune looks at.
const MAX_SCANNED_ENTRIES: usize = 4096;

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
        let seconds = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs();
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
        self.prune();
        reclaim_stale_temporaries(&self.dir);
        Ok(id)
    }

    /// Delete the oldest checkpoints beyond [`Self::RETAINED`], with their
    /// outcome files. Best effort: a file that cannot be deleted is left
    /// for the next save.
    fn prune(&self) {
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
        checkpoints.sort();
        let excess = checkpoints.len().saturating_sub(Self::RETAINED);
        for (_, stem) in checkpoints.into_iter().take(excess) {
            let _ = std::fs::remove_file(self.dir.join(format!("{stem}.{}", Self::EXTENSION)));
            let _ =
                std::fs::remove_file(self.dir.join(format!("{stem}.{}", Self::OUTCOME_EXTENSION)));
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

    fn record_outcome(
        &self,
        id: &CheckpointId,
        outcome: SwitchOutcome,
    ) -> Result<(), CheckpointStoreError> {
        std::fs::metadata(self.file(id, Self::EXTENSION)).map_err(|error| not_found_or(&error))?;
        replace_owner_only(
            &self.dir,
            &self.file(id, Self::OUTCOME_EXTENSION),
            outcome.as_str().as_bytes(),
        )
        .map_err(|_| CheckpointStoreError::Unavailable)?;
        sync_dir(&self.dir);
        Ok(())
    }
}

/// `NotFound` for a missing file, `Unavailable` for any other failure.
fn not_found_or(error: &std::io::Error) -> CheckpointStoreError {
    if error.kind() == std::io::ErrorKind::NotFound {
        CheckpointStoreError::NotFound
    } else {
        CheckpointStoreError::Unavailable
    }
}

/// The numeric order key of a checkpoint id `checkpoint-<seconds>-<counter>`,
/// or `None` for another shape.
fn order_key(stem: &str) -> Option<(u64, u64)> {
    let rest = stem.strip_prefix("checkpoint-")?;
    let (seconds, counter) = rest.split_once('-')?;
    Some((seconds.parse().ok()?, counter.parse().ok()?))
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
/// and rename it over `target`. The temporary file is removed on failure.
fn replace_owner_only(dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let sequence = PART_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        "{TEMPORARY_PREFIX}{}-{sequence}.{TEMPORARY_EXTENSION}",
        std::process::id()
    ));
    let mut file = owner_only_options().open(&temp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_data())
        .and_then(|()| {
            drop(file);
            std::fs::rename(&temp, target)
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Remove temporary files in `dir` last modified over
/// [`STALE_TEMPORARY_AGE`] ago. A fresh one may belong to a save in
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
        if is_temporary && stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Sync `dir` so a rename survives a crash. Best effort: not every
/// platform can open a directory.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}
