//! Device state for the Proton Drive provider (issue #269, HAP-001-R27):
//! which `proton-drive` binary this device approved, and which publications
//! this device has verified a copy of.
//!
//! - **The provider configuration** (`provider.json`, beside the vault's
//!   `vault.json`): the approved binary's approval id and its absolute
//!   path, owner-only and written atomically. The approval itself is the
//!   shell's executable approval (`ExecutableState`'s gate): this file only
//!   says which approval is the provider's. The path never leaves this
//!   module's callers except as the binary a provider is built over; no IPC
//!   payload, error message or log line carries it, and nothing is looked
//!   up on `PATH`, ever.
//! - **The verified copies** (`verified-copies.json`): the publication ids
//!   whose bytes this device verified by digest after an explicit hydrate.
//!   Device-local, owner-only, written atomically, and never part of the
//!   Catalog (HAP-001-R27: availability is a per-device observation).
//!
//! Resolving the configuration re-runs the gate's decision every time (it
//! re-probes the file), so an approval that was revoked, or a binary that
//! changed or moved since it was approved, is [`ProviderChoice::Stale`]:
//! the provider is refused rather than silently replaced by the local
//! directory.

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use omnifrons_app::{ApprovalStoreError, GateDecision};
use omnifrons_domain::executable::{ApprovalId, ExecutableIdentity};
use omnifrons_domain::publication::PublicationIdentity;
use serde::{Deserialize, Serialize};

use crate::executable_state::{CandidateId, ExecutableState};

/// The provider configuration's file name under the application-data
/// directory.
pub const PROVIDER_CONFIG_FILE: &str = "provider.json";

/// The provider configuration's schema token.
pub const PROVIDER_CONFIG_SCHEMA: &str = "omnifrons.provider-config/1";

/// The only provider this configuration names.
pub const PROVIDER_NAME: &str = "proton-drive";

/// The verified-copies file's name under the application-data directory.
pub const VERIFIED_COPIES_FILE: &str = "verified-copies.json";

/// The verified-copies file's schema token.
pub const VERIFIED_COPIES_SCHEMA: &str = "omnifrons.verified-copies/1";

/// The CLI's cache directory under the product work area.
pub const PROTON_CACHE_DIR: &str = "proton-drive-cache";

/// The most bytes the provider configuration may hold.
const MAX_CONFIG_BYTES: u64 = 16 * 1024;

/// The most bytes the verified-copies file may hold.
const MAX_COPIES_BYTES: u64 = 1024 * 1024;

/// The most publication ids the verified-copies file records.
const MAX_COPIES: usize = 10_000;

/// Why a device file could not be read or written. Closed, so no I/O error
/// text (which can carry a path) crosses a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFileError {
    /// The file exists and could not be read.
    Unreadable,
    /// The file is not one this version reads: not JSON, another schema,
    /// over its size bound, or holding a malformed value.
    Corrupt,
    /// The binary's path is not valid UTF-8, so it cannot be stored.
    NotStorable,
    /// The file could not be written (or its bound was reached).
    WriteFailed,
}

impl std::fmt::Display for DeviceFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "the device file could not be read",
            Self::Corrupt => "the device file is not one this version reads",
            Self::NotStorable => "the location cannot be stored",
            Self::WriteFailed => "the device file could not be written",
        })
    }
}

impl std::error::Error for DeviceFileError {}

/// Read `file` up to `max` bytes; `None` when it does not exist.
pub(crate) fn read_bounded(file: &Path, max: u64) -> Result<Option<Vec<u8>>, DeviceFileError> {
    let handle = match std::fs::File::open(file) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(DeviceFileError::Unreadable),
    };
    let mut bytes = Vec::new();
    std::io::Read::take(handle, max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| DeviceFileError::Unreadable)?;
    if bytes.len() as u64 > max {
        return Err(DeviceFileError::Corrupt);
    }
    Ok(Some(bytes))
}

/// Distinguishes the scratch files of one process's concurrent writes.
static SCRATCH_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Replace `file` with `bytes` atomically and owner-only: the content is
/// written and synced to a temporary file beside it, then renamed over it,
/// so a crash leaves the old file or the new one, never a partial one.
pub(crate) fn write_atomic(file: &Path, bytes: &[u8]) -> Result<(), DeviceFileError> {
    let dir = file.parent().ok_or(DeviceFileError::WriteFailed)?;
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(DeviceFileError::WriteFailed)?;
    create_owner_only_dir(dir).map_err(|_| DeviceFileError::WriteFailed)?;
    // Unique per call, not per process: two saves in one process (a double
    // click on Approve) must never share a scratch file, or one's cleanup
    // would remove the other's content before its rename.
    let temp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SCRATCH_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = write_owner_only(&temp, bytes)
        .and_then(|()| std::fs::rename(&temp, file))
        .map_err(|_| DeviceFileError::WriteFailed);
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return written;
    }
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    Ok(())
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

/// Write `bytes` to a new owner-only file at `path` and sync it; a stale
/// file of that name is replaced.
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

/// The stored provider configuration.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StoredProvider {
    schema: String,
    provider: String,
    approval_id: String,
    path: String,
}

/// The approved binary this device's provider runs: its approval and the
/// absolute path the approval named.
#[derive(Clone, PartialEq, Eq)]
pub struct ConfiguredProvider {
    /// The executable approval that covers the binary.
    pub approval_id: ApprovalId,
    /// The approved binary's absolute path.
    pub path: PathBuf,
}

impl std::fmt::Debug for ConfiguredProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfiguredProvider")
            .field("approval_id", &self.approval_id)
            .field("path", &"<redacted>")
            .finish()
    }
}

/// The provider's device configuration file.
#[derive(Debug, Clone)]
pub struct ProviderConfigStore {
    file: PathBuf,
}

impl ProviderConfigStore {
    /// The store whose file is under `dir`; nothing is created until a
    /// provider is saved.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            file: dir.join(PROVIDER_CONFIG_FILE),
        }
    }

    /// The configured provider, or `None` when none was ever saved.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError::Unreadable`] when the file exists and cannot be
    /// read, [`DeviceFileError::Corrupt`] when it is not a configuration
    /// this version reads (another schema, a relative path, a malformed id).
    pub fn load(&self) -> Result<Option<ConfiguredProvider>, DeviceFileError> {
        let Some(bytes) = read_bounded(&self.file, MAX_CONFIG_BYTES)? else {
            return Ok(None);
        };
        let stored: StoredProvider =
            serde_json::from_slice(&bytes).map_err(|_| DeviceFileError::Corrupt)?;
        let path = PathBuf::from(&stored.path);
        let approval_id = parse_approval_id(&stored.approval_id).ok_or(DeviceFileError::Corrupt)?;
        if stored.schema != PROVIDER_CONFIG_SCHEMA
            || stored.provider != PROVIDER_NAME
            || !path.is_absolute()
        {
            return Err(DeviceFileError::Corrupt);
        }
        Ok(Some(ConfiguredProvider { approval_id, path }))
    }

    /// Store `provider` as the configured one, replacing any earlier one
    /// atomically.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError::NotStorable`] for a path that is not UTF-8,
    /// [`DeviceFileError::WriteFailed`] when the file cannot be written; the
    /// earlier configuration is then untouched.
    pub fn save(&self, provider: &ConfiguredProvider) -> Result<(), DeviceFileError> {
        let path = provider.path.to_str().ok_or(DeviceFileError::NotStorable)?;
        let text = serde_json::to_vec_pretty(&StoredProvider {
            schema: PROVIDER_CONFIG_SCHEMA.to_string(),
            provider: PROVIDER_NAME.to_string(),
            approval_id: format!("{:016x}", provider.approval_id.0),
            path: path.to_string(),
        })
        .map_err(|_| DeviceFileError::WriteFailed)?;
        write_atomic(&self.file, &text)
    }
}

/// An approval id as 16 lowercase hex characters, the wire convention of
/// `ApprovalIdDto`.
pub(crate) fn parse_approval_id(text: &str) -> Option<ApprovalId> {
    if text.len() != 16 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    u64::from_str_radix(text, 16).ok().map(ApprovalId)
}

/// Where this device's provider stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStatus {
    /// No `proton-drive` binary was ever approved; the local directory
    /// provider serves.
    NotConfigured,
    /// An approved binary is configured and still matches its approval.
    Configured,
    /// A binary is configured but its approval no longer covers it
    /// (revoked, changed, moved or unreadable): the provider is refused.
    ApprovalStale,
}

/// The provider a publication command runs over.
#[derive(Clone, PartialEq, Eq)]
pub enum ProviderChoice {
    /// The dev-mode local directory provider (no provider is configured).
    Local,
    /// The Proton Drive CLI at `binary`, an absolute path whose approval
    /// was just re-verified.
    Proton {
        /// The approved binary.
        binary: PathBuf,
        /// The SHA-256 the approval of `binary` recorded: the runner seals
        /// a copy that must hash to it, so a file put at the path after the
        /// approval never runs.
        approved: omnifrons_domain::executable::Sha256Digest,
    },
    /// A provider is configured but its approval is stale: nothing runs.
    Stale,
}

impl std::fmt::Debug for ProviderChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Local => "Local",
            Self::Proton { .. } => "Proton { binary: <redacted> }",
            Self::Stale => "Stale",
        })
    }
}

impl ProviderChoice {
    /// The status this choice reports.
    #[must_use]
    pub const fn status(&self) -> ProviderStatus {
        match self {
            Self::Local => ProviderStatus::NotConfigured,
            Self::Proton { .. } => ProviderStatus::Configured,
            Self::Stale => ProviderStatus::ApprovalStale,
        }
    }
}

/// Why approving a probed binary as the provider failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApproveError {
    /// No probed candidate has that id.
    UnknownCandidate,
    /// The approval store could not be written.
    ApprovalStore,
    /// The provider configuration could not be written.
    Config(DeviceFileError),
}

/// This shell's managed state for the provider's device configuration.
#[derive(Debug, Clone)]
pub struct ProviderSetup {
    config: ProviderConfigStore,
}

impl ProviderSetup {
    /// The setup whose configuration is under `dir`.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            config: ProviderConfigStore::under(dir),
        }
    }

    /// The provider this device runs now. Re-probes the approved binary
    /// through the executable gate: blocking, and a hash of the file.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError`] when the configuration cannot be read.
    pub fn resolve(
        &self,
        executables: &ExecutableState,
    ) -> Result<ProviderChoice, DeviceFileError> {
        let Some(configured) = self.config.load()? else {
            return Ok(ProviderChoice::Local);
        };
        let decision = executables.gate().decide(configured.approval_id);
        Ok(match decision {
            GateDecision::Allowed { executable, .. }
                if executable.identity.canonical_path == configured.path =>
            {
                ProviderChoice::Proton {
                    binary: configured.path,
                    approved: executable.identity.sha256,
                }
            }
            _ => ProviderChoice::Stale,
        })
    }

    /// Approve the probed candidate `candidate` as the provider's binary:
    /// the shell's executable approval records it, and the configuration
    /// names that approval and its canonical path.
    ///
    /// # Errors
    ///
    /// [`ApproveError`]; nothing is configured on any of them (an approval
    /// recorded before a configuration write failed stays on the
    /// approvals list, where the user can revoke it).
    pub fn approve(
        &self,
        executables: &ExecutableState,
        candidate: CandidateId,
    ) -> Result<(), ApproveError> {
        let identity: ExecutableIdentity = executables
            .candidates()
            .get(candidate)
            .cloned()
            .ok_or(ApproveError::UnknownCandidate)?;
        let record = executables
            .gate()
            .approve_candidate(identity)
            .map_err(|_: ApprovalStoreError| ApproveError::ApprovalStore)?;
        self.config
            .save(&ConfiguredProvider {
                approval_id: record.approval_id,
                path: record.identity.canonical_path,
            })
            .map_err(ApproveError::Config)
    }
}

/// The stored verified-copies shape.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StoredCopies {
    schema: String,
    publication_ids: Vec<String>,
}

/// The publications this device verified a copy of after a hydrate:
/// publication ids only, as lowercase hex.
#[derive(Debug, Clone)]
pub struct VerifiedCopiesStore {
    file: PathBuf,
}

impl VerifiedCopiesStore {
    /// The store whose file is under `dir`.
    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            file: dir.join(VERIFIED_COPIES_FILE),
        }
    }

    /// Every publication id this device verified a copy of; empty when the
    /// file does not exist.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError::Unreadable`] or [`DeviceFileError::Corrupt`].
    pub fn load(&self) -> Result<BTreeSet<String>, DeviceFileError> {
        let Some(bytes) = read_bounded(&self.file, MAX_COPIES_BYTES)? else {
            return Ok(BTreeSet::new());
        };
        let stored: StoredCopies =
            serde_json::from_slice(&bytes).map_err(|_| DeviceFileError::Corrupt)?;
        if stored.schema != VERIFIED_COPIES_SCHEMA
            || stored.publication_ids.len() > MAX_COPIES
            || !stored
                .publication_ids
                .iter()
                .all(|id| PublicationIdentity::from_hex(id).is_some_and(|p| p.to_hex() == *id))
        {
            return Err(DeviceFileError::Corrupt);
        }
        Ok(stored.publication_ids.into_iter().collect())
    }

    /// Whether [`Self::record`] could remember `publication` now: the file
    /// is readable and valid, and has room unless the publication is
    /// already remembered (which writes nothing). Checked before a
    /// download, so a transfer that could not be remembered never starts.
    /// Writes nothing.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError::Unreadable`] or [`DeviceFileError::Corrupt`] as
    /// [`Self::load`]; [`DeviceFileError::WriteFailed`] when the file is at
    /// its bound and `publication` is not in it.
    pub fn ensure_recordable(
        &self,
        publication: &PublicationIdentity,
    ) -> Result<(), DeviceFileError> {
        let ids = self.load()?;
        if ids.contains(&publication.to_hex()) || ids.len() < MAX_COPIES {
            Ok(())
        } else {
            Err(DeviceFileError::WriteFailed)
        }
    }

    /// Remember that this device verified `publication`'s bytes. The whole
    /// file is replaced atomically; a publication already remembered
    /// writes nothing. The caller holds the publication surface lock, so
    /// two records never interleave.
    ///
    /// # Errors
    ///
    /// [`DeviceFileError`]; the earlier file is then untouched.
    pub fn record(&self, publication: &PublicationIdentity) -> Result<(), DeviceFileError> {
        let mut ids = self.load()?;
        if !ids.insert(publication.to_hex()) {
            return Ok(());
        }
        if ids.len() > MAX_COPIES {
            return Err(DeviceFileError::WriteFailed);
        }
        let text = serde_json::to_vec_pretty(&StoredCopies {
            schema: VERIFIED_COPIES_SCHEMA.to_string(),
            publication_ids: ids.into_iter().collect(),
        })
        .map_err(|_| DeviceFileError::WriteFailed)?;
        write_atomic(&self.file, &text)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::ApproveError;
    use super::{
        ConfiguredProvider, DeviceFileError, PROVIDER_CONFIG_FILE, ProviderChoice,
        ProviderConfigStore, ProviderSetup, ProviderStatus, VERIFIED_COPIES_FILE,
        VERIFIED_COPIES_SCHEMA, VerifiedCopiesStore,
    };
    #[cfg(unix)]
    use crate::executable_state::CandidateId;
    use crate::executable_state::ExecutableState;
    use omnifrons_domain::executable::ApprovalId;
    #[cfg(unix)]
    use omnifrons_domain::executable::ExecutableIdentity;
    use omnifrons_domain::publication::PublicationIdentity;
    use std::path::{Path, PathBuf};

    /// A drop-guard temp directory.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-provider-state-test-{}-{label}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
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

    #[cfg(unix)]
    fn id(n: u8) -> PublicationIdentity {
        PublicationIdentity(omnifrons_domain::executable::Sha256Digest([n; 32]))
    }

    /// A file the prober accepts as an executable, with `body` as content.
    #[cfg(unix)]
    fn executable(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("binary");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path
    }

    /// Probe `path` into `state`'s candidate table, as the picker does.
    #[cfg(unix)]
    fn probe(state: &ExecutableState, path: &Path) -> CandidateId {
        use omnifrons_app::ExecutableProber as _;
        match omnifrons_adapters::FsExecutableProber::new().probe(path) {
            omnifrons_app::ProbeOutcome::Identity(found) => {
                let identity: ExecutableIdentity = found.identity;
                state.candidates().insert(identity)
            }
            other => panic!("not probed: {other:?}"),
        }
    }

    // -- the configuration file --

    #[test]
    fn an_unconfigured_device_has_no_provider() {
        let dir = TempDir::new("none");
        assert_eq!(ProviderConfigStore::under(dir.path()).load(), Ok(None));
    }

    /// The path and approval round-trip, the file is owner-only, and a
    /// second save replaces the first whole.
    #[cfg(unix)]
    #[test]
    fn a_saved_provider_reads_back_from_an_owner_only_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("roundtrip");
        let store = ProviderConfigStore::under(dir.path());
        let first = ConfiguredProvider {
            approval_id: ApprovalId(0x00ab_cdef_0123_4567),
            path: PathBuf::from("/opt/proton/proton-drive"),
        };
        store.save(&first).expect("saved");
        assert_eq!(store.load(), Ok(Some(first)));
        let mode = std::fs::metadata(dir.path().join(PROVIDER_CONFIG_FILE))
            .expect("file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "no group or other access");
        let second = ConfiguredProvider {
            approval_id: ApprovalId(2),
            path: PathBuf::from("/opt/other/proton-drive"),
        };
        store.save(&second).expect("replaced");
        assert_eq!(store.load(), Ok(Some(second)));
    }

    /// A configuration this version does not read is `Corrupt`, never a
    /// provider: another schema, a relative path, a malformed id, unknown
    /// fields.
    #[test]
    fn a_configuration_this_version_does_not_read_is_corrupt() {
        let dir = TempDir::new("corrupt");
        let store = ProviderConfigStore::under(dir.path());
        for text in [
            "not json",
            r#"{"schema":"omnifrons.provider-config/2","provider":"proton-drive","approvalId":"0000000000000001","path":"/x"}"#,
            r#"{"schema":"omnifrons.provider-config/1","provider":"proton-drive","approvalId":"0000000000000001","path":"relative/x"}"#,
            r#"{"schema":"omnifrons.provider-config/1","provider":"proton-drive","approvalId":"1","path":"/x"}"#,
            r#"{"schema":"omnifrons.provider-config/1","provider":"proton-drive","approvalId":"0000000000000001","path":"/x","extra":1}"#,
            r#"{"schema":"omnifrons.provider-config/1","provider":"other","approvalId":"0000000000000001","path":"/x"}"#,
        ] {
            std::fs::write(dir.path().join(PROVIDER_CONFIG_FILE), text).expect("file");
            assert_eq!(store.load(), Err(DeviceFileError::Corrupt), "{text}");
        }
    }

    /// A save that cannot complete leaves the earlier file and no scratch.
    #[cfg(unix)]
    #[test]
    fn a_failed_save_keeps_the_earlier_configuration_and_leaves_no_scratch() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("atomic");
        let store = ProviderConfigStore::under(dir.path());
        let first = ConfiguredProvider {
            approval_id: ApprovalId(1),
            path: PathBuf::from("/opt/a/proton-drive"),
        };
        store.save(&first).expect("saved");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500))
            .expect("read-only dir");
        let failed = store.save(&ConfiguredProvider {
            approval_id: ApprovalId(2),
            path: PathBuf::from("/opt/b/proton-drive"),
        });
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restored");
        if failed.is_ok() {
            // Running as a user the mode does not bind (root): nothing to
            // prove here.
            return;
        }
        assert_eq!(failed, Err(DeviceFileError::WriteFailed));
        assert_eq!(store.load(), Ok(Some(first)));
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name != PROVIDER_CONFIG_FILE)
            .collect();
        assert!(leftovers.is_empty(), "scratch left: {leftovers:?}");
    }

    // -- approval and staleness --

    #[test]
    fn with_no_configuration_the_choice_is_the_local_directory() {
        let dir = TempDir::new("local");
        let state = ExecutableState::open(dir.path().join("approvals")).expect("store");
        let setup = ProviderSetup::under(dir.path());
        let choice = setup.resolve(&state).expect("resolved");
        assert_eq!(choice, ProviderChoice::Local);
        assert_eq!(choice.status(), ProviderStatus::NotConfigured);
    }

    /// Picking and approving a binary configures it; the choice carries its
    /// path, and a candidate the shell never probed approves nothing.
    #[cfg(unix)]
    #[test]
    fn an_approved_binary_is_the_configured_provider() {
        let dir = TempDir::new("approve");
        let state = ExecutableState::open(dir.path().join("approvals")).expect("store");
        let setup = ProviderSetup::under(dir.path());
        let binary = executable(dir.path(), "proton-drive", "#!/bin/sh\nexit 0\n");
        let candidate = probe(&state, &binary);

        assert_eq!(
            setup.approve(&state, CandidateId::from_raw(9_999)),
            Err(ApproveError::UnknownCandidate)
        );
        assert_eq!(setup.resolve(&state), Ok(ProviderChoice::Local));

        setup.approve(&state, candidate).expect("approved");
        let choice = setup.resolve(&state).expect("resolved");
        let ProviderChoice::Proton {
            binary: resolved, ..
        } = &choice
        else {
            panic!("expected the Proton provider, got {choice:?}");
        };
        assert_eq!(resolved, &binary.canonicalize().expect("canonical"));
        assert_eq!(choice.status(), ProviderStatus::Configured);
    }

    /// A binary that changed after its approval is stale: the provider is
    /// refused, not replaced by the local directory.
    #[cfg(unix)]
    #[test]
    fn a_binary_that_changed_after_approval_is_stale() {
        let dir = TempDir::new("changed");
        let state = ExecutableState::open(dir.path().join("approvals")).expect("store");
        let setup = ProviderSetup::under(dir.path());
        let binary = executable(dir.path(), "proton-drive", "#!/bin/sh\nexit 0\n");
        let candidate = probe(&state, &binary);
        setup.approve(&state, candidate).expect("approved");

        executable(dir.path(), "proton-drive", "#!/bin/sh\nexit 1\n");

        let choice = setup.resolve(&state).expect("resolved");
        assert_eq!(choice, ProviderChoice::Stale);
        assert_eq!(choice.status(), ProviderStatus::ApprovalStale);
    }

    /// A revoked approval, and a binary that is gone, are stale too.
    #[cfg(unix)]
    #[test]
    fn a_revoked_or_missing_binary_is_stale() {
        let dir = TempDir::new("revoked");
        let state = ExecutableState::open(dir.path().join("approvals")).expect("store");
        let setup = ProviderSetup::under(dir.path());
        let binary = executable(dir.path(), "proton-drive", "#!/bin/sh\nexit 0\n");
        let candidate = probe(&state, &binary);
        setup.approve(&state, candidate).expect("approved");
        let configured = ProviderConfigStore::under(dir.path())
            .load()
            .expect("read")
            .expect("configured");

        state
            .gate()
            .revoke(configured.approval_id)
            .expect("revoked");
        assert_eq!(setup.resolve(&state), Ok(ProviderChoice::Stale));

        let state2 = ExecutableState::open(dir.path().join("approvals2")).expect("store");
        let candidate2 = probe(&state2, &binary);
        setup.approve(&state2, candidate2).expect("approved again");
        std::fs::remove_file(&binary).expect("removed");
        assert_eq!(setup.resolve(&state2), Ok(ProviderChoice::Stale));
    }

    /// A configuration that cannot be read is an error, never the local
    /// directory: publishing, which resolves the provider first, refuses
    /// rather than silently falling back (the read-only list degrades on
    /// the same fault; see `publications_for_with`).
    #[test]
    fn an_unreadable_configuration_never_resolves_to_the_local_directory() {
        let dir = TempDir::new("resolve-corrupt");
        let state = ExecutableState::open(dir.path().join("approvals")).expect("store");
        let setup = ProviderSetup::under(dir.path());
        std::fs::write(dir.path().join(PROVIDER_CONFIG_FILE), "not json").expect("file");
        assert_eq!(setup.resolve(&state), Err(DeviceFileError::Corrupt));
    }

    /// A choice never prints the binary's path.
    #[test]
    fn a_choice_and_a_configured_provider_never_debug_print_the_path() {
        let choice = ProviderChoice::Proton {
            binary: PathBuf::from("/secret-location/proton-drive"),
            approved: omnifrons_domain::executable::Sha256Digest([0; 32]),
        };
        assert!(!format!("{choice:?}").contains("secret-location"));
        let configured = ConfiguredProvider {
            approval_id: ApprovalId(1),
            path: PathBuf::from("/secret-location/proton-drive"),
        };
        assert!(!format!("{configured:?}").contains("secret-location"));
    }

    // -- the verified copies --

    #[test]
    fn a_device_that_verified_nothing_remembers_nothing() {
        let dir = TempDir::new("copies-none");
        assert!(
            VerifiedCopiesStore::under(dir.path())
                .load()
                .expect("loads")
                .is_empty()
        );
    }

    /// The observation round-trips as publication ids only, owner-only,
    /// and recording one twice writes one entry.
    #[cfg(unix)]
    #[test]
    fn a_verified_copy_is_remembered_as_a_publication_id_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("copies");
        let store = VerifiedCopiesStore::under(dir.path());
        store.record(&id(3)).expect("recorded");
        store.record(&id(1)).expect("recorded");
        store.record(&id(3)).expect("recorded twice");
        let loaded = store.load().expect("loads");
        assert_eq!(
            loaded.into_iter().collect::<Vec<_>>(),
            vec![id(1).to_hex(), id(3).to_hex()]
        );
        let file = dir.path().join(VERIFIED_COPIES_FILE);
        let text = std::fs::read_to_string(&file).expect("file");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(
            value
                .as_object()
                .expect("object")
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ["publicationIds", "schema"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(
            std::fs::metadata(&file).expect("meta").permissions().mode() & 0o077,
            0
        );
    }

    /// A file that is not this version's, or holds a malformed id, is
    /// `Corrupt`: never read as a verified copy.
    #[test]
    fn a_malformed_observation_file_is_corrupt() {
        let dir = TempDir::new("copies-corrupt");
        let store = VerifiedCopiesStore::under(dir.path());
        for text in [
            "garbage",
            r#"{"schema":"omnifrons.verified-copies/9","publicationIds":[]}"#,
            r#"{"schema":"omnifrons.verified-copies/1","publicationIds":["not-hex"]}"#,
            r#"{"schema":"omnifrons.verified-copies/1","publicationIds":[],"extra":1}"#,
        ] {
            std::fs::write(dir.path().join(VERIFIED_COPIES_FILE), text).expect("file");
            assert_eq!(store.load(), Err(DeviceFileError::Corrupt), "{text}");
        }
    }

    /// Concurrent saves (a double click on Approve) never share a scratch
    /// file: every save succeeds and the file left is one whole
    /// configuration, whichever save won. (Unix only: replacing one file
    /// from several threads at once is not promised by Windows' rename.)
    #[cfg(unix)]
    #[test]
    fn concurrent_saves_leave_one_valid_configuration() {
        let dir = TempDir::new("concurrent-save");
        let store = ProviderConfigStore::under(dir.path());
        let barrier = std::sync::Barrier::new(8);
        for round in 0..25_u64 {
            let results: Vec<Result<(), DeviceFileError>> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..8_u64)
                    .map(|n| {
                        let (store, barrier) = (&store, &barrier);
                        scope.spawn(move || {
                            barrier.wait();
                            store.save(&ConfiguredProvider {
                                approval_id: ApprovalId(round * 8 + n),
                                path: PathBuf::from(format!("/opt/p{n}/proton-drive")),
                            })
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("joined"))
                    .collect()
            });
            assert!(
                results.iter().all(Result::is_ok),
                "round {round}: {results:?}"
            );
            let loaded = store.load().expect("one whole file").expect("configured");
            assert!(loaded.path.starts_with("/opt/"));
        }
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name != PROVIDER_CONFIG_FILE)
            .collect();
        assert!(leftovers.is_empty(), "scratch left: {leftovers:?}");
    }

    /// Before a download, the observation must be recordable: a missing
    /// file, a readable one with room, and a publication already remembered
    /// pass; a corrupt file, and one at its cap for a new publication, do
    /// not. Nothing is written by the check.
    #[test]
    fn the_observation_is_checked_before_a_download() {
        let dir = TempDir::new("copies-recordable");
        let store = VerifiedCopiesStore::under(dir.path());
        let file = dir.path().join(VERIFIED_COPIES_FILE);
        let known = PublicationIdentity::from_hex(&format!("{:064x}", 7)).expect("id");
        let fresh = PublicationIdentity::from_hex(&format!("{:064x}", 70_000)).expect("id");
        assert_eq!(store.ensure_recordable(&fresh), Ok(()), "no file yet");
        assert!(!file.exists(), "the check writes nothing");

        std::fs::write(&file, "garbage").expect("file");
        assert_eq!(
            store.ensure_recordable(&fresh),
            Err(DeviceFileError::Corrupt)
        );

        let ids: Vec<String> = (0..10_000_u64).map(|n| format!("{n:064x}")).collect();
        let full = serde_json::json!({"schema": VERIFIED_COPIES_SCHEMA, "publicationIds": ids});
        std::fs::write(&file, full.to_string()).expect("file");
        assert_eq!(
            store.ensure_recordable(&fresh),
            Err(DeviceFileError::WriteFailed),
            "at the cap, a new publication cannot be recorded"
        );
        assert_eq!(
            store.ensure_recordable(&known),
            Ok(()),
            "a publication already remembered writes nothing"
        );
    }

    /// A record that cannot be written keeps the earlier observations.
    #[cfg(unix)]
    #[test]
    fn a_failed_record_keeps_the_earlier_observations() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("copies-atomic");
        let store = VerifiedCopiesStore::under(dir.path());
        store.record(&id(1)).expect("recorded");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500))
            .expect("read-only dir");
        let failed = store.record(&id(2));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restored");
        if failed.is_ok() {
            return;
        }
        assert_eq!(failed, Err(DeviceFileError::WriteFailed));
        assert_eq!(
            store.load().expect("loads").into_iter().collect::<Vec<_>>(),
            vec![id(1).to_hex()]
        );
    }
}
