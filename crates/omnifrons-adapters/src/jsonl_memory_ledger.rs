//! The device-local memory ledger (RSP-001-R12): one JSON line per
//! product-run publish, never a roaming payload.
//!
//! [`JsonlMemoryLedger`] is the [`MemoryLedger`] over one append-only
//! JSONL file, built like the publication journal beside it: owner-only
//! (`0o600` on unix when created), a `schema` on every line,
//! `deny_unknown_fields`, `sync_data` before `append` returns, and a line
//! that does not parse exactly, or of another schema, is
//! [`LedgerError::Corrupt`]. A line holds its target (the Engram project and
//! a SHA-256 fingerprint of the memory repository's canonical path, see
//! [`ledger_target`]), the command (argv without paths), the outcome, the
//! watermark before and after and the UTC time: never memory content, a
//! path or a credential. The ledger is device-wide, so a reading uses only
//! the entries of its own target; a line that records none matches no
//! target.
//!
//! Unlike the journal, the file is bounded. Past [`MAX_ENTRIES`] entries the
//! ledger is compacted to its last [`KEEP_ENTRIES`], atomically (a sibling
//! file, then a rename). One publish is one user click, so the bound is
//! reached after years of use and a line is a couple of hundred bytes: the
//! file stays near a quarter of a megabyte at most. Keeping half rather than
//! trimming one line makes the rewrite happen once per [`KEEP_ENTRIES`]
//! publishes, not on every one. The entry that matters for `current`, the
//! last export of a target that proved a watermark, is kept per target even
//! behind a run of failures or of another target's entries, so compaction
//! never drops what a later reading needs. A ledger that cannot
//! be parsed is never compacted: its evidence is left as it is.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use omnifrons_app::memory_sync::{
    LedgerEntry, LedgerError, LedgerOutcome, LedgerTarget, MemoryLedger,
};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::memory_sync::ChunkId;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The only `schema` value this version writes or accepts.
const SCHEMA_VERSION: u32 = 1;

/// The most entries the ledger holds before it is compacted.
pub const MAX_ENTRIES: usize = 1024;

/// The entries kept when the ledger is compacted.
pub const KEEP_ENTRIES: usize = 512;

/// The most bytes read from the ledger. [`MAX_ENTRIES`] short lines are far
/// below it; a larger file is not a ledger this version wrote.
const READ_LIMIT: u64 = 4 * 1024 * 1024;

/// One line of the ledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Line {
    schema: u32,
    /// The Engram project the call was for. A line without it (or without
    /// `repository`) matches no target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    /// A SHA-256 hex digest of the memory repository's canonical path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<String>,
    command: Vec<String>,
    outcome: String,
    watermark_before: Option<String>,
    watermark_after: Option<String>,
    at_unix_secs: u64,
}

impl Line {
    fn from_domain(entry: &LedgerEntry) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            project: entry.target.as_ref().map(|target| target.project.clone()),
            repository: entry
                .target
                .as_ref()
                .map(|target| target.repository.clone()),
            command: entry.command.clone(),
            outcome: entry.outcome.as_str().to_owned(),
            watermark_before: entry
                .watermark_before
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            watermark_after: entry
                .watermark_after
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            at_unix_secs: entry.at_unix_secs,
        }
    }

    fn into_domain(self) -> Result<LedgerEntry, LedgerError> {
        if self.schema != SCHEMA_VERSION {
            return Err(LedgerError::Corrupt);
        }
        let watermark = |token: Option<String>| match token {
            Some(token) => ChunkId::parse(&token)
                .map(Some)
                .map_err(|_| LedgerError::Corrupt),
            None => Ok(None),
        };
        let target = match (self.project, self.repository) {
            (Some(project), Some(repository)) => Some(LedgerTarget {
                project,
                repository,
            }),
            _ => None,
        };
        Ok(LedgerEntry {
            target,
            command: self.command,
            outcome: LedgerOutcome::parse(&self.outcome).ok_or(LedgerError::Corrupt)?,
            watermark_before: watermark(self.watermark_before)?,
            watermark_after: watermark(self.watermark_after)?,
            at_unix_secs: self.at_unix_secs,
        })
    }
}

/// The ledger target of the memory repository at `repository` for Engram
/// project `project`: the project name and a SHA-256 hex digest of the
/// repository's canonical path (the path as given when it cannot be
/// canonicalized), so the ledger holds no path (R12) yet two repositories,
/// or two spellings of a project, never share evidence.
#[must_use]
pub fn ledger_target(repository: &Path, project: &str) -> LedgerTarget {
    let canonical = std::fs::canonicalize(repository).unwrap_or_else(|_| repository.to_path_buf());
    let digest = Sha256::digest(canonical.as_os_str().to_string_lossy().as_bytes());
    LedgerTarget {
        project: project.to_owned(),
        repository: Sha256Digest(digest.into()).to_hex(),
    }
}

/// The JSONL-backed [`MemoryLedger`]. Stateless beyond its path: every call
/// re-reads or appends to the file.
///
/// An append and the compaction it may trigger are one critical section
/// under an exclusive lock on a sibling `.lock` file, so a second handle (or
/// process) appending meanwhile waits and its entry is never dropped by the
/// rewrite. A crash mid-append leaves at most an unterminated last line:
/// reading ignores it, and the next append drops it (it was never
/// acknowledged) so the new entry is a line of its own. A dropped tail, of
/// any length, is first copied to `<ledger>.dropped` when that file can be
/// written, so a damaged ledger does not lose bytes silently.
#[derive(Debug, Clone)]
pub struct JsonlMemoryLedger {
    path: PathBuf,
}

impl JsonlMemoryLedger {
    /// Open (creating if absent) the ledger at `path`, owner-only on unix: a
    /// ledger that exists with a looser mode is tightened. The directory of
    /// `path` must exist.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError::WriteFailed`] if the file could not be
    /// created or opened, or its mode could not be set.
    pub fn open(path: PathBuf) -> Result<Self, LedgerError> {
        let file = create_options()
            .append(true)
            .open(&path)
            .map_err(|_| LedgerError::WriteFailed)?;
        owner_only(&file).map_err(|_| LedgerError::WriteFailed)?;
        Ok(Self { path })
    }

    /// Every entry, oldest first. A complete line that is not an entry of
    /// this version is [`LedgerError::Corrupt`]; an unterminated last line
    /// is ignored.
    fn entries(&self) -> Result<Vec<LedgerEntry>, LedgerError> {
        Ok(parse(&read_bounded(&self.path)?)?
            .into_iter()
            .map(|(_, entry)| entry)
            .collect())
    }

    /// Append `entry` and compact if the ledger outgrew [`MAX_ENTRIES`],
    /// under the exclusive lock. `between` runs inside the compaction after
    /// the ledger was read and before it is replaced (a seam for tests).
    fn append_locked(
        &self,
        entry: &LedgerEntry,
        between: impl FnOnce(),
    ) -> Result<(), LedgerError> {
        if entry.target.is_none() {
            return Err(LedgerError::WriteFailed);
        }
        let line = serde_json::to_string(&Line::from_domain(entry))
            .map_err(|_| LedgerError::WriteFailed)?;
        let _lock = Lock::exclusive(&self.path).map_err(|_| LedgerError::WriteFailed)?;
        append_line(&self.path, &line).map_err(|_| LedgerError::WriteFailed)?;
        self.compact(between);
        Ok(())
    }

    /// Keep the last [`KEEP_ENTRIES`] lines (and, per target, the newest
    /// export that proves a publish, wherever it is) when the ledger holds more than
    /// [`MAX_ENTRIES`], through a sibling file and a rename. Best effort: a
    /// ledger that cannot be read, or parsed, or rewritten is left as it is.
    fn compact(&self, between: impl FnOnce()) {
        let Ok(text) = read_bounded(&self.path) else {
            return;
        };
        let Ok(parsed) = parse(&text) else {
            return;
        };
        if parsed.len() <= MAX_ENTRIES {
            return;
        }
        let recent = parsed.len() - KEEP_ENTRIES;
        // The publish that counts, of every target, must outlive any run of
        // failures and any other target's entries.
        let proves = |entry: &LedgerEntry, target: &LedgerTarget| {
            entry.outcome.proves_publish() && entry.target.as_ref() == Some(target)
        };
        let mut older: Vec<usize> = Vec::new();
        let mut seen: Vec<&LedgerTarget> = Vec::new();
        for (index, (_, entry)) in parsed[..recent].iter().enumerate().rev() {
            let Some(target) = entry.target.as_ref() else {
                continue;
            };
            if seen.contains(&target) || !entry.outcome.proves_publish() {
                continue;
            }
            seen.push(target);
            if !parsed[recent..]
                .iter()
                .any(|(_, later)| proves(later, target))
            {
                older.push(index);
            }
        }
        older.sort_unstable();
        let mut kept: Vec<&str> = Vec::with_capacity(KEEP_ENTRIES + older.len());
        kept.extend(older.iter().map(|&index| parsed[index].0));
        kept.extend(parsed[recent..].iter().map(|(line, _)| *line));
        between();
        let _ = self.rewrite(&kept);
    }

    fn rewrite(&self, lines: &[&str]) -> std::io::Result<()> {
        let mut staging = self.path.clone().into_os_string();
        staging.push(".compact");
        let staging = PathBuf::from(staging);
        // A stale staging file keeps its old mode and content: start clean.
        match std::fs::remove_file(&staging) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = create_options().create_new(true).open(&staging)?;
        owner_only(&file)?;
        for line in lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        drop(file);
        if let Err(error) = std::fs::rename(&staging, &self.path) {
            let _ = std::fs::remove_file(&staging);
            return Err(error);
        }
        sync_directory(&self.path);
        Ok(())
    }
}

/// An exclusive advisory lock on `<ledger>.lock`, released on drop.
struct Lock(std::fs::File);

impl Lock {
    fn exclusive(ledger: &Path) -> std::io::Result<Self> {
        let mut name = ledger.to_path_buf().into_os_string();
        name.push(".lock");
        let file = create_options().open(PathBuf::from(name))?;
        owner_only(&file)?;
        file.lock()?;
        Ok(Self(file))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Write `line` and a newline at the end of the ledger, first dropping an
/// unterminated last line (a torn write, never acknowledged). One `write`
/// and a `sync_data`.
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let len = file.metadata()?.len();
    let keep = end_of_last_line(&mut file, len)?;
    if keep != len {
        // Best effort: a copy that cannot be written never stops the append,
        // or a damaged ledger would block every later publish.
        let _ = keep_dropped_tail(path, &mut file, keep, len);
        file.set_len(keep)?;
    }
    file.seek(SeekFrom::End(0))?;
    let mut bytes = Vec::with_capacity(line.len() + 1);
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()
}

/// Copy the unterminated tail `keep..len` of `file` to `<ledger>.dropped`
/// (owner-only, appended to, one fragment per line) before it is cut, so a
/// dropped tail, a torn append or a damaged ledger, is not lost silently.
/// The caller cuts the tail whatever this returns: keeping it is best
/// effort, and never worth a ledger that refuses every later append. The
/// file is never compacted; it only grows when a ledger is damaged.
fn keep_dropped_tail(
    path: &Path,
    file: &mut std::fs::File,
    keep: u64,
    len: u64,
) -> std::io::Result<()> {
    let mut name = path.to_path_buf().into_os_string();
    name.push(".dropped");
    let mut dropped = create_options().append(true).open(PathBuf::from(name))?;
    owner_only(&dropped)?;
    file.seek(SeekFrom::Start(keep))?;
    let copied = std::io::copy(
        &mut std::io::Read::take(&mut *file, len - keep),
        &mut dropped,
    )?;
    if copied != len - keep {
        return Err(std::io::Error::other(
            "the dropped tail was not copied whole",
        ));
    }
    dropped.write_all(b"\n")?;
    dropped.sync_data()
}

/// The length of the first `len` bytes of `file` up to and including its
/// last newline. Whatever follows was never acknowledged (every append ends
/// with a newline, and reading ignores an unterminated last line), however
/// long it is: a torn append, or a damaged ledger. The file is searched
/// backwards [`TAIL_WINDOW`] bytes at a time, so a long fragment is dropped
/// instead of failing every later append.
fn end_of_last_line(file: &mut std::fs::File, len: u64) -> std::io::Result<u64> {
    let mut end = len;
    let mut window = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(TAIL_WINDOW);
        window.resize(usize::try_from(end - start).unwrap_or(0), 0);
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut window)?;
        if let Some(at) = window.iter().rposition(|&byte| byte == b'\n') {
            return Ok(start + at as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

/// How much of the file [`end_of_last_line`] reads at a time: far above one
/// entry's size, so an intact ledger is answered by its first read.
const TAIL_WINDOW: u64 = 64 * 1024;

/// Write-and-create options with the ledger's mode.
fn create_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// Set `file` to owner-only (unix; elsewhere the profile's own ACLs apply).
/// `mode` on creation does not change a file that already exists.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn owner_only(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

/// Make a rename durable by syncing the directory that holds it.
fn sync_directory(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The file's text up to its last newline, at most [`READ_LIMIT`] bytes: an
/// unterminated last line (a torn write) is not part of it.
fn read_bounded(path: &Path) -> Result<String, LedgerError> {
    let file = std::fs::File::open(path).map_err(|_| LedgerError::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| LedgerError::Unreadable)?;
    if bytes.len() as u64 > READ_LIMIT {
        return Err(LedgerError::Unreadable);
    }
    let complete = bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1);
    bytes.truncate(complete);
    String::from_utf8(bytes).map_err(|_| LedgerError::Corrupt)
}

/// Every non-blank line of `text` with its entry, oldest first.
fn parse(text: &str) -> Result<Vec<(&str, LedgerEntry)>, LedgerError> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let entry = serde_json::from_str::<Line>(line)
                .map_err(|_| LedgerError::Corrupt)?
                .into_domain()?;
            Ok((line, entry))
        })
        .collect()
}

impl MemoryLedger for JsonlMemoryLedger {
    fn append(&mut self, entry: &LedgerEntry) -> Result<(), LedgerError> {
        self.append_locked(entry, || {})
    }

    fn last_publish(&self, target: &LedgerTarget) -> Result<Option<LedgerEntry>, LedgerError> {
        Ok(self
            .entries()?
            .into_iter()
            .rev()
            .find(|entry| entry.outcome.proves_publish() && entry.target.as_ref() == Some(target)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn entry(at: u64) -> LedgerEntry {
        LedgerEntry {
            target: Some(LedgerTarget {
                project: "omnifrons".to_owned(),
                repository: "0".repeat(64),
            }),
            command: ["engram", "sync"].map(String::from).to_vec(),
            outcome: LedgerOutcome::NothingNew,
            watermark_before: None,
            watermark_after: None,
            at_unix_secs: at,
        }
    }

    /// The ledger lock excludes another handle until it is released, on
    /// every platform the ledger runs on (`flock` on unix, `LockFileEx` on
    /// Windows, which CI runs). Asked without waiting, so the test never
    /// depends on timing.
    #[test]
    fn the_ledger_lock_excludes_another_handle_until_released() {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-ledger-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("ledger.jsonl");
        let held = Lock::exclusive(&path).expect("locks");
        let mut name = path.clone().into_os_string();
        name.push(".lock");
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PathBuf::from(name))
            .expect("the lock file exists");
        assert!(
            matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "a second handle cannot take the held lock"
        );
        drop(held);
        other.try_lock().expect("free once released");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An append from a second handle that lands between a compaction's
    /// read and its rename waits for the lock, so the rewrite cannot drop it.
    #[test]
    fn an_append_during_a_compaction_is_not_lost() {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-ledger-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("ledger.jsonl");
        let first = JsonlMemoryLedger::open(path.clone()).expect("opens");
        let mut second = JsonlMemoryLedger::open(path.clone()).expect("opens");
        let mut text = String::new();
        for at in 0..MAX_ENTRIES as u64 {
            text.push_str(&serde_json::to_string(&Line::from_domain(&entry(at))).expect("line"));
            text.push('\n');
        }
        std::fs::write(&path, text).expect("preload");

        let (reached_tx, reached_rx) = mpsc::channel();
        let compacting = std::thread::spawn(move || {
            first
                .append_locked(&entry(10_000), || {
                    reached_tx.send(()).expect("signal");
                    // Long enough for the other handle to try its append.
                    std::thread::sleep(Duration::from_millis(400));
                })
                .expect("compacting append");
        });
        reached_rx.recv().expect("compaction reached its seam");
        second
            .append(&entry(20_000))
            .expect("second handle appends");
        compacting.join().expect("joined");

        let times: Vec<u64> = parse(&read_bounded(&path).expect("read"))
            .expect("parse")
            .into_iter()
            .map(|(_, entry)| entry.at_unix_secs)
            .collect();
        assert!(times.contains(&10_000), "the compacting append is kept");
        assert!(times.contains(&20_000), "the concurrent append is kept");
        assert_eq!(times.last(), Some(&20_000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
