//! The device-local memory ledger (RSP-001-R12): one JSON line per
//! product-run publish, never a roaming payload.
//!
//! [`JsonlMemoryLedger`] is the [`MemoryLedger`] over one append-only
//! JSONL file, built like the publication journal beside it: owner-only
//! (`0o600` on unix when created), a `schema` on every line,
//! `deny_unknown_fields`, `sync_data` before `append` returns, and a line
//! that does not parse exactly, or of another schema, is
//! [`LedgerError::Corrupt`]. A line holds the command (argv without paths),
//! the outcome, the watermark before and after and the UTC time: never
//! memory content, a path or a credential.
//!
//! Unlike the journal, the file is bounded. Past [`MAX_ENTRIES`] entries the
//! ledger is compacted to its last [`KEEP_ENTRIES`], atomically (a sibling
//! file, then a rename). One publish is one user click, so the bound is
//! reached after years of use and a line is a couple of hundred bytes: the
//! file stays near a quarter of a megabyte at most. Keeping half rather than
//! trimming one line makes the rewrite happen once per [`KEEP_ENTRIES`]
//! publishes, not on every one. The one entry that matters for `current`,
//! the last export that proved a watermark, is always among the newest, so
//! compaction never drops what a later reading needs. A ledger that cannot
//! be parsed is never compacted: its evidence is left as it is.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use omnifrons_app::memory_sync::{LedgerEntry, LedgerError, LedgerOutcome, MemoryLedger};
use omnifrons_domain::memory_sync::ChunkId;
use serde::{Deserialize, Serialize};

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
        Ok(LedgerEntry {
            command: self.command,
            outcome: LedgerOutcome::parse(&self.outcome).ok_or(LedgerError::Corrupt)?,
            watermark_before: watermark(self.watermark_before)?,
            watermark_after: watermark(self.watermark_after)?,
            at_unix_secs: self.at_unix_secs,
        })
    }
}

/// The JSONL-backed [`MemoryLedger`]. Stateless beyond its path: every call
/// re-reads or appends to the file.
#[derive(Debug, Clone)]
pub struct JsonlMemoryLedger {
    path: PathBuf,
}

impl JsonlMemoryLedger {
    /// Open (creating if absent, owner-only on unix) the ledger at `path`.
    /// The directory of `path` must exist.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError::WriteFailed`] if the file could not be
    /// created or opened.
    pub fn open(path: PathBuf) -> Result<Self, LedgerError> {
        create_options()
            .append(true)
            .open(&path)
            .map_err(|_| LedgerError::WriteFailed)?;
        Ok(Self { path })
    }

    /// Every entry, oldest first. A line that is not an entry of this
    /// version is [`LedgerError::Corrupt`].
    fn entries(&self) -> Result<Vec<LedgerEntry>, LedgerError> {
        parse(&read_bounded(&self.path)?)
    }

    /// Keep the last [`KEEP_ENTRIES`] lines when the ledger holds more than
    /// [`MAX_ENTRIES`], through a sibling file and a rename. Best effort: a
    /// ledger that cannot be read, or parsed, or rewritten is left as it is.
    fn compact(&self) {
        let Ok(text) = read_bounded(&self.path) else {
            return;
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() <= MAX_ENTRIES || parse(&text).is_err() {
            return;
        }
        let kept = &lines[lines.len() - KEEP_ENTRIES..];
        let _ = self.rewrite(kept);
    }

    fn rewrite(&self, lines: &[&str]) -> std::io::Result<()> {
        let mut staging = self.path.clone().into_os_string();
        staging.push(".compact");
        let staging = PathBuf::from(staging);
        let mut file = create_options().truncate(true).open(&staging)?;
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

/// The file's text, at most [`READ_LIMIT`] bytes.
fn read_bounded(path: &Path) -> Result<String, LedgerError> {
    let file = std::fs::File::open(path).map_err(|_| LedgerError::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| LedgerError::Unreadable)?;
    if bytes.len() as u64 > READ_LIMIT {
        return Err(LedgerError::Unreadable);
    }
    String::from_utf8(bytes).map_err(|_| LedgerError::Corrupt)
}

fn parse(text: &str) -> Result<Vec<LedgerEntry>, LedgerError> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Line>(line)
                .map_err(|_| LedgerError::Corrupt)?
                .into_domain()
        })
        .collect()
}

impl MemoryLedger for JsonlMemoryLedger {
    fn append(&mut self, entry: &LedgerEntry) -> Result<(), LedgerError> {
        let line = serde_json::to_string(&Line::from_domain(entry))
            .map_err(|_| LedgerError::WriteFailed)?;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .map_err(|_| LedgerError::WriteFailed)?;
        writeln!(file, "{line}").map_err(|_| LedgerError::WriteFailed)?;
        file.sync_data().map_err(|_| LedgerError::WriteFailed)?;
        drop(file);
        self.compact();
        Ok(())
    }

    fn last_publish(&self) -> Result<Option<LedgerEntry>, LedgerError> {
        Ok(self
            .entries()?
            .into_iter()
            .rev()
            .find(|entry| entry.outcome != LedgerOutcome::Failed))
    }
}
