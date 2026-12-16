//! Managed state for the Markdown vault (`crate::ipc::vault`; spike log §
//! Vault diagnostics): which directory is this user's vault, and what the
//! last diagnostic of it said.
//!
//! **One vault per user (S2).** The chosen directory is stored in one
//! owner-only file, `<app local data dir>/vault.json`, a versioned schema
//! written atomically (a temporary file in the same directory, synced, then
//! renamed over the target). The path is device configuration only: it is
//! never a record, an event, a log field or an IPC payload value other than
//! the display path the renderer shows beside the picker (HAP-001-R5;
//! `crate::ipc::dto::VaultDto::display_path`, which mirrors
//! `WorkspaceDto::display_path`).
//!
//! **Fail closed.** A configured vault starts as `Checking`, never `Clear`:
//! the startup diagnostic ([`crate::ipc::vault`]) is what moves it on. A
//! stored file this version cannot read leaves the vault `Unavailable`
//! rather than "not configured", so a damaged file never silently lifts the
//! block; picking a vault again replaces it. Every state but `NotConfigured`
//! and `Clear` blocks the gated commands ([`VaultState::gate`]), and a
//! `Clear` vault is re-validated against the current workspace and work
//! area on every read, so a workspace picked over it afterwards is noticed
//! at the next command, not at the next check.
//!
//! **The walk rules.** A check is a walk of the vault's directory, held as
//! a [`CheckRun`]. A walk cannot be cancelled, so a slow one is abandoned,
//! not stopped, and these rules (the only ones) say what its answer does:
//!
//! 1. *Start.* A walk starts only when no running walk is inside its
//!    deadline ([`VAULT_CHECK_DEADLINE`]) and fewer than [`MAX_VAULT_WALKS`]
//!    run. Past the deadline a check may start another walk of the same
//!    vault; it does not cancel or supersede the running ones.
//! 2. *Stale.* An answer is stale only when it is for a different vault (a
//!    pick since it started), or when a location re-validation of a clear
//!    vault failed since it started. Never merely because a newer walk of
//!    the same vault started.
//! 3. *Order.* Of the answers that are not stale, the first to arrive is
//!    applied; a later one is applied only if its walk started after the
//!    walk of the answer already applied (it is the newer observation),
//!    else it is dropped.
//! 4. *Follow-up.* When any walk ends, a configured vault that is still
//!    unanswered (`Checking` or timed out) and has no walk of its own
//!    running needs one: [`CheckRun::finish_with_follow_up`] says so, and
//!    the caller starts it under rule 1.
//! 5. *No answer.* A walk that ends without one (a panic) is applied as
//!    [`Unavailable::CheckFailed`] under rule 2 only when it is the newest
//!    walk and newer than the answer applied, so the vault never stays
//!    `Checking` for good and an older walk never undoes a newer answer.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::vault::{
    VaultInventoryError, VaultInventoryPort, VaultRoot, VaultRootError, diagnose,
};
use omnifrons_app::work_area::{WorkAreaError, WorkAreaRoot};
use omnifrons_domain::vault::{BlockingEntry, Incomplete, VaultDiagnostic};
use serde::{Deserialize, Serialize};

/// The device configuration file's name under the application-data
/// directory.
pub const VAULT_CONFIG_FILE: &str = "vault.json";

/// The configuration file's schema token. A file that names another schema
/// is not read.
pub const VAULT_CONFIG_SCHEMA: &str = "omnifrons.vault-config/1";

/// How long one walk of the vault may run before the vault is reported
/// `Unavailable` ([`Unavailable::CheckTimedOut`]) instead of `Checking`: a
/// cloud-synced or network-mounted folder can stall a read for as long as
/// the mount does, and the gate must not refuse every handoff for good
/// while it does. The walk itself is not cancelled (a blocking read cannot
/// be); it is abandoned: a check asked for after the deadline may start
/// another walk ([`MAX_VAULT_WALKS`] bounds them), and an abandoned walk's
/// late answer still counts under the walk rules in the module docs.
pub const VAULT_CHECK_DEADLINE: Duration = Duration::from_secs(60);

/// The most walks that may be running at once, abandoned ones (a walk past
/// [`VAULT_CHECK_DEADLINE`]) included. Each is a blocked thread that cannot
/// be cancelled, so a hung mount must not be able to pile them up: at the
/// cap no walk starts and the vault stays `check-timed-out` until one of
/// them ends.
pub const MAX_VAULT_WALKS: usize = 3;

/// The most bytes the configuration file may hold: one path and a schema
/// token fit in a few hundred.
const MAX_CONFIG_BYTES: u64 = 16 * 1024;

/// Why the device configuration could not be read or written. Closed, so
/// no I/O error text (which can carry the path) crosses a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultConfigError {
    /// The file could not be read.
    Unreadable,
    /// The file is not a vault configuration this version reads: not JSON,
    /// another schema, over the size bound, or a path that is not absolute.
    Corrupt,
    /// The vault's path is not valid UTF-8, so it cannot be stored.
    NotStorable,
    /// The file could not be written.
    WriteFailed,
}

impl std::fmt::Display for VaultConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "the vault configuration could not be read",
            Self::Corrupt => "the vault configuration is not one this version reads",
            Self::NotStorable => "the vault location cannot be stored",
            Self::WriteFailed => "the vault configuration could not be written",
        })
    }
}

impl std::error::Error for VaultConfigError {}

/// The stored shape.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredConfig {
    schema: String,
    path: String,
}

/// The vault's device configuration file.
#[derive(Debug, Clone)]
pub struct VaultConfigStore {
    file: PathBuf,
}

impl VaultConfigStore {
    /// The store whose file is under `dir`; nothing is created until a
    /// vault is saved.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            file: dir.join(VAULT_CONFIG_FILE),
        }
    }

    /// The configured vault path, or `None` when no vault was ever saved.
    ///
    /// # Errors
    ///
    /// [`VaultConfigError::Unreadable`] when the file exists and cannot be
    /// read, [`VaultConfigError::Corrupt`] when it is not a configuration
    /// this version reads.
    pub fn load(&self) -> Result<Option<PathBuf>, VaultConfigError> {
        let file = match std::fs::File::open(&self.file) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(VaultConfigError::Unreadable),
        };
        let mut bytes = Vec::new();
        std::io::Read::take(file, MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| VaultConfigError::Unreadable)?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(VaultConfigError::Corrupt);
        }
        let stored: StoredConfig =
            serde_json::from_slice(&bytes).map_err(|_| VaultConfigError::Corrupt)?;
        let path = PathBuf::from(stored.path);
        if stored.schema != VAULT_CONFIG_SCHEMA || !path.is_absolute() {
            return Err(VaultConfigError::Corrupt);
        }
        Ok(Some(path))
    }

    /// Store `vault` as the configured vault, replacing any earlier one
    /// atomically: the new content is written and synced to a temporary
    /// file beside the target, then renamed over it, so a crash leaves
    /// either the old file or the new one, never a partial one.
    ///
    /// # Errors
    ///
    /// [`VaultConfigError::NotStorable`] for a path that is not UTF-8,
    /// [`VaultConfigError::WriteFailed`] when the file cannot be written;
    /// the earlier configuration is then untouched.
    pub fn save(&self, vault: &Path) -> Result<(), VaultConfigError> {
        let path = vault.to_str().ok_or(VaultConfigError::NotStorable)?;
        let text = serde_json::to_vec_pretty(&StoredConfig {
            schema: VAULT_CONFIG_SCHEMA.to_string(),
            path: path.to_string(),
        })
        .map_err(|_| VaultConfigError::WriteFailed)?;
        let dir = self.file.parent().ok_or(VaultConfigError::WriteFailed)?;
        create_owner_only_dir(dir).map_err(|_| VaultConfigError::WriteFailed)?;
        let temp = dir.join(format!(".{VAULT_CONFIG_FILE}.{}.tmp", std::process::id()));
        let written = write_owner_only(&temp, &text)
            .and_then(|()| std::fs::rename(&temp, &self.file))
            .map_err(|_| VaultConfigError::WriteFailed);
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
            return written;
        }
        sync_dir(dir);
        Ok(())
    }
}

/// Create `dir` (and its parents) owner-only where the platform has modes.
fn create_owner_only_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Write `bytes` to a new owner-only file at `path` and sync it. A stale
/// file of the same name (an earlier run of this process id that crashed)
/// is replaced.
fn write_owner_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Sync `dir` so a rename survives a crash. Best effort: not every
/// platform lets a directory be opened for it.
fn sync_dir(dir: &Path) {
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Why the vault cannot be used at all, as a closed token set. Each variant
/// is its wire token in `UpperCamelCase` (`ignore-rules-unavailable` is
/// `IgnoreRulesUnavailable`), which is why the lint on a variant that ends
/// with the enum's name is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum Unavailable {
    /// The stored configuration cannot be read.
    ConfigUnreadable,
    /// The stored directory is missing or is not a directory.
    NotUsable,
    /// The vault now lies inside a registered workspace.
    InsideWorkspace,
    /// The vault now lies inside the product work area.
    InsideWorkArea,
    /// A registered workspace now lies inside the vault.
    ContainsWorkspace,
    /// The product work area lies inside the vault.
    ContainsWorkArea,
    /// The product work area could not be checked, so the vault cannot be
    /// checked against it.
    WorkAreaUnusable,
    /// The vault could not be listed.
    RootUnreadable,
    /// The vault is a Git repository and Git's ignore rules could not be
    /// read.
    IgnoreRulesUnavailable,
    /// The check ended without an answer.
    CheckFailed,
    /// The check was still running at [`VAULT_CHECK_DEADLINE`]. Its answer,
    /// if it comes, is still recorded.
    CheckTimedOut,
}

impl From<VaultRootError> for Unavailable {
    fn from(error: VaultRootError) -> Self {
        match error {
            VaultRootError::Unusable => Self::NotUsable,
            VaultRootError::InsideWorkspace => Self::InsideWorkspace,
            VaultRootError::InsideWorkArea => Self::InsideWorkArea,
            VaultRootError::ContainsWorkspace => Self::ContainsWorkspace,
            VaultRootError::ContainsWorkArea => Self::ContainsWorkArea,
        }
    }
}

impl From<VaultInventoryError> for Unavailable {
    fn from(error: VaultInventoryError) -> Self {
        match error {
            VaultInventoryError::RootUnreadable => Self::RootUnreadable,
            VaultInventoryError::IgnoreRulesUnavailable => Self::IgnoreRulesUnavailable,
        }
    }
}

/// What the shell knows about the vault right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultStatus {
    /// No vault is chosen: nothing is blocked.
    NotConfigured,
    /// A diagnostic is running (or has not started yet).
    Checking,
    /// The last diagnostic found every note local and readable.
    Clear,
    /// The last diagnostic found blocking notes, or a partial listing.
    Blocked {
        /// The notes that block, sorted.
        entries: Vec<BlockingEntry>,
        /// Set when the listing may be missing notes.
        incomplete: Option<Incomplete>,
    },
    /// The vault cannot be checked.
    Unavailable(Unavailable),
}

/// Why a gated command is refused: the vault state that blocks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRefusal {
    /// A diagnostic is running.
    Checking,
    /// Notes block the vault.
    Blocked,
    /// The vault cannot be checked.
    Unavailable(Unavailable),
}

/// The location checks a diagnostic starts with: the work area checked
/// against the workspace and the chosen directory validated against both.
/// Neither check creates anything: the product work area is created only
/// when something is published (HAP-001-R7), never by looking at the vault.
///
/// # Errors
///
/// The [`Unavailable`] reason naming the first check that failed.
fn validate_root(
    path: &Path,
    workspace: Option<&WorkspaceRoot>,
    work_area: &Path,
) -> Result<VaultRoot, Unavailable> {
    let workspaces: Vec<&WorkspaceRoot> = workspace.into_iter().collect();
    WorkAreaRoot::check_configured(work_area, &workspaces)
        .map_err(|_: WorkAreaError| Unavailable::WorkAreaUnusable)?;
    VaultRoot::new(path, &workspaces, work_area).map_err(Unavailable::from)
}

/// Run the diagnostic of the vault at `path`: validate its location
/// against `workspace` and `work_area`, list its notes through `inventory`
/// and decide. Never answers `Checking`.
#[must_use]
pub fn diagnose_vault(
    path: &Path,
    workspace: Option<&WorkspaceRoot>,
    work_area: &Path,
    inventory: &dyn VaultInventoryPort,
) -> VaultStatus {
    let root = match validate_root(path, workspace, work_area) {
        Ok(root) => root,
        Err(reason) => return VaultStatus::Unavailable(reason),
    };
    match diagnose(inventory, &root) {
        Ok(VaultDiagnostic::Clear) => VaultStatus::Clear,
        Ok(VaultDiagnostic::Blocked {
            entries,
            incomplete,
        }) => VaultStatus::Blocked {
            entries,
            incomplete,
        },
        Err(error) => VaultStatus::Unavailable(Unavailable::from(error)),
    }
}

/// The unlocked re-validation of a `Clear` vault, injectable for tests.
type Revalidate<'a> = dyn Fn(&Path, Option<&WorkspaceRoot>, &Path) -> Result<(), Unavailable> + 'a;

/// The configured vault and its status.
struct Slot {
    path: Option<PathBuf>,
    status: VaultStatus,
    /// Bumped by a pick: walks started before it are for another vault.
    generation: u64,
    /// The id of the last walk started (ids rise with start order).
    walk_id: u64,
    /// The id up to which observations are already applied or superseded:
    /// an answer of a walk with an id at or below it is dropped. Set by an
    /// applied answer, and by a failed re-validation (it is newer than every
    /// walk started so far).
    observed: u64,
    /// Walks that have not ended, abandoned ones included (at most
    /// [`MAX_VAULT_WALKS`]), oldest first.
    running: Vec<RunningWalk>,
}

/// A walk that has not ended.
struct RunningWalk {
    id: u64,
    generation: u64,
    started: Instant,
}

/// The shell's managed vault state.
pub struct VaultState {
    store: VaultConfigStore,
    slot: Mutex<Slot>,
    deadline: Duration,
}

impl VaultState {
    /// Read the stored configuration under `dir`. A configured vault starts
    /// `Checking`; a stored file that cannot be read starts `Unavailable`.
    #[must_use]
    pub fn open(dir: &Path) -> Self {
        Self::open_with_deadline(dir, VAULT_CHECK_DEADLINE)
    }

    /// [`Self::open`] with a check deadline of `deadline` (tests pass a
    /// short one or a long one instead of waiting for the real one).
    #[must_use]
    pub fn open_with_deadline(dir: &Path, deadline: Duration) -> Self {
        let store = VaultConfigStore::under(dir);
        let (path, status) = match store.load() {
            Ok(None) => (None, VaultStatus::NotConfigured),
            Ok(Some(path)) => (Some(path), VaultStatus::Checking),
            Err(_) => (
                None,
                VaultStatus::Unavailable(Unavailable::ConfigUnreadable),
            ),
        };
        Self {
            store,
            slot: Mutex::new(Slot {
                path,
                status,
                generation: 0,
                walk_id: 0,
                observed: 0,
                running: Vec::new(),
            }),
            deadline,
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        crate::lock_recovery::lock(&self.slot, "vault")
    }

    /// The configured vault's path. Device configuration: for display
    /// beside the picker and for the check, never for a log.
    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        self.slot().path.clone()
    }

    /// The status as last recorded, without re-validating anything.
    #[must_use]
    pub fn recorded(&self) -> VaultStatus {
        self.slot().status.clone()
    }

    /// Make `root` the vault: stored first, so a failed write changes
    /// nothing, then `Checking` until a diagnostic answers. A walk that was
    /// running for the earlier vault is for another vault now: its answer
    /// is stale.
    ///
    /// # Errors
    ///
    /// The [`VaultConfigError`] of the failed write.
    pub fn configure(&self, root: &VaultRoot) -> Result<(), VaultConfigError> {
        let mut slot = self.slot();
        self.store.save(root.path())?;
        slot.path = Some(root.path().to_path_buf());
        slot.status = VaultStatus::Checking;
        slot.generation += 1;
        Ok(())
    }

    /// Start a diagnostic of the configured vault: the status becomes
    /// `Checking` and the returned run carries the path to check. `None`
    /// when no vault is configured, when a running walk is still inside its
    /// deadline, or when [`MAX_VAULT_WALKS`] walks are running; the status
    /// is left as it is. A walk past its deadline is abandoned, not
    /// cancelled: the new walk runs beside it, and its late answer still
    /// counts (module docs, the walk rules).
    #[must_use]
    pub fn begin_check(&self) -> Option<CheckRun<'_>> {
        let mut slot = self.slot();
        let path = slot.path.clone()?;
        if slot
            .running
            .iter()
            .any(|walk| walk.started.elapsed() < self.deadline)
            || slot.running.len() >= MAX_VAULT_WALKS
        {
            return None;
        }
        slot.status = VaultStatus::Checking;
        slot.walk_id += 1;
        let (id, generation) = (slot.walk_id, slot.generation);
        slot.running.push(RunningWalk {
            id,
            generation,
            started: Instant::now(),
        });
        Some(CheckRun {
            state: self,
            generation,
            walk: id,
            path,
            answered: false,
        })
    }

    /// The status for a reader: as recorded, except that a `Clear` vault is
    /// re-validated against `workspace` and `work_area` first, so a
    /// workspace picked over it since the last check makes it
    /// `Unavailable` now, and a `Checking` vault whose walk has run past
    /// the deadline is `Unavailable` ([`Unavailable::CheckTimedOut`]). The
    /// timeout leaves the walks alone: a late answer is applied under the
    /// walk rules.
    #[must_use]
    pub fn current(&self, workspace: Option<&WorkspaceRoot>, work_area: &Path) -> VaultStatus {
        self.current_validated(workspace, work_area, &|path, workspace, work_area| {
            validate_root(path, workspace, work_area).map(|_| ())
        })
    }

    /// [`Self::current`] with the unlocked re-validation injected: tests
    /// drive the interleaving between that validation and the re-lock
    /// through `validate` (issue #265).
    fn current_validated(
        &self,
        workspace: Option<&WorkspaceRoot>,
        work_area: &Path,
        validate: &Revalidate<'_>,
    ) -> VaultStatus {
        let (path, generation, observed) = {
            let mut slot = self.slot();
            match (&slot.status, &slot.path) {
                (VaultStatus::Clear, Some(path)) => (path.clone(), slot.generation, slot.observed),
                (VaultStatus::Checking, _) => {
                    let overdue = slot
                        .running
                        .last()
                        .is_some_and(|walk| walk.started.elapsed() >= self.deadline);
                    if overdue {
                        slot.status = VaultStatus::Unavailable(Unavailable::CheckTimedOut);
                    }
                    return slot.status.clone();
                }
                _ => return slot.status.clone(),
            }
        };
        match validate(&path, workspace, work_area) {
            // The validation ran without the lock, so a pick, a check or an
            // answer may have changed the state meanwhile: the recorded
            // state has the last word, never the earlier `Clear` snapshot.
            Ok(()) => self.slot().status.clone(),
            Err(reason) => {
                let mut slot = self.slot();
                // A pick, a check or an answer that came meanwhile has the
                // last word. Otherwise this is the newest observation: the
                // walks started so far are older than it.
                if slot.generation == generation
                    && slot.observed == observed
                    && slot.status == VaultStatus::Clear
                {
                    slot.status = VaultStatus::Unavailable(reason);
                    slot.observed = slot.walk_id;
                }
                slot.status.clone()
            }
        }
    }

    /// Whether a vault feature or a gated handoff command may run: the
    /// vault is not configured, or it is `Clear` after
    /// [`Self::current`]'s re-validation.
    ///
    /// # Errors
    ///
    /// The [`GateRefusal`] naming the state that blocks.
    pub fn gate(
        &self,
        workspace: Option<&WorkspaceRoot>,
        work_area: &Path,
    ) -> Result<(), GateRefusal> {
        match self.current(workspace, work_area) {
            VaultStatus::NotConfigured | VaultStatus::Clear => Ok(()),
            VaultStatus::Checking => Err(GateRefusal::Checking),
            VaultStatus::Blocked { .. } => Err(GateRefusal::Blocked),
            VaultStatus::Unavailable(reason) => Err(GateRefusal::Unavailable(reason)),
        }
    }
}

/// One running diagnostic. [`Self::finish`] records its answer under the
/// walk rules (module docs); a run dropped without one (a panic) records
/// [`Unavailable::CheckFailed`] under rule 5, so the vault never stays
/// `Checking` for good.
pub struct CheckRun<'a> {
    state: &'a VaultState,
    /// [`Slot::generation`] at this run's start.
    generation: u64,
    /// This run's walk id ([`Slot::walk_id`] at its start).
    walk: u64,
    path: PathBuf,
    answered: bool,
}

impl CheckRun<'_> {
    /// The vault this run checks.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Record `status` as this run's answer, and return the status the
    /// vault holds now (the answer, or the newer state that made it stale).
    #[cfg(test)]
    pub fn finish(self, status: VaultStatus) -> VaultStatus {
        self.finish_with_follow_up(status).0
    }

    /// [`Self::finish`], plus whether the vault still needs a walk (walk
    /// rule 4): it is configured, still unanswered (`Checking` or timed
    /// out), and no walk of its own is running, whichever walk ended.
    pub fn finish_with_follow_up(mut self, status: VaultStatus) -> (VaultStatus, bool) {
        self.answered = true;
        self.record(Some(status))
    }

    /// `answer` is `None` for a run that ended without one (rule 5).
    fn record(&self, answer: Option<VaultStatus>) -> (VaultStatus, bool) {
        let mut slot = self.state.slot();
        slot.running.retain(|walk| walk.id != self.walk);
        if self.generation == slot.generation && self.walk > slot.observed {
            match answer {
                Some(status) => {
                    slot.status = status;
                    slot.observed = self.walk;
                }
                None if self.walk == slot.walk_id => {
                    slot.status = VaultStatus::Unavailable(Unavailable::CheckFailed);
                }
                None => {}
            }
        }
        let unanswered = matches!(
            slot.status,
            VaultStatus::Checking | VaultStatus::Unavailable(Unavailable::CheckTimedOut)
        );
        let generation = slot.generation;
        let walking = slot
            .running
            .iter()
            .any(|walk| walk.generation == generation);
        let follow_up = slot.path.is_some() && unanswered && !walking;
        (slot.status.clone(), follow_up)
    }
}

impl Drop for CheckRun<'_> {
    fn drop(&mut self) {
        if !self.answered {
            let (_, follow_up) = self.record(None);
            if follow_up {
                // A walk that ends by panic has no thread left to start the
                // follow-up walk a waiting vault needs (walk rule 4), so the
                // waiting vault records a retryable failure instead of
                // staying `Checking` with nothing running: the banner then
                // offers Check again.
                let mut slot = self.state.slot();
                let generation = slot.generation;
                let walking = slot
                    .running
                    .iter()
                    .any(|walk| walk.generation == generation);
                let unanswered = matches!(
                    slot.status,
                    VaultStatus::Checking | VaultStatus::Unavailable(Unavailable::CheckTimedOut)
                );
                if slot.path.is_some() && unanswered && !walking {
                    slot.status = VaultStatus::Unavailable(Unavailable::CheckFailed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use omnifrons_app::WorkspaceRoot;
    use omnifrons_app::vault::{VaultInventoryError, VaultInventoryPort, VaultListing, VaultRoot};
    use omnifrons_domain::handoff::manifest::RepoPath;
    use omnifrons_domain::vault::{
        BlockReason, BlockingEntry, Incomplete, MarkdownEntry, MarkdownState,
    };

    use super::{
        GateRefusal, MAX_VAULT_WALKS, Unavailable, VAULT_CHECK_DEADLINE, VAULT_CONFIG_FILE,
        VAULT_CONFIG_SCHEMA, VaultConfigError, VaultConfigStore, VaultState, VaultStatus,
        diagnose_vault,
    };

    /// A scratch directory under the system temporary directory, removed on
    /// drop.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "omnifrons-vault-{label}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self(path.canonicalize().expect("canonical scratch"))
        }

        fn dir(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(&path).expect("subdirectory");
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A port that answers what it was given and records nothing else.
    struct Listing(Result<VaultListing, VaultInventoryError>);

    impl VaultInventoryPort for Listing {
        fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
            self.0.clone()
        }
    }

    fn note(path: &str, state: MarkdownState) -> MarkdownEntry {
        MarkdownEntry {
            path: RepoPath::new(path).expect("path"),
            state,
        }
    }

    fn empty_listing() -> Listing {
        Listing(Ok(VaultListing::default()))
    }

    /// The vault, a workspace, and the work area, as sibling directories.
    struct Layout {
        scratch: TestDir,
        vault: PathBuf,
        workspace: WorkspaceRoot,
        work_area: PathBuf,
    }

    impl Layout {
        fn new() -> Self {
            let scratch = TestDir::new("layout");
            let vault = scratch.dir("vault");
            let workspace = WorkspaceRoot::new(scratch.dir("workspace")).expect("workspace");
            let work_area = scratch.0.join("work-area");
            Self {
                scratch,
                vault,
                workspace,
                work_area,
            }
        }

        fn app_data(&self) -> PathBuf {
            self.scratch.dir("app-data")
        }

        /// A state with the vault configured and a diagnostic that found
        /// it clear.
        fn clear_state(&self) -> VaultState {
            self.clear_state_within(VAULT_CHECK_DEADLINE)
        }

        /// The same, with a check deadline of `deadline`.
        fn clear_state_within(&self, deadline: std::time::Duration) -> VaultState {
            let state = VaultState::open_with_deadline(&self.app_data(), deadline);
            let root =
                VaultRoot::new(&self.vault, &[&self.workspace], &self.work_area).expect("root");
            state.configure(&root).expect("configure");
            let run = state.begin_check().expect("a vault is configured");
            run.finish(VaultStatus::Clear);
            state
        }
    }

    // ---- The device configuration file ------------------------------------

    /// S2 "queda guardada en la configuración de la app": a saved path reads
    /// back, under the schema token, in an owner-only file with no
    /// temporary file left beside it.
    #[test]
    fn a_saved_vault_reads_back_from_an_owner_only_versioned_file() {
        let scratch = TestDir::new("config");
        let store = VaultConfigStore::under(&scratch.0);
        assert_eq!(store.load(), Ok(None), "nothing stored yet");
        let vault = scratch.dir("somewhere");
        store.save(&vault).expect("save");
        assert_eq!(store.load(), Ok(Some(vault.clone())));
        let text = std::fs::read_to_string(scratch.0.join(VAULT_CONFIG_FILE)).expect("file");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["schema"], VAULT_CONFIG_SCHEMA);
        assert_eq!(value["path"], vault.to_str().expect("utf-8"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(scratch.0.join(VAULT_CONFIG_FILE))
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "owner-only file");
        }
        let names: Vec<_> = std::fs::read_dir(&scratch.0)
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .filter(|name| name.to_string_lossy().contains(".tmp"))
            .collect();
        assert!(names.is_empty(), "no temporary file is left: {names:?}");
    }

    /// The write is atomic: a save replaces the whole file, and a save that
    /// fails leaves the earlier configuration readable.
    #[test]
    fn a_save_replaces_the_file_whole_and_a_failed_save_keeps_the_old_one() {
        let scratch = TestDir::new("atomic");
        let store = VaultConfigStore::under(&scratch.0);
        let first = scratch.dir("first");
        let second = scratch.dir("second");
        store.save(&first).expect("first");
        store.save(&second).expect("second");
        assert_eq!(store.load(), Ok(Some(second.clone())));

        // A directory sitting at the temporary file's name makes the write
        // fail before the rename.
        let temp = scratch
            .0
            .join(format!(".{VAULT_CONFIG_FILE}.{}.tmp", std::process::id()));
        std::fs::create_dir(&temp).expect("blocking directory");
        std::fs::write(temp.join("keep"), b"x").expect("non-empty directory");
        assert_eq!(store.save(&first), Err(VaultConfigError::WriteFailed));
        assert_eq!(store.load(), Ok(Some(second)), "the earlier file stands");
    }

    /// A stored file this version cannot read is an error, never "no
    /// vault": every shape that is not a current, absolute-path file.
    #[test]
    fn an_unreadable_configuration_is_an_error_not_an_absent_vault() {
        let scratch = TestDir::new("corrupt");
        let store = VaultConfigStore::under(&scratch.0);
        let file = scratch.0.join(VAULT_CONFIG_FILE);
        let cases: [(&str, Vec<u8>); 6] = [
            ("not json", b"not json".to_vec()),
            (
                "another schema",
                br#"{"schema":"omnifrons.vault-config/2","path":"/x"}"#.to_vec(),
            ),
            (
                "a relative path",
                br#"{"schema":"omnifrons.vault-config/1","path":"x/y"}"#.to_vec(),
            ),
            (
                "an unknown field",
                br#"{"schema":"omnifrons.vault-config/1","path":"/x","extra":1}"#.to_vec(),
            ),
            (
                "no path",
                br#"{"schema":"omnifrons.vault-config/1"}"#.to_vec(),
            ),
            ("over the size bound", vec![b' '; 20 * 1024]),
        ];
        for (label, bytes) in cases {
            std::fs::write(&file, bytes).expect("write");
            assert_eq!(store.load(), Err(VaultConfigError::Corrupt), "{label}");
        }
    }

    // ---- The state ---------------------------------------------------------

    /// No stored vault: nothing is configured and nothing is checked.
    #[test]
    fn a_state_with_no_stored_vault_is_not_configured() {
        let scratch = TestDir::new("none");
        let state = VaultState::open(&scratch.0);
        assert_eq!(state.recorded(), VaultStatus::NotConfigured);
        assert_eq!(state.path(), None);
        assert!(state.begin_check().is_none(), "nothing to check");
        assert_eq!(state.recorded(), VaultStatus::NotConfigured);
    }

    /// A stored vault starts `Checking`, never `Clear`: the startup check
    /// is what moves it on.
    #[test]
    fn a_stored_vault_starts_checking() {
        let scratch = TestDir::new("stored");
        let vault = scratch.dir("vault");
        VaultConfigStore::under(&scratch.0)
            .save(&vault)
            .expect("save");
        let state = VaultState::open(&scratch.0);
        assert_eq!(state.recorded(), VaultStatus::Checking);
        assert_eq!(state.path(), Some(vault));
    }

    /// A damaged file fails closed: unavailable, and nothing to check, so a
    /// re-check cannot clear it; picking a vault again replaces it.
    #[test]
    fn a_damaged_configuration_fails_closed_until_a_vault_is_picked_again() {
        let layout = Layout::new();
        let dir = layout.app_data();
        std::fs::write(dir.join(VAULT_CONFIG_FILE), b"garbage").expect("write");
        let state = VaultState::open(&dir);
        assert_eq!(
            state.recorded(),
            VaultStatus::Unavailable(Unavailable::ConfigUnreadable)
        );
        assert!(state.begin_check().is_none());
        assert_eq!(
            state.gate(None, &layout.work_area),
            Err(GateRefusal::Unavailable(Unavailable::ConfigUnreadable))
        );
        let root =
            VaultRoot::new(&layout.vault, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert_eq!(state.recorded(), VaultStatus::Checking);
    }

    /// Configuring stores the vault (a new state over the same directory
    /// finds it) and makes it `Checking`.
    #[test]
    fn configuring_stores_the_vault_and_starts_a_check() {
        let layout = Layout::new();
        let dir = layout.app_data();
        let state = VaultState::open(&dir);
        let root =
            VaultRoot::new(&layout.vault, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert_eq!(state.recorded(), VaultStatus::Checking);
        assert_eq!(state.path(), Some(root.path().to_path_buf()));
        let reopened = VaultState::open(&dir);
        assert_eq!(reopened.path(), Some(root.path().to_path_buf()));
    }

    /// A configuration that cannot be stored changes nothing.
    #[test]
    fn a_failed_configuration_write_changes_nothing() {
        let layout = Layout::new();
        let dir = layout.app_data();
        let state = VaultState::open(&dir);
        let root =
            VaultRoot::new(&layout.vault, &[&layout.workspace], &layout.work_area).expect("root");
        // A non-empty directory at the temporary file's name makes the
        // write fail.
        let temp = dir.join(format!(".{VAULT_CONFIG_FILE}.{}.tmp", std::process::id()));
        std::fs::create_dir(&temp).expect("blocking directory");
        std::fs::write(temp.join("keep"), b"x").expect("non-empty directory");
        assert_eq!(state.configure(&root), Err(VaultConfigError::WriteFailed));
        assert_eq!(state.recorded(), VaultStatus::NotConfigured);
        assert_eq!(state.path(), None);
        assert!(!dir.join(VAULT_CONFIG_FILE).exists(), "nothing was stored");
    }

    /// A check records its answer and returns what the vault holds.
    #[test]
    fn a_check_records_its_answer() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let run = state.begin_check().expect("configured");
        assert_eq!(state.recorded(), VaultStatus::Checking);
        assert_eq!(run.path(), layout.vault.canonicalize().expect("canonical"));
        let blocked = VaultStatus::Blocked {
            entries: vec![BlockingEntry {
                path: RepoPath::new("a.md").expect("path"),
                reason: BlockReason::CloudOnly,
            }],
            incomplete: None,
        };
        assert_eq!(run.finish(blocked.clone()), blocked);
        assert_eq!(state.recorded(), blocked);
    }

    /// A vault picked while a check runs makes its answer stale: the old
    /// answer is dropped and the new vault stays `Checking`.
    #[test]
    fn a_pick_during_a_check_makes_the_old_answer_stale() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let run = state.begin_check().expect("configured");
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert_eq!(run.finish(VaultStatus::Clear), VaultStatus::Checking);
        assert_eq!(state.recorded(), VaultStatus::Checking);
    }

    /// A check that ends without an answer (a panic unwinding through it)
    /// leaves the vault unavailable, not `Checking` for good.
    #[test]
    fn a_check_that_never_answers_leaves_the_vault_unavailable() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _run = state.begin_check().expect("configured");
            panic!("the diagnostic panics");
        }));
        assert!(outcome.is_err());
        assert_eq!(
            state.recorded(),
            VaultStatus::Unavailable(Unavailable::CheckFailed)
        );
    }

    // ---- The check deadline --------------------------------------------------

    /// R4 (T2 review): a walk that stalls must not leave the vault
    /// `Checking`, and so every gated command refused, for good. A walk
    /// still running at its deadline turns the vault `Unavailable` with its
    /// own reason, and the gate names it.
    #[test]
    fn a_walk_past_its_deadline_makes_the_vault_unavailable() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let _run = state.begin_check().expect("configured");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Unavailable(Unavailable::CheckTimedOut)
        );
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Err(GateRefusal::Unavailable(Unavailable::CheckTimedOut))
        );
    }

    /// A walk inside its deadline is still `Checking`, as before.
    #[test]
    fn a_walk_inside_its_deadline_stays_checking() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::from_secs(3600));
        let _run = state.begin_check().expect("configured");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Checking
        );
    }

    /// A check asked for while the newest walk is still inside its deadline
    /// starts nothing and leaves the status as it is; once the walk ends a
    /// check can start again.
    #[test]
    fn a_check_does_not_start_while_a_walk_is_inside_its_deadline() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::from_secs(3600));
        let run = state.begin_check().expect("configured");
        assert!(state.begin_check().is_none(), "the walk is running");
        assert_eq!(
            state.recorded(),
            VaultStatus::Checking,
            "the refused check changed nothing"
        );
        run.finish(VaultStatus::Clear);
        assert!(state.begin_check().is_some(), "the walk ended");
    }

    /// R3 and R4 (T2c review): a check past the deadline may start another
    /// walk of the same vault, but the walk it passed over is not discarded:
    /// the first answer to arrive is applied, so a slow vault whose walk
    /// takes longer than the deadline still ends up answered however often
    /// Check again is pressed.
    #[test]
    fn a_check_after_the_deadline_starts_a_new_walk_and_the_old_answer_still_counts() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let old = state.begin_check().expect("configured");
        let timed_out = VaultStatus::Unavailable(Unavailable::CheckTimedOut);
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            timed_out
        );
        let new = state
            .begin_check()
            .expect("the old walk is past its deadline");
        assert_eq!(state.recorded(), VaultStatus::Checking);
        let (answer, follow_up) = old.finish_with_follow_up(VaultStatus::Clear);
        assert_eq!(
            answer,
            VaultStatus::Clear,
            "the nearly finished walk counts"
        );
        assert!(!follow_up, "the vault is answered");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Clear,
            "the banner can clear while the newer walk still runs"
        );
        let blocked = VaultStatus::Blocked {
            entries: Vec::new(),
            incomplete: None,
        };
        assert_eq!(
            new.finish(blocked.clone()),
            blocked,
            "a newer observation replaces an older one"
        );
        assert_eq!(state.recorded(), blocked);
    }

    /// An answer of the same vault that was observed before the one already
    /// applied is dropped: a walk that started earlier and finishes later
    /// must not undo a newer observation.
    #[test]
    fn an_older_answer_arriving_after_a_newer_one_is_dropped() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let old = state.begin_check().expect("configured");
        let new = state.begin_check().expect("past the deadline");
        let blocked = VaultStatus::Blocked {
            entries: Vec::new(),
            incomplete: None,
        };
        assert_eq!(new.finish(blocked.clone()), blocked);
        let (answer, follow_up) = old.finish_with_follow_up(VaultStatus::Clear);
        assert_eq!(answer, blocked, "the older observation does not apply");
        assert!(!follow_up);
        assert_eq!(state.recorded(), blocked);
    }

    /// A walk that fails (panics) after a newer walk answered does not undo
    /// that answer either.
    #[test]
    fn a_failed_older_walk_does_not_undo_a_newer_answer() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let old = state.begin_check().expect("configured");
        let new = state.begin_check().expect("past the deadline");
        assert_eq!(new.finish(VaultStatus::Clear), VaultStatus::Clear);
        drop(old);
        assert_eq!(state.recorded(), VaultStatus::Clear);
    }

    /// R3 (T2b review): running walks, abandoned ones included, are capped
    /// at [`MAX_VAULT_WALKS`]; at the cap no walk starts and the vault stays
    /// `check-timed-out`; an ending walk frees a place.
    #[test]
    fn running_walks_are_capped_and_the_vault_stays_timed_out_at_the_cap() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let mut runs: Vec<_> = (0..MAX_VAULT_WALKS)
            .map(|_| state.begin_check().expect("below the cap"))
            .collect();
        assert!(state.begin_check().is_none(), "at the cap");
        let timed_out = VaultStatus::Unavailable(Unavailable::CheckTimedOut);
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            timed_out
        );
        assert!(state.begin_check().is_none(), "still at the cap");
        assert_eq!(
            state.recorded(),
            timed_out,
            "the refused check changed nothing"
        );
        runs.remove(0).finish(VaultStatus::Clear);
        assert!(state.begin_check().is_some(), "an ended walk freed a place");
    }

    /// R3 (T2c review): a vault picked at the cap has no walk of its own; the
    /// end of any walk, not only the newest, asks for one, and it starts
    /// within the cap while the newest walk stays hung.
    #[test]
    fn a_pick_at_the_cap_is_walked_when_an_older_walk_ends() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let mut runs: Vec<_> = (0..MAX_VAULT_WALKS)
            .map(|_| state.begin_check().expect("below the cap"))
            .collect();
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert!(state.begin_check().is_none(), "at the cap");
        // The oldest walk ends; the newest stays hung.
        let (answer, follow_up) = runs.remove(0).finish_with_follow_up(VaultStatus::Clear);
        assert_eq!(answer, VaultStatus::Checking, "another vault's answer");
        assert!(follow_up, "the picked vault has no walk of its own");
        let picked = state.begin_check().expect("a place is free");
        assert_eq!(picked.path(), other.as_path());
        // With its own walk running, the end of another walk asks for nothing.
        let (_, follow_up) = runs.remove(0).finish_with_follow_up(VaultStatus::Clear);
        assert!(!follow_up, "the picked vault is being walked");
        assert_eq!(picked.finish(VaultStatus::Clear), VaultStatus::Clear);
    }

    /// Codex P2 (4856738689): a vault picked while an earlier vault's walk
    /// runs inside its deadline gets no walk of its own; when that earlier
    /// walk panics, no thread is left to start one, so the waiting vault
    /// records a retryable failure instead of staying `Checking` with
    /// nothing running and no Check again.
    #[test]
    fn a_vault_waiting_on_an_earlier_walk_that_panics_can_be_checked_again() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::from_hours(1));
        let earlier = state.begin_check().expect("configured");
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert!(
            state.begin_check().is_none(),
            "the earlier walk is inside its deadline"
        );
        // The earlier walk panics: its run is dropped unanswered.
        drop(earlier);
        assert_eq!(
            state.recorded(),
            VaultStatus::Unavailable(Unavailable::CheckFailed),
            "the waiting vault offers Check again"
        );
        let picked = state.begin_check().expect("Check again starts a walk");
        assert_eq!(picked.path(), other.as_path());
        assert_eq!(picked.finish(VaultStatus::Clear), VaultStatus::Clear);
    }

    /// The late answer of the walk that timed out is applied when no newer
    /// check superseded it, and the next read shows it instead of the
    /// timeout: the vault was checked after all.
    #[test]
    fn the_late_answer_of_a_timed_out_walk_is_applied_and_the_next_read_shows_it() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let run = state.begin_check().expect("configured");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Unavailable(Unavailable::CheckTimedOut)
        );
        assert_eq!(run.finish(VaultStatus::Clear), VaultStatus::Clear);
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Clear,
            "the read after the late walk shows its answer"
        );
        assert_eq!(state.recorded(), VaultStatus::Clear);
    }

    /// A vault picked while a walk runs supersedes that walk's answer,
    /// which is dropped; the new vault's check can start once the old walk
    /// ended.
    #[test]
    fn a_pick_during_a_walk_makes_the_late_answer_stale() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::from_secs(3600));
        let run = state.begin_check().expect("configured");
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert!(state.begin_check().is_none(), "the old walk still runs");
        let (answer, follow_up) = run.finish_with_follow_up(VaultStatus::Clear);
        assert_eq!(answer, VaultStatus::Checking);
        assert!(follow_up, "the pick still needs its walk");
        assert!(
            state.begin_check().is_some(),
            "the new vault can be checked"
        );
    }

    /// R3 (T2b review): a vault picked after the old walk's deadline reads
    /// `check-timed-out` until it is walked, and the new rule lets it be
    /// walked now: the pick is not stuck behind the stalled walk.
    #[test]
    fn a_pick_after_the_timeout_can_be_walked_at_once() {
        let layout = Layout::new();
        let state = layout.clear_state_within(std::time::Duration::ZERO);
        let old = state.begin_check().expect("configured");
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        state.configure(&root).expect("configure");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Unavailable(Unavailable::CheckTimedOut),
            "the pick reads timed out until it is walked"
        );
        let new = state
            .begin_check()
            .expect("the old walk is past its deadline");
        assert_eq!(new.path(), other.as_path());
        let (answer, follow_up) = old.finish_with_follow_up(VaultStatus::Clear);
        assert_eq!(answer, VaultStatus::Checking, "the old answer is dropped");
        assert!(!follow_up);
        assert_eq!(new.finish(VaultStatus::Clear), VaultStatus::Clear);
        assert_eq!(state.recorded(), VaultStatus::Clear);
    }

    // ---- The diagnostic ------------------------------------------------------

    /// A vault with only local notes is clear.
    #[test]
    fn a_vault_with_only_local_notes_is_clear() {
        let layout = Layout::new();
        let port = Listing(Ok(VaultListing {
            entries: vec![note("a.md", MarkdownState::Local)],
            incomplete: None,
        }));
        assert_eq!(
            diagnose_vault(
                &layout.vault,
                Some(&layout.workspace),
                &layout.work_area,
                &port
            ),
            VaultStatus::Clear
        );
    }

    /// The blocking notes and the incomplete notice come through as the
    /// domain decided them.
    #[test]
    fn blocking_notes_and_an_incomplete_listing_come_through() {
        let layout = Layout::new();
        let port = Listing(Ok(VaultListing {
            entries: vec![
                note("b.md", MarkdownState::Unreadable),
                note("a.md", MarkdownState::CloudOnly),
                note("c.md", MarkdownState::Local),
            ],
            incomplete: Some(Incomplete::EntryCapReached),
        }));
        let VaultStatus::Blocked {
            entries,
            incomplete,
        } = diagnose_vault(
            &layout.vault,
            Some(&layout.workspace),
            &layout.work_area,
            &port,
        )
        else {
            panic!("blocked");
        };
        let found: Vec<_> = entries
            .iter()
            .map(|entry| (entry.path.as_str().to_string(), entry.reason))
            .collect();
        assert_eq!(
            found,
            vec![
                ("a.md".to_string(), BlockReason::CloudOnly),
                ("b.md".to_string(), BlockReason::Unreadable)
            ]
        );
        assert_eq!(incomplete, Some(Incomplete::EntryCapReached));
    }

    /// Every way the vault can fail its location or its listing is its own
    /// unavailable reason.
    #[test]
    fn each_location_and_listing_failure_has_its_own_reason() {
        let layout = Layout::new();
        let check = |path: &Path, port: &Listing| {
            diagnose_vault(path, Some(&layout.workspace), &layout.work_area, port)
        };
        assert_eq!(
            check(&layout.scratch.0.join("missing"), &empty_listing()),
            VaultStatus::Unavailable(Unavailable::NotUsable)
        );
        assert_eq!(
            check(&layout.workspace.path().join("inside"), &empty_listing()),
            VaultStatus::Unavailable(Unavailable::NotUsable),
            "a path that does not exist is not usable, whatever it is under"
        );
        let inside = layout.workspace.path().join("notes");
        std::fs::create_dir(&inside).expect("dir");
        assert_eq!(
            check(&inside, &empty_listing()),
            VaultStatus::Unavailable(Unavailable::InsideWorkspace)
        );
        assert_eq!(
            check(&layout.scratch.0, &empty_listing()),
            VaultStatus::Unavailable(Unavailable::ContainsWorkspace)
        );
        // The work area must exist to be chosen as a vault: the check
        // itself never creates it.
        std::fs::create_dir(&layout.work_area).expect("work area");
        assert_eq!(
            check(&layout.work_area, &empty_listing()),
            VaultStatus::Unavailable(Unavailable::InsideWorkArea)
        );
        assert_eq!(
            check(
                &layout.vault,
                &Listing(Err(VaultInventoryError::RootUnreadable))
            ),
            VaultStatus::Unavailable(Unavailable::RootUnreadable)
        );
        assert_eq!(
            check(
                &layout.vault,
                &Listing(Err(VaultInventoryError::IgnoreRulesUnavailable))
            ),
            VaultStatus::Unavailable(Unavailable::IgnoreRulesUnavailable)
        );
        // A work area that resolves inside the workspace cannot be opened,
        // so the vault cannot be checked against it.
        let in_workspace = layout.workspace.path().join("work-area");
        assert_eq!(
            diagnose_vault(
                &layout.vault,
                Some(&layout.workspace),
                &in_workspace,
                &empty_listing()
            ),
            VaultStatus::Unavailable(Unavailable::WorkAreaUnusable)
        );
    }

    /// The vault holding the work area is its own reason.
    #[test]
    fn a_vault_that_holds_the_work_area_is_refused() {
        let layout = Layout::new();
        let holder = layout.scratch.dir("holder");
        let work_area = holder.join("work-area");
        assert_eq!(
            diagnose_vault(&holder, None, &work_area, &empty_listing()),
            VaultStatus::Unavailable(Unavailable::ContainsWorkArea)
        );
    }

    // ---- Re-validation and the gate -------------------------------------------

    /// A `Clear` vault is re-validated on every read: a deleted directory,
    /// then a workspace picked over it, each make it unavailable at once.
    #[test]
    fn a_clear_vault_is_revalidated_against_the_current_workspace() {
        let layout = Layout::new();
        let state = layout.clear_state();
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Clear
        );
        let over = WorkspaceRoot::new(layout.vault.clone()).expect("workspace over the vault");
        assert_eq!(
            state.current(Some(&over), &layout.work_area),
            VaultStatus::Unavailable(Unavailable::InsideWorkspace)
        );
        assert_eq!(
            state.recorded(),
            VaultStatus::Unavailable(Unavailable::InsideWorkspace),
            "the finding is kept"
        );

        let layout = Layout::new();
        let state = layout.clear_state();
        std::fs::remove_dir_all(&layout.vault).expect("remove");
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Unavailable(Unavailable::NotUsable)
        );
    }

    /// Issue #265: the re-validation of a `Clear` vault runs without the
    /// slot lock. A pick that lands while it runs has the last word: the
    /// reader sees the recorded state, never the earlier `Clear` snapshot.
    #[test]
    fn a_pick_landing_during_the_revalidation_wins_over_the_clear_snapshot() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        let seen = state.current_validated(
            Some(&layout.workspace),
            &layout.work_area,
            &|_path, _workspace, _work_area| {
                // The interleaving: a pick between the unlock and the re-lock.
                state.configure(&root).expect("configure");
                Ok(())
            },
        );
        assert_eq!(seen, VaultStatus::Checking);
        assert_eq!(state.recorded(), VaultStatus::Checking);
    }

    /// The same interleaving when the re-validation fails: a pick that
    /// landed meanwhile is for another vault, so the failure is not applied.
    #[test]
    fn a_pick_landing_during_a_failed_revalidation_is_not_overwritten() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let other = layout.scratch.dir("other-vault");
        let root = VaultRoot::new(&other, &[&layout.workspace], &layout.work_area).expect("root");
        let seen = state.current_validated(
            Some(&layout.workspace),
            &layout.work_area,
            &|_path, _workspace, _work_area| {
                state.configure(&root).expect("configure");
                Err(Unavailable::NotUsable)
            },
        );
        assert_eq!(seen, VaultStatus::Checking);
        assert_eq!(state.recorded(), VaultStatus::Checking);
    }

    /// A walk's answer landing during the re-validation also wins.
    #[test]
    fn an_answer_landing_during_the_revalidation_wins_over_the_clear_snapshot() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let blocked = VaultStatus::Blocked {
            entries: Vec::new(),
            incomplete: Some(Incomplete::EntryCapReached),
        };
        let seen = state.current_validated(
            Some(&layout.workspace),
            &layout.work_area,
            &|_path, _workspace, _work_area| {
                let run = state.begin_check().expect("configured");
                run.finish(blocked.clone());
                Ok(())
            },
        );
        assert_eq!(seen, blocked);
    }

    /// A re-validation that succeeds with nothing in between answers
    /// `Clear`, through the injected seam as through the real one.
    #[test]
    fn a_plain_successful_revalidation_answers_clear() {
        let layout = Layout::new();
        let state = layout.clear_state();
        let seen = state.current_validated(
            Some(&layout.workspace),
            &layout.work_area,
            &|_path, _workspace, _work_area| Ok(()),
        );
        assert_eq!(seen, VaultStatus::Clear);
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Clear
        );
    }

    /// Issue #268: validating, diagnosing and re-validating the vault never
    /// creates the product work area when it does not exist.
    #[test]
    fn checking_the_vault_leaves_an_absent_work_area_absent() {
        let layout = Layout::new();
        let state = layout.clear_state();
        assert_eq!(
            state.current(Some(&layout.workspace), &layout.work_area),
            VaultStatus::Clear
        );
        assert_eq!(
            diagnose_vault(
                &layout.vault,
                Some(&layout.workspace),
                &layout.work_area,
                &empty_listing()
            ),
            VaultStatus::Clear
        );
        assert!(
            !layout.work_area.exists(),
            "the work area must not be created by a vault check"
        );
    }

    /// S3 "bloqueadas hasta que lo arregles y vuelvas a comprobar": the gate
    /// lets `not-configured` and `clear` through and refuses every other
    /// state, `checking` included.
    #[test]
    fn the_gate_passes_not_configured_and_clear_and_refuses_the_rest() {
        let layout = Layout::new();
        let none = VaultState::open(&layout.app_data());
        assert_eq!(
            none.gate(Some(&layout.workspace), &layout.work_area),
            Ok(())
        );

        let state = layout.clear_state();
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Ok(())
        );

        let run = state.begin_check().expect("configured");
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Err(GateRefusal::Checking),
            "checking fails closed"
        );
        run.finish(VaultStatus::Blocked {
            entries: Vec::new(),
            incomplete: Some(Incomplete::DirectoryUnreadable),
        });
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Err(GateRefusal::Blocked)
        );
        let run = state.begin_check().expect("configured");
        run.finish(VaultStatus::Unavailable(Unavailable::RootUnreadable));
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Err(GateRefusal::Unavailable(Unavailable::RootUnreadable))
        );
        // The way out is a check that finds the vault clear.
        let run = state.begin_check().expect("configured");
        run.finish(VaultStatus::Clear);
        assert_eq!(
            state.gate(Some(&layout.workspace), &layout.work_area),
            Ok(())
        );
    }
}
