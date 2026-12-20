//! The memory observation's commands (RSP-001 Profile A, delivery 1):
//! `memory_status`, `memory_configure`, `memory_pick_and_probe` and
//! `memory_approve`.
//!
//! Each command is a thin wrapper over a pure body tested here without a
//! Tauri runtime ([`observe_memory`], [`configure_memory`],
//! [`approve_memory`]); the Engram adapter each body runs over is built by
//! a factory, so a test hands it the fake binary and an isolated
//! environment.
//!
//! Observing never writes: it runs `engram version` and `engram sync
//! --status` through the approved binary and reads the manifest, then
//! derives the continuity with the domain's own function. A reading is
//! always taken fresh when the section opens or refreshes (S4f), and kept
//! with its UTC time for the handoff wiring to reuse. The `engram` binary's
//! path is device configuration: it is never in an IPC payload, an error
//! message or a log line. The memory repository's path is shown, since it
//! is the user's own choice and the section must say which one is read.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use omnifrons_adapters::EngramCli;
use omnifrons_adapters::engram_cli::is_valid_project;
use omnifrons_app::memory_sync::{MemorySyncError, MemorySyncPort as _};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::memory_sync::{
    ManifestState, MemoryContinuity, MemoryProbe, derive_memory_continuity,
    is_supported_engram_version,
};
use serde::Serialize;
use tauri::{AppHandle, Manager as _};
use tauri_plugin_dialog::DialogExt as _;

use crate::executable_state::{CandidateId, ExecutableState};
use crate::ipc::commands::{run_blocking, task_panicked};
use crate::ipc::dto::{CandidateIdDto, ProviderProbeDto, ShellError, ShellErrorCode};
use crate::ipc::provider::probe_candidate;
use crate::memory_state::{
    ApproveError, BinaryStanding, MemorySetup, MemoryTarget, StoredReading, candidate_identity,
};
use crate::provider_state::DeviceFileError;

/// The schema token of [`MemoryStatusDto`].
pub const MEMORY_SCHEMA: &str = "omnifrons.memory/1";

/// How the shell builds the adapter for a binary and its approved digest:
/// the real one in production, the fake with an isolated environment in a
/// test.
pub type EngineFactory<'a> = &'a dyn Fn(PathBuf, Sha256Digest) -> EngramCli;

/// Where this device's `engram` binary stands, as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BinaryTag {
    /// No binary was ever approved.
    NotConfigured,
    /// An approved binary still matches its approval.
    Approved,
    /// The approval no longer covers the binary.
    ApprovalStale,
}

/// The counts `engram sync --status` reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCountsDto {
    pub local_chunks: u64,
    pub remote_chunks: u64,
    pub pending_import: u64,
}

/// The Engram version read, and whether Omnifrons supports reading
/// continuity through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngramDto {
    pub version: String,
    pub supported: bool,
}

/// `memory_status`'s, `memory_configure`'s and `memory_approve`'s payload.
/// Never the binary's path. There is no aggregate "all synced" field
/// (RSP-001-R11): the state, the reason and the posture are the domain's own
/// tokens, and `uncertain` is carried as such.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStatusDto {
    pub schema: &'static str,
    pub state: &'static str,
    pub reason: &'static str,
    pub posture: &'static str,
    pub watermark: Option<String>,
    pub counts: Option<MemoryCountsDto>,
    pub engram: Option<EngramDto>,
    pub binary: BinaryTag,
    pub repository: Option<String>,
    pub project: Option<String>,
    /// The UTC unix time of the reading, in seconds.
    pub read_at: u64,
}

/// The current UTC unix time in seconds (0 before the epoch).
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn config_unavailable(_: DeviceFileError) -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryConfigUnavailable,
        "the memory configuration could not be read or written",
    )
}

/// A reading of the adapter: its value, nothing (it failed), or the
/// adapter's refusal to run an unapproved binary.
fn reading<T>(result: Result<T, MemorySyncError>) -> Result<Option<T>, ()> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(MemorySyncError::Unapproved) => Err(()),
        Err(MemorySyncError::Unavailable | MemorySyncError::Unreadable) => Ok(None),
    }
}

/// Take the three readings and shape the probe. The manifest is read
/// without running Engram; `engram sync --status` runs only when the
/// version read is supported, since an unvalidated Engram may migrate its
/// store (S3d).
fn probe_memory(
    target: &MemoryTarget,
    binary: &BinaryStanding,
    factory: EngineFactory<'_>,
) -> MemoryProbe {
    let BinaryStanding::Approved { path, digest } = binary else {
        return MemoryProbe::BinaryUnapproved;
    };
    let cli = factory(path.clone(), *digest);
    let Ok(manifest) = reading(cli.manifest(&target.repository)) else {
        return MemoryProbe::BinaryUnapproved;
    };
    let Ok(version) = reading(cli.version()) else {
        return MemoryProbe::BinaryUnapproved;
    };
    let supported = version.is_some_and(is_supported_engram_version);
    let status = if supported {
        match reading(cli.status(&target.repository, &target.project)) {
            Ok(status) => status,
            Err(()) => return MemoryProbe::BinaryUnapproved,
        }
    } else {
        None
    };
    MemoryProbe::Read {
        version,
        // An unreadable manifest is not a conflicted one: the status call
        // reads it too, and fails when it cannot.
        manifest: manifest.unwrap_or(ManifestState::Absent),
        status,
    }
}

/// The payload for `continuity` and what was read, with the setup's
/// public facts.
fn status_dto(
    continuity: &MemoryContinuity,
    stored: &StoredReading,
    binary: BinaryTag,
    target: Option<&MemoryTarget>,
) -> MemoryStatusDto {
    MemoryStatusDto {
        schema: MEMORY_SCHEMA,
        state: continuity.state().as_str(),
        reason: continuity.reason().as_str(),
        posture: continuity.posture().as_str(),
        watermark: continuity
            .watermark()
            .map(|chunk| chunk.as_str().to_string()),
        counts: stored.counts.map(|counts| MemoryCountsDto {
            local_chunks: counts.local_chunks,
            remote_chunks: counts.remote_chunks,
            pending_import: counts.pending_import,
        }),
        engram: stored.version.map(|version| EngramDto {
            version: format!("{}.{}.{}", version.major, version.minor, version.patch),
            supported: is_supported_engram_version(version),
        }),
        binary,
        repository: target.and_then(|t| t.repository.to_str().map(str::to_string)),
        project: target.map(|t| t.project.clone()),
        read_at: stored.read_at_unix_secs,
    }
}

/// Observe the memory repository now and keep the reading. Always fresh:
/// a stored reading is never answered in place of a new one (S4f).
///
/// Blocking: it hashes the approved binary and runs it.
///
/// # Errors
///
/// `memory-config-unavailable` when the configuration cannot be read.
pub fn observe_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    observe_reading(setup, executables, factory, now).map(|(status, _)| status)
}

/// [`observe_memory`], also returning the domain continuity the status was
/// built from, so a caller needs no round trip through the wire tokens.
///
/// # Errors
///
/// As [`observe_memory`].
pub(crate) fn observe_reading(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    now: u64,
) -> Result<(MemoryStatusDto, MemoryContinuity), ShellError> {
    let generation = setup.generation();
    let view = setup.resolve(executables).map_err(config_unavailable)?;
    let probe = match &view.target {
        None => MemoryProbe::NotConfigured,
        Some(target) => probe_memory(target, &view.binary, factory),
    };
    let continuity = derive_memory_continuity(probe);
    let (version, counts) = match probe {
        MemoryProbe::Read {
            version, status, ..
        } => (version, status),
        _ => (None, None),
    };
    let stored = StoredReading {
        continuity: continuity.clone(),
        counts,
        version,
        read_at_unix_secs: now,
    };
    setup.store_reading(generation, stored.clone());
    let binary = match view.binary {
        BinaryStanding::NotConfigured => BinaryTag::NotConfigured,
        BinaryStanding::ApprovalStale => BinaryTag::ApprovalStale,
        BinaryStanding::Approved { .. } => BinaryTag::Approved,
    };
    let status = status_dto(&continuity, &stored, binary, view.target.as_ref());
    Ok((status, continuity))
}

/// Set the memory repository and project, then observe. Nothing is stored
/// unless both validate: the repository an absolute path to an existing
/// directory, the project a name the Engram adapter accepts.
///
/// # Errors
///
/// `memory-repository-invalid`, `memory-project-invalid`,
/// `memory-config-unavailable`.
pub fn configure_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    repository: &str,
    project: &str,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    let path = PathBuf::from(repository);
    if repository.is_empty() || !path.is_absolute() || !path.is_dir() {
        return Err(ShellError::new(
            ShellErrorCode::MemoryRepositoryInvalid,
            "the memory repository must be an absolute path to an existing directory",
        ));
    }
    if !is_valid_project(project) {
        return Err(ShellError::new(
            ShellErrorCode::MemoryProjectInvalid,
            "the project name is not one Engram accepts",
        ));
    }
    setup
        .configure(&MemoryTarget {
            repository: path,
            project: project.to_string(),
        })
        .map_err(config_unavailable)?;
    observe_memory(setup, executables, factory, now)
}

/// Approve the probed candidate as this device's Engram binary, then
/// observe. The candidate must first answer `engram version` as Engram does
/// (the user's click is the consent to run exactly that file, through the
/// adapter's sealed copy); one that does not is refused and nothing is
/// recorded. A version Omnifrons does not support is still approved: it
/// reads as `uncertain` afterwards (S2, S3d).
///
/// Blocking: it hashes and runs the file.
///
/// # Errors
///
/// `no-candidate` for an id this shell never probed, `memory-not-engram`,
/// `approval-store-unavailable`, `memory-config-unavailable`.
pub fn approve_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    candidate: CandidateId,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    let identity = candidate_identity(executables, candidate).map_err(|_| unknown_candidate())?;
    let answers_as_engram = factory(identity.canonical_path.clone(), identity.sha256)
        .version()
        .is_ok();
    if !answers_as_engram {
        return Err(ShellError::new(
            ShellErrorCode::MemoryNotEngram,
            "the chosen file did not answer as Engram does",
        ));
    }
    setup
        .approve(executables, candidate)
        .map_err(|error| match error {
            ApproveError::UnknownCandidate => unknown_candidate(),
            ApproveError::ApprovalStore => ShellError::new(
                ShellErrorCode::ApprovalStoreUnavailable,
                "the approval could not be recorded",
            ),
            ApproveError::Config(error) => config_unavailable(error),
        })?;
    observe_memory(setup, executables, factory, now)
}

fn unknown_candidate() -> ShellError {
    ShellError::new(
        ShellErrorCode::NoCandidate,
        "no probed candidate with that id is known",
    )
}

/// Where this device's memory observation stands, read fresh. Run when the
/// Memory section opens or refreshes.
///
/// # Errors
///
/// `memory-config-unavailable`, also when its blocking task panicked.
#[tauri::command]
pub async fn memory_status(app: AppHandle) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::MemoryConfigUnavailable,
            "the memory status could not be read",
        ),
        move || {
            let setup = app.state::<MemorySetup>();
            let executables = app.state::<ExecutableState>();
            observe_memory(&setup, &executables, &EngramCli::new, unix_now())
        },
    )
    .await?
}

/// Set the memory repository and Engram project, then read the status.
///
/// # Errors
///
/// As [`configure_memory`].
#[tauri::command]
pub async fn memory_configure(
    app: AppHandle,
    repository: String,
    project: String,
) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::MemoryConfigUnavailable,
            "the memory configuration could not be saved",
        ),
        move || {
            let setup = app.state::<MemorySetup>();
            let executables = app.state::<ExecutableState>();
            configure_memory(
                &setup,
                &executables,
                &EngramCli::new,
                &repository,
                &project,
                unix_now(),
            )
        },
    )
    .await?
}

/// Open the native file picker and probe the `engram` binary the user
/// selected; the answer is the candidate to approve, its short digest and
/// its size, never its path.
///
/// # Errors
///
/// `no-candidate` when the dialog returned nothing, `probe-failed` when its
/// task or the probe's panicked or the file could not be read, and the
/// probe's own refusals (`not-executable`, `too-large`).
#[tauri::command]
pub async fn memory_pick_and_probe(app: AppHandle) -> Result<ProviderProbeDto, ShellError> {
    let dialog_app = app.clone();
    let picked = run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the file picker could not be shown",
        ),
        move || dialog_app.dialog().file().blocking_pick_file(),
    )
    .await?;
    let Some(picked) = picked else {
        return Err(ShellError::new(
            ShellErrorCode::NoCandidate,
            "no file was selected",
        ));
    };
    let path = picked.into_path().map_err(|_| {
        ShellError::new(
            ShellErrorCode::NoCandidate,
            "the selected file's path could not be resolved",
        )
    })?;
    run_blocking(
        task_panicked(
            ShellErrorCode::ProbeFailed,
            "the executable could not be probed",
        ),
        move || {
            let executables = app.state::<ExecutableState>();
            probe_candidate(&executables, &path)
        },
    )
    .await?
}

/// Approve the probed binary as this device's Engram, then read the status.
///
/// # Errors
///
/// As [`approve_memory`], and `memory-config-unavailable` when its blocking
/// task panicked.
#[tauri::command]
pub async fn memory_approve(
    app: AppHandle,
    candidate_id: CandidateIdDto,
) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::MemoryConfigUnavailable,
            "the Engram binary could not be approved",
        ),
        move || {
            let setup = app.state::<MemorySetup>();
            let executables = app.state::<ExecutableState>();
            approve_memory(
                &setup,
                &executables,
                &EngramCli::new,
                CandidateId::from_raw(candidate_id.0),
                unix_now(),
            )
        },
    )
    .await?
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::Duration;

    use super::{BinaryTag, MemoryStatusDto, approve_memory, configure_memory, observe_memory};
    use crate::executable_state::{CandidateId, ExecutableState};
    use crate::ipc::dto::ShellErrorCode;
    use crate::ipc::provider::probe_candidate;
    use crate::memory_state::{BinaryStanding, MemorySetup, MemoryTarget, StoredReading};
    use omnifrons_adapters::EngramCli;
    use omnifrons_app::memory_sync::MemorySyncPort as _;
    use omnifrons_domain::executable::Sha256Digest;
    use omnifrons_domain::memory_sync::MemoryContinuity;

    /// The path of the `fake-engram` binary of the test-fakes package. A
    /// binary of another package has no `CARGO_BIN_EXE_` variable here, so
    /// the build is asked for it once and its artifact path is read from
    /// the build's own JSON messages.
    fn fake_engram() -> PathBuf {
        static BUILT: OnceLock<PathBuf> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                let output = std::process::Command::new(env!("CARGO"))
                    .args([
                        "build",
                        "-p",
                        "omnifrons-test-fakes",
                        "--bin",
                        "fake-engram",
                        "--message-format=json",
                        "--quiet",
                    ])
                    .output()
                    .expect("cargo runs");
                assert!(
                    output.status.success(),
                    "the fake engram builds: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .filter(|message| {
                        message["reason"] == "compiler-artifact"
                            && message["target"]["name"] == "fake-engram"
                    })
                    .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
                    .next_back()
                    .expect("the build reports the fake's executable")
            })
            .clone()
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-shell-memory-test-{}-{label}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One scratch device: the setup, the approval store, a copy of the
    /// fake as `engram`, a memory repository and Engram's isolated data
    /// directory (where the fake keeps its mode and its call log).
    struct Device {
        dir: TempDir,
        setup: MemorySetup,
        executables: ExecutableState,
    }

    const NOW: u64 = 1_800_000_000;

    impl Device {
        fn new(label: &str) -> Self {
            let dir = TempDir::new(label);
            let root = dir.0.clone();
            for sub in ["home", "data", "repo"] {
                std::fs::create_dir_all(root.join(sub)).expect("fixture dir");
            }
            std::fs::copy(
                fake_engram(),
                root.join(format!("engram{}", std::env::consts::EXE_SUFFIX)),
            )
            .expect("copy of the fake");
            Self {
                setup: MemorySetup::under(&root),
                executables: ExecutableState::open(root.join("approvals")).expect("approval store"),
                dir,
            }
        }

        fn root(&self) -> &Path {
            &self.dir.0
        }

        fn binary(&self) -> PathBuf {
            self.root()
                .join(format!("engram{}", std::env::consts::EXE_SUFFIX))
        }

        fn repo(&self) -> PathBuf {
            self.root().join("repo")
        }

        fn modes(&self, modes: &[&str]) {
            let fake = self.root().join("data").join("fake");
            std::fs::create_dir_all(&fake).expect("fake dir");
            std::fs::write(fake.join("mode"), modes.join("\n")).expect("modes");
        }

        /// How many times the fake ran.
        fn runs(&self) -> usize {
            std::fs::read_to_string(self.root().join("data").join("fake").join("calls.jsonl"))
                .map_or(0, |log| log.lines().count())
        }

        fn factory(&self) -> impl Fn(PathBuf, Sha256Digest) -> EngramCli {
            let root = self.root().to_path_buf();
            move |binary, approved| {
                let env = [
                    ("HOME", root.join("home").into_os_string()),
                    ("ENGRAM_DATA_DIR", root.join("data").into_os_string()),
                    ("PATH", OsString::from("/usr/bin")),
                ];
                EngramCli::with_environment_and_deadline(
                    binary,
                    approved,
                    Duration::from_secs(10),
                    env.into_iter().map(|(k, v)| (OsString::from(k), v)),
                )
            }
        }

        fn configure(&self) -> MemoryStatusDto {
            let repo = self.repo();
            configure_memory(
                &self.setup,
                &self.executables,
                &self.factory(),
                repo.to_str().expect("utf-8"),
                "omnifrons",
                NOW,
            )
            .expect("configured")
        }

        /// Probe and approve the fake as Engram.
        fn approve(&self) -> Result<MemoryStatusDto, ShellErrorCode> {
            let probed = probe_candidate(&self.executables, &self.binary()).expect("probed");
            approve_memory(
                &self.setup,
                &self.executables,
                &self.factory(),
                CandidateId::from_raw(probed.candidate_id.0),
                NOW,
            )
            .map_err(|error| error.code)
        }

        fn observe_continuity(&self) -> MemoryContinuity {
            self.observe();
            self.setup.reusable_reading(NOW).expect("kept").continuity
        }

        fn observe(&self) -> MemoryStatusDto {
            observe_memory(&self.setup, &self.executables, &self.factory(), NOW).expect("observed")
        }

        /// A configured, approved device.
        fn ready(label: &str) -> Self {
            let device = Self::new(label);
            device.configure();
            device.approve().expect("approved");
            device
        }
    }

    fn tokens(status: &MemoryStatusDto) -> (&'static str, &'static str) {
        (status.state, status.reason)
    }

    #[test]
    fn an_unconfigured_device_is_uncertain_and_runs_nothing() {
        let device = Device::new("unconfigured");
        let status = device.observe();
        assert_eq!(tokens(&status), ("uncertain", "not-configured"));
        assert_eq!(status.posture, "manual");
        assert_eq!(status.binary, BinaryTag::NotConfigured);
        assert!(status.repository.is_none() && status.project.is_none());
        assert!(status.counts.is_none() && status.engram.is_none() && status.watermark.is_none());
        assert_eq!(device.runs(), 0);
    }

    #[test]
    fn a_configured_repository_without_an_approved_binary_runs_nothing() {
        let device = Device::new("no-binary");
        let status = device.configure();
        assert_eq!(tokens(&status), ("uncertain", "binary-unapproved"));
        assert_eq!(status.binary, BinaryTag::NotConfigured);
        assert_eq!(status.project.as_deref(), Some("omnifrons"));
        assert_eq!(device.runs(), 0);
    }

    #[test]
    fn configure_refuses_what_the_adapter_would_refuse_and_stores_nothing() {
        let device = Device::new("validation");
        let factory = device.factory();
        let configure = |repository: &str, project: &str| {
            configure_memory(
                &device.setup,
                &device.executables,
                &factory,
                repository,
                project,
                NOW,
            )
            .expect_err("refused")
            .code
        };
        let repo = device.repo();
        let repo = repo.to_str().expect("utf-8");
        assert_eq!(
            configure("relative/dir", "p"),
            ShellErrorCode::MemoryRepositoryInvalid
        );
        assert_eq!(configure("", "p"), ShellErrorCode::MemoryRepositoryInvalid);
        let missing = device.root().join("missing");
        assert_eq!(
            configure(missing.to_str().expect("utf-8"), "p"),
            ShellErrorCode::MemoryRepositoryInvalid
        );
        let file = device.root().join("a-file");
        std::fs::write(&file, "x").expect("file");
        assert_eq!(
            configure(file.to_str().expect("utf-8"), "p"),
            ShellErrorCode::MemoryRepositoryInvalid
        );
        assert_eq!(configure(repo, ""), ShellErrorCode::MemoryProjectInvalid);
        assert_eq!(
            configure(repo, "-project"),
            ShellErrorCode::MemoryProjectInvalid
        );
        assert_eq!(
            configure(repo, "two\nlines"),
            ShellErrorCode::MemoryProjectInvalid
        );
        assert_eq!(
            configure(repo, &"p".repeat(5000)),
            ShellErrorCode::MemoryProjectInvalid
        );
        assert!(!device.root().join("memory.json").exists());
        assert_eq!(device.observe().reason, "not-configured");
    }

    #[test]
    fn pending_imports_read_as_stale_with_the_counts() {
        let device = Device::ready("pending");
        device.modes(&["counts=4,6,2"]);
        let status = device.observe();
        assert_eq!(tokens(&status), ("stale", "pending-import"));
        let counts = status.counts.expect("counts");
        assert_eq!(
            (
                counts.local_chunks,
                counts.remote_chunks,
                counts.pending_import
            ),
            (4, 6, 2)
        );
        let engram = status.engram.expect("version");
        assert_eq!((engram.version.as_str(), engram.supported), ("3.7.2", true));
        assert_eq!(status.binary, BinaryTag::Approved);
        assert_eq!(status.posture, "manual");
        assert!(status.watermark.is_none());
    }

    /// R11: nothing pending is not proof; the state stays `uncertain`.
    #[test]
    fn nothing_pending_is_uncertain_never_current() {
        let device = Device::ready("nothing-pending");
        device.modes(&["counts=3,3,0"]);
        let status = device.observe();
        assert_eq!(tokens(&status), ("uncertain", "export-unproven"));
        assert_eq!(status.counts.map(|c| c.pending_import), Some(0));
        assert!(status.watermark.is_none());
    }

    #[test]
    fn an_unsupported_version_is_uncertain_and_never_asked_for_its_status() {
        let device = Device::ready("unsupported");
        device.modes(&["version=3.8.0", "counts=1,9,9"]);
        let before = device.runs();
        let status = device.observe();
        assert_eq!(tokens(&status), ("uncertain", "engram-version-unsupported"));
        let engram = status.engram.expect("the detected version");
        assert_eq!(
            (engram.version.as_str(), engram.supported),
            ("3.8.0", false)
        );
        assert!(status.counts.is_none());
        assert_eq!(device.runs() - before, 1, "only `engram version` ran");
    }

    #[test]
    fn a_conflicted_manifest_is_conflicted_even_though_status_fails() {
        let device = Device::ready("conflicted");
        std::fs::create_dir_all(device.repo().join(".engram")).expect(".engram");
        std::fs::write(
            device.repo().join(".engram").join("manifest.json"),
            "{\n<<<<<<< HEAD\n=======\n>>>>>>> other\n}",
        )
        .expect("manifest");
        device.modes(&["fail"]);
        assert_eq!(
            tokens(&device.observe()),
            ("conflicted", "manifest-conflict")
        );
    }

    #[test]
    fn an_unreadable_status_or_version_is_uncertain() {
        let device = Device::ready("unreadable");
        device.modes(&["status-garbage"]);
        assert_eq!(
            tokens(&device.observe()),
            ("uncertain", "status-unreadable")
        );
        device.modes(&["version-garbage"]);
        let status = device.observe();
        assert_eq!(tokens(&status), ("uncertain", "status-unreadable"));
        assert!(status.engram.is_none());
        device.modes(&["fail"]);
        assert_eq!(
            tokens(&device.observe()),
            ("uncertain", "status-unreadable")
        );
    }

    #[test]
    fn a_missing_repository_is_uncertain_not_an_empty_one() {
        let device = Device::ready("missing-repo");
        std::fs::remove_dir_all(device.repo()).expect("repo removed");
        assert_eq!(
            tokens(&device.observe()),
            ("uncertain", "status-unreadable")
        );
    }

    /// An approval that no longer covers the file runs nothing, and the
    /// adapter refuses a digest that does not match too.
    #[test]
    fn a_changed_binary_is_unapproved_and_nothing_runs() {
        let device = Device::ready("changed");
        let before = device.runs();
        let mut bytes = std::fs::read(device.binary()).expect("read");
        bytes.push(0);
        std::fs::write(device.binary(), bytes).expect("changed");
        let status = device.observe();
        assert_eq!(tokens(&status), ("uncertain", "binary-unapproved"));
        assert_eq!(status.binary, BinaryTag::ApprovalStale);
        assert_eq!(device.runs(), before);

        // Re-approving the changed file reads again.
        device.modes(&["counts=0,1,1"]);
        let approved = device.approve().expect("approved again");
        assert_eq!(tokens(&approved), ("stale", "pending-import"));
        assert_eq!(approved.binary, BinaryTag::Approved);
    }

    #[test]
    fn an_adapter_digest_mismatch_reads_as_binary_unapproved() {
        let device = Device::ready("digest");
        let before = device.runs();
        let real = device.factory();
        let wrong = move |path: PathBuf, _: Sha256Digest| real(path, Sha256Digest([7; 32]));
        let status =
            observe_memory(&device.setup, &device.executables, &wrong, NOW).expect("observed");
        assert_eq!(tokens(&status), ("uncertain", "binary-unapproved"));
        assert_eq!(device.runs(), before);
    }

    #[test]
    fn a_file_that_does_not_answer_as_engram_is_not_approved() {
        let device = Device::new("not-engram");
        device.configure();
        device.modes(&["version-garbage"]);
        assert_eq!(
            device.approve().expect_err("refused"),
            ShellErrorCode::MemoryNotEngram
        );
        assert_eq!(device.observe().binary, BinaryTag::NotConfigured);
        let unknown = approve_memory(
            &device.setup,
            &device.executables,
            &device.factory(),
            CandidateId::from_raw(404),
            NOW,
        )
        .expect_err("unknown");
        assert_eq!(unknown.code, ShellErrorCode::NoCandidate);
    }

    /// A version Omnifrons does not support is still Engram: approving it
    /// succeeds and reads as `uncertain` afterwards.
    #[test]
    fn an_unsupported_engram_can_be_approved_and_reads_as_uncertain() {
        let device = Device::new("approve-unsupported");
        device.configure();
        device.modes(&["version=3.8.0"]);
        let approved = device.approve().expect("approved");
        assert_eq!(
            tokens(&approved),
            ("uncertain", "engram-version-unsupported")
        );
        assert_eq!(approved.binary, BinaryTag::Approved);
    }

    #[test]
    fn the_last_reading_is_kept_with_its_time_and_reused_for_a_day_at_most() {
        let device = Device::ready("reading");
        device.modes(&["counts=0,2,2"]);
        let status = device.observe();
        let kept = device.setup.reusable_reading(NOW + 60).expect("reusable");
        assert_eq!(kept.read_at_unix_secs, NOW);
        assert_eq!(kept.continuity.state().as_str(), status.state);
        assert!(device.setup.reusable_reading(NOW + 24 * 60 * 60).is_some());
        assert!(
            device
                .setup
                .reusable_reading(NOW + 24 * 60 * 60 + 1)
                .is_none()
        );
        assert!(device.setup.reusable_reading(NOW - 1).is_none());
        // A new configuration drops the reading it no longer describes.
        device
            .setup
            .configure(&crate::memory_state::MemoryTarget {
                repository: device.repo(),
                project: "other".to_string(),
            })
            .expect("configured");
        assert!(device.setup.reusable_reading(NOW).is_none());
    }

    #[test]
    fn a_reading_taken_under_an_earlier_configuration_is_not_kept() {
        let device = Device::ready("stale-reading");
        device.modes(&["counts=0,2,2"]);
        let continuity = device.observe_continuity();
        let reading = |read_at| StoredReading {
            continuity: continuity.clone(),
            counts: None,
            version: None,
            read_at_unix_secs: read_at,
        };
        // An observation starts, then a configuration and an approval land
        // before it stores its answer: the answer is dropped each time.
        let started = device.setup.generation();
        device
            .setup
            .configure(&MemoryTarget {
                repository: device.repo(),
                project: "other".to_string(),
            })
            .expect("configured");
        device.setup.store_reading(started, reading(NOW));
        assert!(device.setup.reusable_reading(NOW).is_none());

        let started = device.setup.generation();
        device.approve().expect("approved");
        device.setup.store_reading(started, reading(NOW));
        // `approve` observed on its own under the new generation.
        let kept = device.setup.reusable_reading(NOW).expect("its own reading");
        assert_ne!(kept.counts, None);

        // An observation that started under the current generation is kept.
        let started = device.setup.generation();
        device.setup.store_reading(started, reading(NOW + 1));
        assert_eq!(
            device
                .setup
                .reusable_reading(NOW + 1)
                .map(|r| r.read_at_unix_secs),
            Some(NOW + 1)
        );
    }

    #[test]
    fn the_wire_form_has_the_closed_shape_and_no_binary_path() {
        let device = Device::ready("wire");
        device.modes(&["counts=1,2,0"]);
        let wire = serde_json::to_value(device.observe()).expect("json");
        let mut keys: Vec<_> = wire.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "binary",
                "counts",
                "engram",
                "posture",
                "project",
                "readAt",
                "reason",
                "repository",
                "schema",
                "state",
                "watermark"
            ]
        );
        assert_eq!(wire["schema"], "omnifrons.memory/1");
        assert_eq!(wire["binary"], "approved");
        assert_eq!(wire["counts"]["pendingImport"], 0);
        assert_eq!(wire["engram"]["supported"], true);
        let text = wire.to_string();
        assert!(!text.contains(device.binary().to_str().expect("utf-8")));
        assert!(!text.contains("all-synced"));
    }

    /// The stored configuration is a bounded, closed file; a hand-edited
    /// one is refused, never half-read.
    #[test]
    fn a_corrupt_configuration_is_unavailable_not_unconfigured() {
        let device = Device::new("corrupt");
        std::fs::write(device.root().join("memory.json"), "{\"schema\":\"x\"}").expect("file");
        let error = observe_memory(&device.setup, &device.executables, &device.factory(), NOW)
            .expect_err("corrupt");
        assert_eq!(error.code, ShellErrorCode::MemoryConfigUnavailable);
        std::fs::write(
            device.root().join("memory.json"),
            r#"{"schema":"omnifrons.memory-config/1","repository":"relative","project":"p"}"#,
        )
        .expect("file");
        assert!(
            observe_memory(&device.setup, &device.executables, &device.factory(), NOW).is_err()
        );
    }

    /// An observation that started before a new configuration and finishes
    /// after it must not leave its reading behind: it describes the old
    /// target. The fake hangs, so the observation spans the configuration.
    #[test]
    fn an_observation_finishing_after_a_new_configuration_is_not_stored() {
        let device = Device::ready("late-observation");
        assert!(device.setup.reusable_reading(NOW).is_some(), "control");
        device.modes(&["hang"]);
        let before = device.runs();
        std::thread::scope(|scope| {
            let observer = scope.spawn(|| {
                observe_memory(&device.setup, &device.executables, &device.factory(), NOW)
            });
            // The fake logs a call before it hangs, and the observation took
            // its generation before it ran Engram: a logged call proves the
            // observation spans the configuration below. Bounded, so a
            // fake that never starts fails the test instead of hanging it.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while device.runs() == before && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                device.runs() > before,
                "the observation never reached Engram"
            );
            let other = device.root().join("other-repo");
            std::fs::create_dir_all(&other).expect("other repository");
            device
                .setup
                .configure(&MemoryTarget {
                    repository: other,
                    project: "other".to_string(),
                })
                .expect("configured while the observation hangs");
            observer.join().expect("the observation finished").ok();
        });
        assert!(
            device.setup.reusable_reading(NOW).is_none(),
            "the late reading described the old target"
        );
    }

    /// The project bound is 256 bytes, not characters: 256 pass, 257 are
    /// refused, and the adapter itself runs nothing for 257.
    #[test]
    fn the_project_name_is_bounded_in_bytes_by_configure_and_by_the_adapter() {
        let device = Device::ready("project-bound");
        let repo = device.repo();
        let configure = |project: &str| {
            configure_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                repo.to_str().expect("utf-8"),
                project,
                NOW,
            )
            .map_err(|error| error.code)
        };
        assert!(configure(&"p".repeat(256)).is_ok());
        assert_eq!(
            configure(&"p".repeat(257)).err(),
            Some(ShellErrorCode::MemoryProjectInvalid)
        );
        assert!(configure(&"é".repeat(128)).is_ok(), "256 bytes");
        assert_eq!(
            configure(&"é".repeat(129)).err(),
            Some(ShellErrorCode::MemoryProjectInvalid),
            "258 bytes"
        );
        let BinaryStanding::Approved { path, digest } = device
            .setup
            .resolve(&device.executables)
            .expect("resolved")
            .binary
        else {
            panic!("the binary is approved");
        };
        let cli = (device.factory())(path, digest);
        let before = device.runs();
        assert!(cli.status(&repo, &"p".repeat(257)).is_err());
        assert_eq!(device.runs(), before, "a 257-byte name ran nothing");
        cli.status(&repo, &"p".repeat(256)).expect("256 bytes read");
        assert_eq!(device.runs(), before + 1);
    }
}
