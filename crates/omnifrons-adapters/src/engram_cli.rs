//! The Engram CLI adapter of the Git Sync memory profile (RSP-001 Profile A):
//! the one place that runs `engram`. Product code reaches Engram only through
//! [`MemorySyncPort`] and never reads Engram's store (RSP-001, Engram
//! upstream tracking).
//!
//! The binary is the one the user approved: its absolute path as given and
//! the SHA-256 digest recorded at approval, run through the shared
//! [`crate::cli_runner`] (a sealed in-memory copy on Linux, a re-hash on a
//! changed file elsewhere). A digest that is not the approved one is
//! [`MemorySyncError::Unapproved`] and nothing runs; a spawn failure, a
//! deadline or output past a cap is [`MemorySyncError::Unavailable`].
//!
//! What runs, from the source of Engram v3.7.2 (`cmd/engram/main.go`,
//! `internal/sync/sync.go`, `internal/version/check.go`):
//! - `engram version` prints `engram <version>` and runs before any store is
//!   opened (`main.go:776-781` handles it config-free, `main.go:924-926`).
//! - `engram sync --status --project <name>` prints the three chunk counts
//!   (`main.go:2479-2482`). The counts come from the manifest under the
//!   process working directory's `.engram` (`main.go:2384`,
//!   `sync.go:2173-2194`), which is why the call runs with the memory
//!   repository as its working directory, and from the device's own list of
//!   synced chunks in the Engram store. They are not project-scoped:
//!   `--project` only pins how the project name is resolved
//!   (`main.go:2391-2398`), so that no detection from the working directory
//!   can fail or turn ambiguous. The call opens, and may migrate, the store
//!   under `ENGRAM_DATA_DIR` or `~/.engram` (`main.go:803-805`); it writes
//!   nothing into the repository.
//! - Every command but `version` first checks for a newer release over the
//!   network (`main.go:776-778`, `shouldCheckForUpdates` `main.go:905-915`,
//!   `check.go:49-84`), printing a banner on stderr. `ENGRAM_NO_UPDATE_CHECK=1`
//!   turns that off (`check.go:20`, `check.go:119-122`), so it is pinned.
//!   The banner is on stderr, which this adapter never reads as a result.
//! - `ENGRAM_CLOUD_SYNC` switches `sync` to the cloud path (`main.go:2367`),
//!   and `ENGRAM_PROJECT` overrides project resolution: neither is ever
//!   forwarded.
//!
//! The environment is cleared, then only these reach Engram: `HOME` (where
//! Engram looks for its default store), `ENGRAM_DATA_DIR` when Omnifrons' own
//! environment has it (it moves the store, and isolates the tests), and the
//! pinned `LC_ALL=C` and `ENGRAM_NO_UPDATE_CHECK=1`. No token, no `PATH`, no
//! `ENGRAM_CLOUD_*` and no `GITHUB_TOKEN` or `GH_TOKEN` (the update check
//! would send those to GitHub, `check.go:74-76`, `check.go:200-205`) are forwarded.

mod wire;

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use omnifrons_app::memory_sync::{ExportOutcome, ImportOutcome, MemorySyncError, MemorySyncPort};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::memory_sync::{ChunkId, EngramVersion, ManifestState, SyncStatusCounts};

use crate::cli_runner::{self, Class, CliError, CliLimits, Output};

/// The variables forwarded when the process has them. Engram resolves its
/// home before `ENGRAM_DATA_DIR` applies: from `HOME`, or on Windows, where
/// `HOME` is usually unset, from `USERPROFILE` or `LOCALAPPDATA`.
const INHERITED: [&str; 4] = ["HOME", "USERPROFILE", "LOCALAPPDATA", "ENGRAM_DATA_DIR"];

/// The deadline of a call: `version` and `sync --status` answer at once.
pub const DEADLINE: Duration = Duration::from_secs(10);

/// How many deadlines an import gets: it applies every pending chunk to the
/// store, where the other calls answer at once (one minute by default).
const IMPORT_DEADLINE_FACTOR: u32 = 6;

/// The most stdout a call may write: three short lines in practice.
const STDOUT_LIMIT: usize = 64 * 1024;

/// The largest manifest read. One chunk entry is a line of about a hundred
/// bytes, so this holds tens of thousands of chunks.
const MANIFEST_LIMIT: u64 = 4 * 1024 * 1024;

/// The lock behind "one Engram call at a time" in this process: `--status`
/// opens and may migrate the one SQLite store, so calls do not overlap.
static ENGRAM_LOCK: Mutex<()> = Mutex::new(());

/// The Engram CLI as a [`MemorySyncPort`].
pub struct EngramCli {
    runner: cli_runner::Runner,
}

/// The environment of a call: the allowlisted entries of `source`, then the
/// pinned ones.
fn build_environment(
    source: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    cli_runner::build_environment(
        source,
        &INHERITED,
        [
            ("LC_ALL".into(), "C".into()),
            ("ENGRAM_NO_UPDATE_CHECK".into(), "1".into()),
        ],
    )
}

fn memory_error(error: CliError) -> MemorySyncError {
    match error {
        CliError::Unavailable => MemorySyncError::Unavailable,
        CliError::Unapproved => MemorySyncError::Unapproved,
    }
}

impl EngramCli {
    /// An adapter of the Engram binary at `binary`, approved under
    /// `approved`, run with the environment of this process (scrubbed).
    #[must_use]
    pub fn new(binary: PathBuf, approved: Sha256Digest) -> Self {
        Self::with_environment_and_deadline(binary, approved, DEADLINE, std::env::vars_os())
    }

    /// [`Self::new`] with the process environment given as `environment`
    /// (the allowlist still applies) and a deadline of `deadline` per call:
    /// what a test uses to isolate Engram from the real home and data
    /// directory.
    #[must_use]
    pub fn with_environment_and_deadline(
        binary: PathBuf,
        approved: Sha256Digest,
        deadline: Duration,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        let limits = CliLimits {
            deadline,
            // Only an import runs as a transfer: it applies every pending
            // chunk, so it gets longer.
            transfer_deadline: deadline.saturating_mul(IMPORT_DEADLINE_FACTOR),
            stdout_limit: STDOUT_LIMIT,
        };
        Self {
            runner: cli_runner::Runner::new(
                binary,
                build_environment(environment),
                limits,
                approved,
                &ENGRAM_LOCK,
            ),
        }
    }

    /// Run `engram` with `args` in `cwd` as a quick call; a call that did
    /// not exit with status 0 is [`MemorySyncError::Unreadable`].
    fn call(&self, args: &[&str], cwd: &Path) -> Result<Output, MemorySyncError> {
        self.call_as(args, cwd, Class::Quick)
    }

    /// [`Self::call`] under the deadline of `class`.
    fn call_as(&self, args: &[&str], cwd: &Path, class: Class) -> Result<Output, MemorySyncError> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let output = self.runner.run(&args, cwd, class).map_err(memory_error)?;
        if output.success() {
            Ok(output)
        } else {
            Err(MemorySyncError::Unreadable)
        }
    }
}

/// The longest project name accepted, in bytes: far above any real name and
/// well under the shell's 16 KiB configuration file bound, so a name this
/// long is refused as an invalid project, never as an unstorable one.
pub const MAX_PROJECT_BYTES: usize = 256;

/// A project name Engram takes as the value of `--project`: not blank, not
/// starting with `-` (Engram rejects that, `main.go:224-231`), and one
/// line, and at most [`MAX_PROJECT_BYTES`] long. Public so the shell
/// validates a configured project by the very rule the adapter applies.
#[must_use]
pub fn is_valid_project(project: &str) -> bool {
    !project.trim().is_empty()
        && project.len() <= MAX_PROJECT_BYTES
        && !project.starts_with('-')
        && !project.chars().any(char::is_control)
}

impl MemorySyncPort for EngramCli {
    /// Runs `engram version`; the working directory is the system temporary
    /// directory, which `version` never reads.
    fn version(&self) -> Result<EngramVersion, MemorySyncError> {
        let output = self.call(&["version"], &std::env::temp_dir())?;
        wire::parse_version(&output.stdout).ok_or(MemorySyncError::Unreadable)
    }

    /// Runs `engram sync --status --project <project>` in `repository`.
    /// An invalid project name is `Unreadable` and nothing runs.
    fn status(
        &self,
        repository: &Path,
        project: &str,
    ) -> Result<SyncStatusCounts, MemorySyncError> {
        if !is_valid_project(project) {
            return Err(MemorySyncError::Unreadable);
        }
        let output = self.call(&["sync", "--status", "--project", project], repository)?;
        wire::parse_status(&output.stdout).ok_or(MemorySyncError::Unreadable)
    }

    /// Reads `repository/.engram/manifest.json` directly, at most
    /// [`MANIFEST_LIMIT`] bytes; Engram does not run. A repository that is
    /// not a directory is `Unavailable`, as it is for [`Self::status`]: a
    /// missing or mistyped repository is never read as one with no
    /// manifest yet.
    fn manifest(&self, repository: &Path) -> Result<ManifestState, MemorySyncError> {
        Ok(read_manifest(repository)?
            .map_or(ManifestState::Absent, |bytes| wire::manifest_state(&bytes)))
    }

    /// Runs `engram sync --project <project>` in `repository` and reads the
    /// new chunk from the manifest's ids before and after. Nothing runs, and
    /// the call is `Unreadable`, for an invalid project or a conflicted
    /// manifest (RSP-001 D7); `Unavailable` for a repository that is not a
    /// directory; `Unapproved` for a binary that is not the approved one.
    ///
    /// The manifest must be the one before with the printed chunk appended
    /// (or unchanged, when nothing was new). A documented answer with exit 0
    /// beside a manifest changed in another way is
    /// [`ExportOutcome::Concurrent`]: something else, most likely another
    /// export, wrote the manifest meanwhile. When Engram
    /// ran and the result does not say so (a failed exit after an answer or
    /// a change, an answer that is not one of the two documented, a manifest
    /// that did not change as the answer says or cannot be read) the write
    /// cannot be confirmed: [`ExportOutcome::Unconfirmed`] carries the
    /// manifest's last chunk. A failure that left no trace (a non-zero exit
    /// with no answer and the manifest as it was) is `Unreadable`, and a
    /// binary that could not run or ran past its deadline is `Unavailable`,
    /// unless the manifest changed meanwhile.
    fn export(&self, repository: &Path, project: &str) -> Result<ExportOutcome, MemorySyncError> {
        if !is_valid_project(project) {
            return Err(MemorySyncError::Unreadable);
        }
        let before = manifest_ids(repository)?;
        let args: Vec<OsString> = ["sync", "--project", project]
            .iter()
            .map(OsString::from)
            .collect();
        let ran = self.runner.run(&args, repository, Class::Quick);
        let output = match ran {
            Err(CliError::Unapproved) => return Err(MemorySyncError::Unapproved),
            Err(CliError::Unavailable) => {
                // It may have been killed at its deadline after writing.
                let after = manifest_ids(repository);
                return match after {
                    Ok(ids) if ids == before => Err(MemorySyncError::Unavailable),
                    other => Ok(unconfirmed(other)),
                };
            }
            Ok(output) => output,
        };
        let printed = wire::parse_export(&output.stdout, project);
        let after = manifest_ids(repository);
        if output.success()
            && let (Some(printed), Ok(after)) = (&printed, &after)
        {
            if let Some(confirmed) = confirm(printed, &before, after) {
                return Ok(confirmed);
            }
            if changed_by_another(printed, &before, after) {
                return Ok(ExportOutcome::Concurrent {
                    latest: after.last().cloned(),
                });
            }
        }
        let traced = printed.is_some() || after.as_ref().map_or(true, |ids| *ids != before);
        if traced {
            Ok(unconfirmed(after))
        } else {
            Err(MemorySyncError::Unreadable)
        }
    }

    /// Runs `engram sync --import --project <project>` in `repository`,
    /// under the transfer deadline (six quick deadlines). Nothing runs, and
    /// the call is `Unreadable`, for an invalid project or a conflicted
    /// manifest (RSP-001 D7); `Unavailable` for a repository that is not a
    /// directory. A failed exit, or an answer that is neither documented
    /// one, is `Unreadable`.
    fn import(&self, repository: &Path, project: &str) -> Result<ImportOutcome, MemorySyncError> {
        if !is_valid_project(project) {
            return Err(MemorySyncError::Unreadable);
        }
        // A conflicted or unparseable manifest refuses here, before Engram.
        manifest_ids(repository)?;
        let output = self.call_as(
            &["sync", "--import", "--project", project],
            repository,
            Class::Transfer,
        )?;
        match wire::parse_import(&output.stdout) {
            Some(wire::ImportPrinted::Imported(chunks)) => Ok(ImportOutcome::Imported { chunks }),
            Some(wire::ImportPrinted::NothingNew) => Ok(ImportOutcome::NothingToImport),
            None => Err(MemorySyncError::Unreadable),
        }
    }

    fn chunk_ids(&self, repository: &Path) -> Result<Vec<ChunkId>, MemorySyncError> {
        manifest_ids(repository)
    }

    fn chunk_ids_in(&self, bytes: &[u8]) -> Result<Vec<ChunkId>, MemorySyncError> {
        ids_of(bytes)
    }
}

/// The outcome the answer and the manifest agree on, if they agree: the
/// manifest is exactly the one before with the printed chunk appended, or
/// exactly the one before when nothing was new. Any other change is not
/// this export's alone, so it is never read as one.
fn confirm(
    printed: &wire::ExportPrinted,
    before: &[ChunkId],
    after: &[ChunkId],
) -> Option<ExportOutcome> {
    match printed {
        wire::ExportPrinted::Created(printed) => {
            let appended = after.len() == before.len() + 1
                && after.starts_with(before)
                && after.last() == Some(printed)
                && !before.contains(printed);
            appended.then(|| ExportOutcome::Created(printed.clone()))
        }
        wire::ExportPrinted::NothingNew if after == before => Some(ExportOutcome::NothingNew {
            latest: after.last().cloned(),
        }),
        wire::ExportPrinted::NothingNew => None,
    }
}

/// Whether the manifest changed in a way the answer does not explain: a
/// chunk appeared that the answer did not report, or a chunk that was there
/// is gone. Something else wrote it meanwhile: Engram 3.7.2 takes no lock
/// on `.engram` and rewrites the manifest in place, so most likely another
/// export of the same repository ran at the same time.
fn changed_by_another(
    printed: &wire::ExportPrinted,
    before: &[ChunkId],
    after: &[ChunkId],
) -> bool {
    let own = match printed {
        wire::ExportPrinted::Created(id) => Some(id),
        wire::ExportPrinted::NothingNew => None,
    };
    after
        .iter()
        .any(|id| !before.contains(id) && Some(id) != own)
        || before.iter().any(|id| !after.contains(id))
}

/// An export that cannot be confirmed, with the manifest's last chunk when
/// the manifest could be read.
fn unconfirmed(after: Result<Vec<ChunkId>, MemorySyncError>) -> ExportOutcome {
    ExportOutcome::Unconfirmed {
        latest: after.ok().and_then(|ids| ids.last().cloned()),
    }
}

/// The manifest's bytes, at most [`MANIFEST_LIMIT`]; `None` when there is no
/// manifest. A repository that is not a directory is `Unavailable`.
fn read_manifest(repository: &Path) -> Result<Option<Vec<u8>>, MemorySyncError> {
    if !repository.is_dir() {
        return Err(MemorySyncError::Unavailable);
    }
    let path = repository.join(".engram").join("manifest.json");
    let mut file = match open_regular(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(MemorySyncError::Unreadable),
    };
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MANIFEST_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| MemorySyncError::Unreadable)?;
    if bytes.len() as u64 > MANIFEST_LIMIT {
        return Err(MemorySyncError::Unreadable);
    }
    Ok(Some(bytes))
}

/// The chunk ids of the manifest, in order; none for an absent manifest. A
/// conflicted or unparseable manifest is `Unreadable`.
fn manifest_ids(repository: &Path) -> Result<Vec<ChunkId>, MemorySyncError> {
    let Some(bytes) = read_manifest(repository)? else {
        return Ok(Vec::new());
    };
    ids_of(&bytes)
}

/// The chunk ids of manifest `bytes`; a conflicted or unparseable manifest
/// is `Unreadable`.
fn ids_of(bytes: &[u8]) -> Result<Vec<ChunkId>, MemorySyncError> {
    if wire::manifest_state(bytes) == ManifestState::Conflicted {
        return Err(MemorySyncError::Unreadable);
    }
    wire::manifest_chunk_ids(bytes).ok_or(MemorySyncError::Unreadable)
}

/// Open `path` for reading if it is a regular file. On Unix the open never
/// waits for a writer, so a FIFO in the manifest's place cannot stall the
/// caller; the type check on the handle refuses anything but a file.
fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        nix::fcntl::OFlag::O_NONBLOCK.bits(),
    );
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the manifest is not a regular file",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    fn pair(key: &str, value: &str) -> (OsString, OsString) {
        (OsString::from(key), OsString::from(value))
    }

    fn contains(environment: &[(OsString, OsString)], key: &str) -> Option<OsString> {
        environment
            .iter()
            .find(|(name, _)| name == OsStr::new(key))
            .map(|(_, value)| value.clone())
    }

    /// `ENGRAM_DATA_DIR` reaches Engram only when this process has it, and
    /// is never invented; the pinned entries are always there.
    #[test]
    fn the_data_directory_passes_through_only_when_set() {
        let without = build_environment([pair("HOME", "/home/user")]);
        assert_eq!(contains(&without, "ENGRAM_DATA_DIR"), None);
        assert_eq!(contains(&without, "LC_ALL"), Some("C".into()));
        assert_eq!(
            contains(&without, "ENGRAM_NO_UPDATE_CHECK"),
            Some("1".into())
        );

        let with = build_environment([pair("ENGRAM_DATA_DIR", "/data")]);
        assert_eq!(contains(&with, "ENGRAM_DATA_DIR"), Some("/data".into()));
    }

    /// Engram resolves its home before `ENGRAM_DATA_DIR` applies, and on
    /// Windows, where `HOME` is usually unset, it falls back to
    /// `USERPROFILE` or `LOCALAPPDATA`: both pass when the process has them.
    #[test]
    fn the_windows_home_variables_pass_through() {
        let windows = build_environment([
            pair("USERPROFILE", "C:\\Users\\user"),
            pair("LOCALAPPDATA", "C:\\Users\\user\\AppData\\Local"),
        ]);
        assert_eq!(
            contains(&windows, "USERPROFILE"),
            Some("C:\\Users\\user".into())
        );
        assert_eq!(
            contains(&windows, "LOCALAPPDATA"),
            Some("C:\\Users\\user\\AppData\\Local".into())
        );
        assert_eq!(contains(&windows, "HOME"), None);
    }

    /// A forwarded value never overrides a pinned one, and the Cloud, token
    /// and `PATH` variables never pass.
    #[test]
    fn nothing_but_the_allowlist_and_the_pins_passes() {
        let source = [
            pair("HOME", "/home/user"),
            pair("LC_ALL", "de_DE.UTF-8"),
            pair("ENGRAM_NO_UPDATE_CHECK", "0"),
            pair("PATH", "/usr/bin"),
            pair("ENGRAM_CLOUD_SYNC", "1"),
            pair("ENGRAM_CLOUD_TOKEN", "t"),
            pair("ENGRAM_PROJECT", "p"),
            pair("GITHUB_TOKEN", "g"),
        ];

        let mut environment = build_environment(source);
        environment.sort();

        assert_eq!(
            environment,
            [
                pair("ENGRAM_NO_UPDATE_CHECK", "1"),
                pair("HOME", "/home/user"),
                pair("LC_ALL", "C"),
            ]
        );
    }
}
