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

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omnifrons_adapters::engram_cli::is_valid_project;
use omnifrons_adapters::git_cli::GitCliOptions;
use omnifrons_adapters::jsonl_memory_ledger::ledger_target;
use omnifrons_adapters::{EngramCli, GitCli, JsonlMemoryLedger};
use omnifrons_app::memory_repo::{
    FetchOutcome as RepoFetch, MemoryRepoError, MemoryRepoPort, PushOutcome, RemoteIdentity,
    RemoteUrl, RepoRemote, UpstreamManifest,
};
use omnifrons_app::memory_sync::{
    ExportOutcome, ImportOutcome, LedgerEntry, LedgerOutcome, LedgerTarget, MemoryLedger as _,
    MemorySyncError, MemorySyncPort as _,
};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::memory_sync::{
    ChunkId, FetchOutcome, ManifestState, MemoryContinuity, MemoryProbe, PublicationEvidence,
    PublishRecord, derive_memory_continuity_with, is_supported_engram_version,
};
use serde::Serialize;
use tauri::{AppHandle, Manager as _};
use tauri_plugin_dialog::DialogExt as _;

use crate::adapter_state::AdapterState;
use crate::executable_state::{CandidateId, ExecutableState};
use crate::ipc::commands::{run_blocking, task_panicked};
use crate::ipc::dto::{CandidateIdDto, ProviderProbeDto, ShellError, ShellErrorCode};
use crate::ipc::provider::probe_candidate;
use crate::memory_state::{
    ApproveError, BinaryStanding, MemorySetup, MemoryTarget, RunEndClock, StatusSlot,
    StoredReading, candidate_identity,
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
    /// When the last recorded publish ended (UTC unix seconds), from this
    /// device's ledger. Present only when the reading gathered publication
    /// evidence.
    pub last_published_at: Option<u64>,
    /// RSP-001-R10: the memory repository has a remote, and none of them is
    /// a remote of the active workspace's repository, so Omnifrons cannot
    /// prove the memory repository is private. A warning, not a refusal.
    pub visibility_unverified: bool,
}

/// What a reading learned from the ledger and the remotes, besides the
/// continuity itself.
#[derive(Debug, Clone, Copy, Default)]
struct PublicationFacts {
    last_published_at: Option<u64>,
    visibility_unverified: bool,
}

/// How long a run-end status read may reuse the last fetch, in seconds.
///
/// Agent runs end in clusters (a batch of runs, a run right after another),
/// and each fetch is a network round trip bounded only by Git's deadlines.
/// 30 seconds is longer than such a cluster takes to finish and far shorter
/// than anything the continuity depends on (the 24 hour limit of D1, a
/// publish): a run end moves `current` through the run-end clock, which the
/// derivation reads on every status, not through the fetch.
pub const FETCH_REUSE_SECS: u64 = 30;

/// The longest a status read waits for another status read to finish.
///
/// A safety net, not a timer the wait is meant to reach: the read it waits
/// for releases the slot within its own calls' deadlines (Engram's per
/// call, Git's network and local ones, about 380 seconds if every call ran
/// to its deadline), and the waiting read then reports the fetch it waited
/// for. Waiting less could give up just before that fetch ends, and report
/// nothing fetched for a read that only had to wait.
const FETCH_WAIT_SECS: u64 = 600;

/// Whether a status read fetches the memory repository's upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchPlan {
    /// Fetch now.
    Always,
    /// Reuse the last fetch when it is no older than this many seconds,
    /// else fetch.
    ReuseWithin(u64),
    /// Reuse the fetch kept after this many were kept
    /// ([`MemorySetup::fetches_kept`]), which is the one a waiting read
    /// waited for; fetch when there is none.
    ReuseSince(u64),
    /// Do not fetch: the read reports the evidence it has without one,
    /// which never proves `current`.
    Skip,
}

/// The configuration generation a reading belongs to and how it may fetch.
#[derive(Debug, Clone, Copy)]
struct FetchRead {
    generation: u64,
    /// The publish epoch when the observation started
    /// ([`MemorySetup::epoch`]).
    epoch: u64,
    plan: FetchPlan,
}

/// What publication evidence needs from outside the Engram adapter: the
/// Git port over the memory repository, the active workspace's repository
/// (R10) and the latest agent run end (S5).
pub struct PublicationEnv<'a> {
    /// Fetches, reads and publishes the memory repository.
    pub git: &'a dyn MemoryRepoPort,
    /// The active workspace's root, when one is picked.
    pub workspace: Option<&'a Path>,
    /// Where the latest agent run end on this device is read from, at the
    /// moment each piece of evidence is gathered.
    pub run_end: RunEndSource<'a>,
}

/// The latest agent run end (S5), read when the evidence is gathered rather
/// than carried through a publish: a run that ends after the export, while
/// the push or the closing fetch still runs, must reach the closing reading.
#[derive(Clone, Copy)]
pub enum RunEndSource<'a> {
    /// The shell's clock, read at every use.
    Live(&'a RunEndClock),
    /// A fixed value, for tests that need one.
    #[cfg(test)]
    Fixed(Option<u64>),
}

impl RunEndSource<'_> {
    /// The latest run end known right now.
    fn last(self) -> Option<u64> {
        match self {
            Self::Live(clock) => clock.last(),
            #[cfg(test)]
            Self::Fixed(value) => value,
        }
    }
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
    facts: PublicationFacts,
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
        last_published_at: facts.last_published_at,
        visibility_unverified: facts.visibility_unverified,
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
    observe_inner(setup, executables, factory, None, FetchPlan::Always, now)
}

/// [`observe_reading`] with the publication evidence of delivery 2 when
/// `env` is given (the same evidence [`observe_publication`] gathers), so a
/// handoff can carry `current` with its watermark or propose publishing.
/// With `env` it reads under the same guard as the status
/// ([`observe_guarded`]): while a publish runs it does not fetch.
///
/// # Errors
///
/// As [`observe_memory`].
pub(crate) fn observe_reading_with(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    now: u64,
) -> Result<(MemoryStatusDto, MemoryContinuity), ShellError> {
    observe_guarded(setup, executables, factory, env, false, now)
}

/// What a receiver's claim needs from this device's memory (RSP-001-R9):
/// the fresh reading, how many chunks wait to be imported, and the chunk
/// ids of the local manifest. The last two are `None` when they could not
/// be read, which proves nothing.
pub(crate) struct ReceiverReading {
    pub continuity: MemoryContinuity,
    pub pending_import: Option<u64>,
    pub local_chunks: Option<HashSet<ChunkId>>,
}

/// Take the receiver's delivery-2 reading (under the publish guard, as
/// [`observe_reading_with`]), then read the local
/// manifest's chunk ids through the Engram adapter (never its store).
///
/// Blocking: it hashes and runs the approved binary, and may run Git.
///
/// # Errors
///
/// As [`observe_memory`].
pub(crate) fn observe_receiver(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    now: u64,
) -> Result<ReceiverReading, ShellError> {
    let (status, continuity) = observe_guarded(setup, executables, factory, env, false, now)?;
    let view = setup.resolve(executables).map_err(config_unavailable)?;
    let local_chunks = match (&view.target, &view.binary) {
        (Some(target), BinaryStanding::Approved { path, digest }) => factory(path.clone(), *digest)
            .chunk_ids(&target.repository)
            .ok()
            .map(|ids| ids.into_iter().collect()),
        _ => None,
    };
    Ok(ReceiverReading {
        continuity,
        pending_import: status.counts.map(|counts| counts.pending_import),
        local_chunks,
    })
}

/// [`observe_memory`] with publication evidence (RSP-001 S4h): the fetched
/// upstream, the ledger's last publish, the last agent run end and the R10
/// remote check decide `current`, `publication-pending`, `offline`,
/// `stale` and `authority-conflict`. It fetches, so it is network work
/// bounded by the Git adapter's deadlines. It fetches under the fetch slot
/// every publication-evidence read shares ([`observe_guarded`]): a publish
/// that is running makes it read without a fetch, which is never `current`.
/// Otherwise fresh, and stored under the configuration generation captured
/// when it started, so a reading taken across a reconfiguration is dropped.
///
/// Blocking: it hashes and runs the approved binary and runs Git.
///
/// # Errors
///
/// `memory-config-unavailable` when the configuration cannot be read.
#[cfg(test)]
pub fn observe_publication(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    observe_guarded(setup, executables, factory, Some(env), false, now).map(|(status, _)| status)
}

/// The status the Memory section and the run-end proposal read (RSP-001
/// S4f, D2): [`observe_publication`] that never waits behind Publish and
/// never fetches while one runs.
///
/// The fetch takes the Publish slot, so it cannot overlap an export or a
/// push over the same repository (Git's ref locks). When a publish holds the
/// slot this read does not wait: it reports the evidence it has without a
/// fetch, which reads as `uncertain` (`export-unproven`), `stale` or
/// `authority-conflict`, and never as `current` (nothing proved the remote
/// since the publish began). `reuse_recent` is the run-end read: it reuses a
/// fetch made within [`FETCH_REUSE_SECS`]. Every other read fetches.
///
/// Blocking: as [`observe_publication`], plus the wait for a fetch that is
/// already running.
///
/// # Errors
///
/// As [`observe_publication`].
pub fn read_memory_status(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    reuse_recent: bool,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    observe_guarded(setup, executables, factory, Some(env), reuse_recent, now)
        .map(|(status, _)| status)
}

/// Every read of the publication evidence goes through here (the status,
/// the handoff's plane, the receiver's reading): with `env` it takes the
/// status slot first, so no evidence is gathered across an export or a push
/// (Git's ref locks, and a fetch that describes a repository mid-publish).
/// A running publish, or a fetch that outlasts the wait, makes it read
/// without a fetch, which never proves `current`. Without `env` there is
/// no evidence to gather, so nothing is fetched and no slot is taken.
/// The slot is held until the reading is built.
///
/// Never call it while holding the [`MemorySetup::publish_slot`]: the locks
/// are not reentrant. A publish observes with [`observe_inner`] instead.
fn observe_guarded(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    reuse_recent: bool,
    now: u64,
) -> Result<(MemoryStatusDto, MemoryContinuity), ShellError> {
    if env.is_none() {
        return observe_inner(setup, executables, factory, None, FetchPlan::Always, now);
    }
    // Captured before waiting, so only a fetch kept meanwhile counts as
    // the one this read waited for.
    let kept = setup.fetches_kept();
    let slot = setup.status_slot(Duration::from_secs(FETCH_WAIT_SECS));
    let plan = match (&slot, reuse_recent) {
        (StatusSlot::Publishing | StatusSlot::TimedOut, _) => FetchPlan::Skip,
        (StatusSlot::Held { .. }, true) => FetchPlan::ReuseWithin(FETCH_REUSE_SECS),
        // Another status read just ran: the fetch it kept is this read's,
        // and when it kept none (it reused an older one, or fetched
        // nothing), this read fetches rather than report an older one.
        (StatusSlot::Held { waited: true, .. }, false) => FetchPlan::ReuseSince(kept),
        (StatusSlot::Held { waited: false, .. }, false) => FetchPlan::Always,
    };
    observe_inner(setup, executables, factory, env, plan, now)
}

fn observe_inner(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    plan: FetchPlan,
    now: u64,
) -> Result<(MemoryStatusDto, MemoryContinuity), ShellError> {
    let generation = setup.generation();
    let epoch = setup.epoch();
    let view = setup.resolve(executables).map_err(config_unavailable)?;
    let probe = match &view.target {
        None => MemoryProbe::NotConfigured,
        Some(target) => probe_memory(target, &view.binary, factory),
    };
    let gathered = match (env, &view.target, &view.binary, probe) {
        (
            Some(env),
            Some(target),
            BinaryStanding::Approved { path, digest },
            MemoryProbe::Read {
                manifest,
                status: Some(counts),
                ..
            },
        ) if manifest != ManifestState::Conflicted => Some(gather_evidence(
            setup,
            FetchRead {
                generation,
                epoch,
                plan,
            },
            target,
            &factory(path.clone(), *digest),
            env,
            counts.pending_import,
            now,
        )),
        _ => None,
    };
    let (evidence, facts) =
        gathered.map_or((None, PublicationFacts::default()), |(e, f)| (Some(e), f));
    let continuity = derive_memory_continuity_with(probe, evidence.as_ref());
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
    let status = status_dto(&continuity, &stored, binary, view.target.as_ref(), facts);
    Ok((status, continuity))
}

/// Whether any remote of the memory repository names the same repository as
/// a remote of the workspace's (RSP-001-R10), compared by
/// [`RemoteUrl::identity`], never by spelling. A workspace that is not a
/// repository, or none picked, shares none.
fn shares_a_remote(memory: &[RepoRemote], workspace: &[RepoRemote]) -> bool {
    let identities = |remotes: &[RepoRemote]| -> HashSet<RemoteIdentity> {
        remotes
            .iter()
            .flat_map(|remote| remote.fetch.iter().chain(&remote.push))
            .map(RemoteUrl::identity)
            .collect()
    };
    let workspace = identities(workspace);
    identities(memory)
        .iter()
        .any(|identity| workspace.contains(identity))
}

/// The remotes of the memory repository and whether one is the workspace's.
///
/// # Errors
///
/// A remote list that cannot be read, the workspace's included, is an
/// error: R10 is never skipped on an unreadable answer. A workspace that is
/// not a repository has no remotes to share.
fn remote_facts(
    env: &PublicationEnv<'_>,
    repository: &Path,
) -> Result<(Vec<RepoRemote>, bool), MemoryRepoError> {
    let memory = env.git.remotes(repository)?;
    let workspace = match env.workspace.map(|root| env.git.remotes(root)) {
        None | Some(Err(MemoryRepoError::NotARepository)) => Vec::new(),
        Some(remotes) => remotes?,
    };
    let equal = shares_a_remote(&memory, &workspace);
    Ok((memory, equal))
}

/// The ledger's key for the configured target: the project and a
/// fingerprint of the repository's canonical path, never the path itself
/// (R12). The ledger is device-wide, so only an entry of this key is
/// evidence about this target.
fn ledger_key(target: &MemoryTarget) -> LedgerTarget {
    ledger_target(&target.repository, &target.project)
}

/// The last export of the configured `target` that proves a publish
/// (created or nothing new; never a receive or a failure) the ledger holds,
/// as the domain's record. A ledger that does not exist (nothing was ever
/// published) or cannot be read proves nothing, and neither does an entry
/// of another project or repository. Reading never creates the file.
fn last_publish(setup: &MemorySetup, target: &MemoryTarget) -> Option<PublishRecord> {
    if !setup.ledger_path().exists() {
        return None;
    }
    let ledger = JsonlMemoryLedger::open(setup.ledger_path().to_path_buf()).ok()?;
    let entry = ledger.last_publish(&ledger_key(target)).ok()??;
    Some(PublishRecord {
        watermark: entry.watermark_after?,
        published_at_unix_secs: entry.at_unix_secs,
    })
}

/// The fetch, mapped for the domain (S4h): a failed fetch maps through
/// [`fetch_error_outcome`], and no upstream is `NoUpstream`. A manifest that
/// cannot be read after a good fetch proves nothing, which the domain reads
/// as `uncertain`, the same as no upstream.
fn fetch_outcome(env: &PublicationEnv<'_>, cli: &EngramCli, repository: &Path) -> FetchOutcome {
    match env.git.fetch_upstream(repository) {
        Ok(RepoFetch::Fetched(_)) => {}
        Ok(RepoFetch::NoUpstream) => return FetchOutcome::NoUpstream,
        Err(error) => return fetch_error_outcome(error),
    }
    let upstream = match env.git.manifest_at_upstream(repository) {
        Ok(UpstreamManifest::Present(bytes)) => cli.chunk_ids_in(&bytes),
        Ok(UpstreamManifest::Absent) => Ok(Vec::new()),
        Ok(UpstreamManifest::NoUpstream) | Err(_) => return FetchOutcome::NoUpstream,
    };
    match (upstream, cli.chunk_ids(repository)) {
        (Ok(upstream), Ok(local)) => FetchOutcome::Fetched {
            upstream_chunks: upstream.into_iter().collect::<HashSet<ChunkId>>(),
            local_chunks: local.into_iter().collect(),
        },
        _ => FetchOutcome::NoUpstream,
    }
}

/// A failed fetch, for the domain. Only a genuine missing upstream is
/// `NoUpstream`. Everything else, authentication or an unknown failure
/// included, is `Unreachable`: unknown must never read as "no upstream",
/// which would downgrade a refused fetch to `export-unproven`. Neither
/// reading ever proves `current`.
fn fetch_error_outcome(error: MemoryRepoError) -> FetchOutcome {
    match error {
        MemoryRepoError::NoUpstream => FetchOutcome::NoUpstream,
        _ => FetchOutcome::Unreachable,
    }
}

/// Fetch the upstream now and keep the outcome for a run-end read.
fn fresh_fetch(
    setup: &MemorySetup,
    (generation, epoch): (u64, u64),
    cli: &EngramCli,
    env: &PublicationEnv<'_>,
    repository: &Path,
    now: u64,
) -> FetchOutcome {
    let outcome = fetch_outcome(env, cli, repository);
    setup.store_fetch(generation, epoch, now, outcome.clone());
    outcome
}

/// The publication evidence of a configured, approved, readable device.
/// Nothing is fetched when the answer cannot depend on it: a remote shared
/// with the workspace (`authority-conflict` comes first) or chunks pending
/// import (`stale` comes first).
fn gather_evidence(
    setup: &MemorySetup,
    read: FetchRead,
    target: &MemoryTarget,
    cli: &EngramCli,
    env: &PublicationEnv<'_>,
    pending_import: u64,
    now: u64,
) -> (PublicationEvidence, PublicationFacts) {
    // Remotes that cannot be read claim no conflict, and leave the
    // visibility unverified (Publish refuses on the same read).
    let (has_remote, equal) = remote_facts(env, &target.repository)
        .map_or((true, false), |(memory, equal)| (!memory.is_empty(), equal));
    let last_publish = last_publish(setup, target);
    let fetch = if equal || pending_import > 0 {
        FetchOutcome::NoUpstream
    } else {
        let FetchRead {
            generation,
            epoch,
            plan,
        } = read;
        let fetched = || {
            fresh_fetch(
                setup,
                (generation, epoch),
                cli,
                env,
                &target.repository,
                now,
            )
        };
        match plan {
            FetchPlan::Skip => FetchOutcome::NoUpstream,
            FetchPlan::ReuseWithin(max_age) => setup
                .recent_fetch(generation, now, max_age)
                .unwrap_or_else(fetched),
            FetchPlan::ReuseSince(kept) => {
                setup.fetch_since(generation, kept).unwrap_or_else(fetched)
            }
            FetchPlan::Always => fetched(),
        }
    };
    let facts = PublicationFacts {
        last_published_at: last_publish.as_ref().map(|r| r.published_at_unix_secs),
        visibility_unverified: has_remote && !equal,
    };
    let evidence = PublicationEvidence {
        fetch,
        last_publish,
        last_agent_run_end_unix_secs: env.run_end.last(),
        now_unix_secs: now,
        remote_equals_workspace_remote: equal,
    };
    (evidence, facts)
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

/// The shell error for a memory repository failure. Closed, and no
/// message carries a path or a URL.
fn repo_error(error: MemoryRepoError) -> ShellError {
    use MemoryRepoError as E;
    use ShellErrorCode as C;
    let (code, message) = match error {
        E::NonFastForward => (
            C::MemoryReceiveFirst,
            "the remote is ahead of this memory repository: receive the memory first, then \
             publish again (the export is recorded on this device)",
        ),
        E::NoUpstream => (
            C::MemoryNoUpstream,
            "the memory repository needs a branch with an upstream to publish to",
        ),
        E::Offline => (C::MemoryOffline, "the memory remote could not be reached"),
        E::AuthenticationFailed => (
            C::MemoryAuthFailed,
            "the memory remote refused the credentials Git holds",
        ),
        E::Rejected => (C::MemoryPushRejected, "the memory remote refused the push"),
        E::NoIdentity => (
            C::MemoryNoIdentity,
            "the memory repository has no Git identity; set user.name and user.email there",
        ),
        E::EngramIgnored => (
            C::MemoryEngramIgnored,
            "the memory repository's ignore rules ignore the .engram manifest or a chunk file \
             under .engram, so it cannot be published whole (nothing was committed or pushed)",
        ),
        E::Busy => (
            C::MemoryRepoBusy,
            "another Git process is using the memory repository",
        ),
        E::ManifestUnconfirmed => return export_concurrent(),
        E::Diverged => (
            C::MemoryDiverged,
            "the memory repository and its remote each hold changes the other lacks; reconcile \
             them in Git (pull and resolve), then try again (nothing was changed)",
        ),
        E::LocalChanges => (
            C::MemoryLocalChanges,
            "the memory repository has local changes the remote's would overwrite; publish or \
             set them aside first (nothing was changed)",
        ),
        // Every cause answers alike: the cause is a diagnostic, not a wire
        // code, so it goes to the log (typed, never a path or Git's text).
        E::PullInterrupted(cause) => {
            tracing::warn!(?cause, "the memory pull was interrupted");
            (
                C::MemoryPullInterrupted,
                "the pull of the memory repository did not finish (it ran out of time, or failed and what \
             it had written could not be taken back completely); what it had written was taken \
             back where it could be. Check the memory repository (git status) before you \
             receive again",
            )
        }
        E::PullFailed => (
            C::MemoryPullFailed,
            "the pull of the memory repository could not finish writing its files (for example a \
             read-only folder, a full disk or a file another program holds open); what it had \
             written was taken back (nothing was changed). Check the memory repository, then \
             receive again",
        ),
        E::OperationInProgress => (
            C::MemoryOperationInProgress,
            "a merge, rebase, cherry-pick or revert is in progress in the memory repository; \
             finish or abort it, then publish again (nothing was committed or pushed)",
        ),
        E::Unavailable | E::NotARepository | E::Unreadable | E::ManifestTooLarge => (
            C::MemoryRepoUnusable,
            "Git is unavailable, or the memory folder is not the top level of a readable \
             Git repository",
        ),
    };
    ShellError::new(code, message)
}

fn not_approved() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryNotEngram,
        "the Engram binary is not approved on this device; approve it again",
    )
}

/// The R12 command, as a fixed argv with no path.
fn export_command(project: &str) -> Vec<String> {
    ["engram", "sync", "--project", project]
        .map(str::to_string)
        .to_vec()
}

/// The steps of Publish that need the one Publish slot: the refusals, the
/// export, its ledger entry, and the commit and push.
fn publish_steps(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    now: u64,
) -> Result<(), ShellError> {
    let view = setup.resolve(executables).map_err(config_unavailable)?;
    let Some(target) = view.target else {
        return Err(ShellError::new(
            ShellErrorCode::MemoryRepositoryInvalid,
            "the memory repository is not configured",
        ));
    };
    let BinaryStanding::Approved { path, digest } = view.binary else {
        return Err(not_approved());
    };
    let cli = factory(path, digest);
    // S3d: an Engram outside the supported range may migrate its store, so
    // nothing but its version is ever asked of it.
    match cli.version() {
        Ok(version) if is_supported_engram_version(version) => {}
        Err(MemorySyncError::Unapproved) => return Err(not_approved()),
        Ok(_) | Err(_) => return Err(publish_refusal_for_version()),
    }
    // RSP-001 D7: a conflicted manifest blocks until a person resolves it.
    match cli.manifest(&target.repository) {
        Ok(ManifestState::Conflicted) => {
            return Err(ShellError::new(
                ShellErrorCode::MemoryConflicted,
                "the memory manifest holds a merge conflict; resolve it first",
            ));
        }
        Ok(_) => {}
        Err(MemorySyncError::Unapproved) => return Err(not_approved()),
        Err(MemorySyncError::Unavailable) => {
            return Err(repo_error(MemoryRepoError::Unavailable));
        }
        Err(MemorySyncError::Unreadable) => return Err(export_failed()),
    }
    // RSP-001-R10: the memory must not travel with the product.
    let (_, equal) = remote_facts(env, &target.repository).map_err(repo_error)?;
    if equal {
        return Err(ShellError::new(
            ShellErrorCode::AuthorityConflict,
            "the memory repository is the workspace's own repository",
        ));
    }
    let mut ledger = JsonlMemoryLedger::open(setup.ledger_path().to_path_buf())
        .map_err(|_| ledger_unavailable())?;
    let before_ids = cli
        .chunk_ids(&target.repository)
        .map_err(|_| export_failed())?;
    let before = before_ids.last().cloned();
    let exported = cli.export(&target.repository, &target.project);
    let (outcome, after) = match &exported {
        Ok(ExportOutcome::Created(id)) => (LedgerOutcome::Created, Some(id.clone())),
        Ok(ExportOutcome::NothingNew { latest }) => (LedgerOutcome::NothingNew, latest.clone()),
        Ok(ExportOutcome::Unconfirmed { latest } | ExportOutcome::Concurrent { latest }) => {
            (LedgerOutcome::Failed, latest.clone())
        }
        Err(_) => (LedgerOutcome::Failed, before.clone()),
    };
    let recorded = ledger.append(&LedgerEntry {
        target: Some(ledger_key(&target)),
        command: export_command(&target.project),
        outcome,
        watermark_before: before,
        watermark_after: after,
        at_unix_secs: now,
    });
    // The manifest this export confirmed: the one read before it, plus the
    // chunk it created.
    let confirmed = match exported {
        Ok(ExportOutcome::Created(id)) => {
            let mut ids = before_ids;
            ids.push(id);
            ids
        }
        Ok(ExportOutcome::NothingNew { .. }) => before_ids,
        Err(MemorySyncError::Unapproved) => return Err(not_approved()),
        Ok(ExportOutcome::Concurrent { .. }) => return Err(export_concurrent()),
        Ok(ExportOutcome::Unconfirmed { .. }) | Err(_) => return Err(export_failed()),
    };
    // A chunk exported earlier but never pushed (a refused push) still has
    // to travel, so an export with nothing new also commits and pushes.
    let shipped = commit_and_push(env, &cli, &target.repository, &confirmed);
    match (shipped, recorded) {
        // The receive-first sentence says the export is recorded here; it
        // is not when the ledger append failed.
        (Err(error), Err(_)) if error.code == ShellErrorCode::MemoryReceiveFirst => {
            Err(receive_first_unrecorded())
        }
        (Err(error), _) => Err(error),
        (Ok(()), recorded) => recorded.map_err(|_| ledger_unavailable()),
    }
}

/// Commit `.engram` and push it, fast-forward only, only when the manifest
/// the commit would record is the one the export `confirmed`. Engram takes
/// no lock on `.engram`, so something else (most likely another export) can
/// still write between the export and the commit. The check runs on exactly
/// what the commit records, so a manifest that is not the confirmed one
/// (another chunk, or torn mid-write) is neither committed nor pushed.
/// Chunk ids are what is compared: the watermark and the receiver's import
/// check are defined on them, and Engram only ever appends an entry.
fn commit_and_push(
    env: &PublicationEnv<'_>,
    cli: &EngramCli,
    repository: &Path,
    confirmed: &[ChunkId],
) -> Result<(), ShellError> {
    let confirm = |staged: Option<&[u8]>| match staged {
        None => confirmed.is_empty(),
        Some(bytes) => cli.chunk_ids_in(bytes).is_ok_and(|ids| ids == confirmed),
    };
    let committed = env
        .git
        .commit_engram_confirmed(repository, &confirm)
        .map_err(repo_error)?;
    // The push carries exactly the commit whose manifest was confirmed: a
    // commit another process makes on the branch meanwhile never travels
    // with it. A branch with no commit at all cannot be published, as a
    // push of it never could.
    let Some(confirmed) = committed.commit else {
        return Err(repo_error(MemoryRepoError::NoUpstream));
    };
    match env
        .git
        .push_confirmed(repository, &confirmed, &committed.target)
        .map_err(repo_error)?
    {
        PushOutcome::NoUpstream => Err(repo_error(MemoryRepoError::NoUpstream)),
        PushOutcome::Pushed | PushOutcome::UpToDate => Ok(()),
    }
}

fn receive_first_unrecorded() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryReceiveFirstUnrecorded,
        "the remote is ahead of this memory repository: receive the memory first, then \
         publish again (this device could not record the export in its ledger)",
    )
}

fn publish_refusal_for_version() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryEngramUnsupported,
        "this Engram version is not validated by Omnifrons, or its version could not be read; \
         nothing was exported, committed or pushed",
    )
}

fn export_failed() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryExportFailed,
        "Engram's export failed or could not be confirmed; nothing was committed or pushed. \
         Check the memory, then publish again",
    )
}

fn export_concurrent() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryExportConcurrent,
        "the memory manifest changed while this export ran, most likely through another Engram \
         export, so nothing was committed or pushed. Publish again once it has finished",
    )
}

fn ledger_unavailable() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryLedgerUnavailable,
        "the publish ledger of this device could not be written or read",
    )
}

/// Publish the memory on the user's click (RSP-001 S4h), and only then:
/// refusals first (configured, approved, D7, R10), then `engram sync
/// --project`, one R12 ledger entry whatever the export did, and, for an
/// export, a commit of `.engram` and a fast-forward push. The answer is a
/// fresh status with publication evidence, which carries the R10 visibility
/// warning. Publishes are serialized: a second waits for the first.
///
/// Blocking: it runs Engram and Git, and fetches.
///
/// # Errors
///
/// The existing configuration codes (`memory-repository-invalid` when
/// unconfigured, `memory-not-engram` when the binary is not approved,
/// `memory-config-unavailable`), then `memory-engram-unsupported`
/// (the version is outside the supported range, or unreadable),
/// `memory-conflicted`, `authority-conflict`, `memory-ledger-unavailable`,
/// `memory-export-failed`, `memory-receive-first-unrecorded` (the remote is
/// ahead and the ledger entry could not be written), and the Git codes of
/// [`repo_error`].
pub fn publish_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    // The slot is held through the closing observation too: no status read
    // fetches across the export, the push or the fetch that proves them.
    // The observation therefore reads with [`observe_inner`], never through
    // a guard that would wait on the slot this publish holds.
    let _slot = setup.publish_slot();
    // The push changes what the upstream holds: no earlier fetch is
    // evidence of it, whatever the steps end in.
    let steps = publish_steps(setup, executables, factory, env, now);
    setup.forget_fetch();
    steps?;
    observe_inner(
        setup,
        executables,
        factory,
        Some(env),
        FetchPlan::Always,
        now,
    )
    .map(|(status, _)| status)
}

/// The R12 command of a receive, as a fixed argv with no path.
fn import_command(project: &str) -> Vec<String> {
    ["engram", "sync", "--import", "--project", project]
        .map(str::to_string)
        .to_vec()
}

fn receive_refusal_for_version() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryEngramUnsupported,
        "this Engram version is not validated by Omnifrons, or its version could not be read; \
         nothing was fetched or imported",
    )
}

fn import_failed() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryImportFailed,
        "Engram's import failed or answered something undocumented, or the memory manifest \
         could not be read; chunks imported before the failure stay imported. Check the memory \
         repository, then receive again",
    )
}

fn import_incomplete() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryImportIncomplete,
        "Engram's import ended, but chunks are still pending import, or the status could not be \
         read to confirm it; a chunk file may be missing from the memory repository. Receive \
         again once the sender has published",
    )
}

/// [`repo_error`] in Receive's words where Publish's would mislead.
fn receive_repo_error(error: MemoryRepoError) -> ShellError {
    match error {
        MemoryRepoError::NoUpstream => ShellError::new(
            ShellErrorCode::MemoryNoUpstream,
            "the memory repository needs a branch with an upstream to receive from",
        ),
        MemoryRepoError::OperationInProgress => ShellError::new(
            ShellErrorCode::MemoryOperationInProgress,
            "a merge, rebase, cherry-pick or revert is in progress in the memory repository; \
             finish or abort it, then receive again (nothing was changed)",
        ),
        // A held index lock, or a repository that changed while Receive ran:
        // the tracking ref moved since the fetch, or the branch moved during
        // the fast-forward. Nothing moved in any case.
        MemoryRepoError::Busy => ShellError::new(
            ShellErrorCode::MemoryRepoBusy,
            "another Git process is using the memory repository, or the repository changed while \
             this receive ran; receive again (nothing was changed). If no Git process is running, \
             one that stopped left a lock file in the repository's .git folder (index.lock, or a \
             branch's .lock under refs): remove it first",
        ),
        other => repo_error(other),
    }
}

/// The import ran but its R12 entry could not be written: the memory may be
/// imported, and this device has no record of it.
fn receive_unrecorded() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryLedgerUnavailable,
        "the import ran, but this device could not record it in its ledger; check the Memory \
         status to see what was imported",
    )
}

/// The local manifest could not be read before the pull: nothing ran.
fn receive_manifest_unreadable() -> ShellError {
    ShellError::new(
        ShellErrorCode::MemoryImportFailed,
        "the memory manifest could not be read, so nothing was fetched or imported. Check the \
         memory repository, then receive again",
    )
}

/// RSP-001 D7 for Receive: a conflicted manifest blocks until a person
/// resolves it. `unreadable` is the answer for a manifest that cannot be
/// read: before the pull nothing has run, after it the pull stays.
fn refuse_conflicted_receive(
    cli: &EngramCli,
    repository: &Path,
    unreadable: fn() -> ShellError,
) -> Result<(), ShellError> {
    match cli.manifest(repository) {
        Ok(ManifestState::Conflicted) => Err(ShellError::new(
            ShellErrorCode::MemoryConflicted,
            "the memory manifest holds a merge conflict; resolve it first (nothing was imported)",
        )),
        Ok(_) => Ok(()),
        Err(MemorySyncError::Unapproved) => Err(not_approved()),
        Err(MemorySyncError::Unavailable) => Err(repo_error(MemoryRepoError::Unavailable)),
        Err(MemorySyncError::Unreadable) => Err(unreadable()),
    }
}

/// The steps of Receive that need the one Publish slot: the refusals, the
/// fetch and fast-forward, the import, its ledger entry and the status
/// read that confirms it.
fn receive_steps(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    now: u64,
) -> Result<(), ShellError> {
    let view = setup.resolve(executables).map_err(config_unavailable)?;
    let Some(target) = view.target else {
        return Err(ShellError::new(
            ShellErrorCode::MemoryRepositoryInvalid,
            "the memory repository is not configured",
        ));
    };
    let BinaryStanding::Approved { path, digest } = view.binary else {
        return Err(not_approved());
    };
    let cli = factory(path, digest);
    // S3d: an Engram outside the supported range may migrate its store, so
    // nothing but its version is ever asked of it.
    match cli.version() {
        Ok(version) if is_supported_engram_version(version) => {}
        Err(MemorySyncError::Unapproved) => return Err(not_approved()),
        Ok(_) | Err(_) => return Err(receive_refusal_for_version()),
    }
    refuse_conflicted_receive(&cli, &target.repository, receive_manifest_unreadable)?;
    // RSP-001-R10: the memory must not travel with the product.
    let (_, equal) = remote_facts(env, &target.repository).map_err(repo_error)?;
    if equal {
        return Err(ShellError::new(
            ShellErrorCode::AuthorityConflict,
            "the memory repository is the workspace's own repository",
        ));
    }
    // An import that could not be recorded never runs (R12).
    let mut ledger = JsonlMemoryLedger::open(setup.ledger_path().to_path_buf())
        .map_err(|_| ledger_unavailable())?;
    let before = cli
        .chunk_ids(&target.repository)
        .map_err(|_| receive_manifest_unreadable())?
        .last()
        .cloned();
    let fetched = match env
        .git
        .fetch_upstream(&target.repository)
        .map_err(receive_repo_error)?
    {
        RepoFetch::Fetched(commit) => commit,
        RepoFetch::NoUpstream => return Err(receive_repo_error(MemoryRepoError::NoUpstream)),
    };
    env.git
        .fast_forward(&target.repository, &fetched)
        .map_err(receive_repo_error)?;
    // D7 again: the pulled manifest may hold a conflict someone pushed.
    refuse_conflicted_receive(&cli, &target.repository, import_failed)?;
    // The pulled manifest was just read, so this read only fails if it
    // changed meanwhile; the entry then records no watermark after, and the
    // import and the status read still decide the outcome.
    let after = cli
        .chunk_ids(&target.repository)
        .ok()
        .and_then(|ids| ids.last().cloned());
    let imported = cli.import(&target.repository, &target.project);
    // Engram answers success also for a chunk file it could not find, so
    // only a status with nothing pending confirms the import.
    let pending = match imported {
        Ok(_) => cli
            .status(&target.repository, &target.project)
            .ok()
            .map(|counts| counts.pending_import),
        Err(_) => None,
    };
    let outcome = match (imported, pending) {
        (Ok(ImportOutcome::Imported { .. }), Some(0)) => LedgerOutcome::Imported,
        (Ok(ImportOutcome::NothingToImport), Some(0)) => LedgerOutcome::NothingToImport,
        _ => LedgerOutcome::Failed,
    };
    let recorded = ledger.append(&LedgerEntry {
        target: Some(ledger_key(&target)),
        command: import_command(&target.project),
        outcome,
        watermark_before: before,
        watermark_after: after,
        at_unix_secs: now,
    });
    match imported {
        Err(MemorySyncError::Unapproved) => return Err(not_approved()),
        Err(_) => return Err(import_failed()),
        Ok(_) if pending != Some(0) => return Err(import_incomplete()),
        Ok(_) => {}
    }
    recorded.map_err(|_| receive_unrecorded())
}

/// Receive the memory on the user's click (RSP-001 Receive), and only
/// then: refusals first (configured, approved, supported version, D7, R10,
/// a ledger to record in), then a fetch and a fast-forward of the memory
/// repository (never a merge or a rewrite), D7 on the pulled manifest,
/// `engram sync --import --project`, a status read that must show nothing
/// pending import, and one R12 ledger entry for the import whatever it did.
/// A receive stopped before its import ran records nothing, as a publish
/// stopped before its export does. The answer is a fresh status. Receives
/// take the one Publish slot: they never overlap a publish or a status
/// fetch.
///
/// Blocking: it runs Engram and Git, and fetches.
///
/// # Errors
///
/// The configuration codes (`memory-repository-invalid`,
/// `memory-not-engram`, `memory-config-unavailable`),
/// `memory-engram-unsupported`, `memory-conflicted`, `authority-conflict`,
/// `memory-ledger-unavailable`, `memory-import-failed`,
/// `memory-import-incomplete`, and the Git codes of [`repo_error`]
/// (`memory-diverged` and `memory-local-changes` among them).
pub fn receive_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: &PublicationEnv<'_>,
    now: u64,
) -> Result<MemoryStatusDto, ShellError> {
    let _slot = setup.publish_slot();
    let steps = receive_steps(setup, executables, factory, env, now);
    // The fast-forward changed the repository: no earlier fetch describes
    // it, whatever the steps end in.
    setup.forget_fetch();
    steps?;
    observe_inner(
        setup,
        executables,
        factory,
        Some(env),
        FetchPlan::Always,
        now,
    )
    .map(|(status, _)| status)
}

fn unknown_candidate() -> ShellError {
    ShellError::new(
        ShellErrorCode::NoCandidate,
        "no probed candidate with that id is known",
    )
}

/// Run `body` over the memory repository's Git port and the facts the
/// publication evidence needs from the shell. `None` for the port when Git
/// cannot be located.
pub(crate) fn with_publication_env<T>(
    app: &AppHandle,
    body: impl FnOnce(Option<&PublicationEnv<'_>>) -> T,
) -> T {
    let workspace = crate::ipc::handoff::workspace_in(&app.state::<AdapterState>())
        .ok()
        .map(|root| root.path().to_path_buf());
    let clock = app.state::<std::sync::Arc<RunEndClock>>();
    match GitCli::locate(GitCliOptions::default()) {
        Ok(git) => body(Some(&PublicationEnv {
            git: &git,
            workspace: workspace.as_deref(),
            run_end: RunEndSource::Live(&clock),
        })),
        Err(_) => body(None),
    }
}

/// Where this device's memory observation stands, read fresh, with the
/// publication evidence when Git is available. Run when the Memory section
/// opens or refreshes (a fetch), and after an agent run ends with
/// `reuse_recent` (a fetch made in the last [`FETCH_REUSE_SECS`] seconds is
/// reused). A running publish makes it read without a fetch
/// ([`read_memory_status`]).
///
/// # Errors
///
/// `memory-config-unavailable`, also when its blocking task panicked.
#[tauri::command]
pub async fn memory_status(
    app: AppHandle,
    reuse_recent: Option<bool>,
) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(
        task_panicked(
            ShellErrorCode::MemoryConfigUnavailable,
            "the memory status could not be read",
        ),
        move || {
            let setup = app.state::<MemorySetup>();
            let executables = app.state::<ExecutableState>();
            with_publication_env(&app, |env| match env {
                Some(env) => read_memory_status(
                    &setup,
                    &executables,
                    &EngramCli::new,
                    env,
                    reuse_recent == Some(true),
                    unix_now(),
                ),
                None => observe_memory(&setup, &executables, &EngramCli::new, unix_now()),
            })
        },
    )
    .await?
}

/// What `memory_publish` answers when its blocking task panicked. The
/// publish may have exported, recorded or pushed before it stopped, so the
/// sentence says nothing about what was done.
fn publish_interrupted() -> impl FnOnce() -> ShellError {
    task_panicked(
        ShellErrorCode::MemoryPublishInterrupted,
        "the publish stopped unexpectedly; check the Memory status to see what was done",
    )
}

/// Publish the memory now: the user's click, and nothing else, calls this.
///
/// # Errors
///
/// As [`publish_memory`]; `memory-repo-unusable` when Git cannot be
/// located; `memory-publish-interrupted` when its blocking task panicked.
#[tauri::command]
pub async fn memory_publish(app: AppHandle) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(publish_interrupted(), move || {
        let setup = app.state::<MemorySetup>();
        let executables = app.state::<ExecutableState>();
        with_publication_env(&app, |env| {
            let env = env.ok_or_else(|| repo_error(MemoryRepoError::Unavailable))?;
            publish_memory(&setup, &executables, &EngramCli::new, env, unix_now())
        })
    })
    .await?
}

/// What `memory_receive` answers when its blocking task panicked. The
/// receive may have pulled, imported or recorded before it stopped, so the
/// sentence says nothing about what was done.
fn receive_interrupted() -> impl FnOnce() -> ShellError {
    task_panicked(
        ShellErrorCode::MemoryReceiveInterrupted,
        "the receive stopped unexpectedly; check the Memory status to see what was done",
    )
}

/// Receive the memory now: the user's click, and nothing else, calls this.
///
/// # Errors
///
/// As [`receive_memory`]; `memory-repo-unusable` when Git cannot be
/// located; `memory-receive-interrupted` when its blocking task panicked.
#[tauri::command]
pub async fn memory_receive(app: AppHandle) -> Result<MemoryStatusDto, ShellError> {
    run_blocking(receive_interrupted(), move || {
        let setup = app.state::<MemorySetup>();
        let executables = app.state::<ExecutableState>();
        with_publication_env(&app, |env| {
            let env = env.ok_or_else(|| repo_error(MemoryRepoError::Unavailable))?;
            receive_memory(&setup, &executables, &EngramCli::new, env, unix_now())
        })
    })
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

        /// How many times the fake ran `engram sync --project <p>` (an
        /// export); `sync --status` and `version` are not exports.
        fn exports(&self) -> usize {
            std::fs::read_to_string(self.root().join("data").join("fake").join("calls.jsonl"))
                .map_or(0, |log| {
                    log.lines()
                        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                        .filter(|call| call["argv"][0] == "sync" && call["argv"][1] == "--project")
                        .count()
                })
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
                "lastPublishedAt",
                "posture",
                "project",
                "readAt",
                "reason",
                "repository",
                "schema",
                "state",
                "visibilityUnverified",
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

    // ---- Publish memory (RSP-001 S4h, delivery 2) -------------------------

    use super::{
        FETCH_REUSE_SECS, PublicationEnv, RunEndSource, observe_publication, publish_memory,
        read_memory_status, receive_memory,
    };
    use omnifrons_adapters::GitCli;
    use omnifrons_adapters::git_cli::{GitCliOptions, GitEnv};
    use omnifrons_app::memory_repo::{
        ConfirmedCommit, FastForward, FetchOutcome as RepoFetch, MemoryRepoError, MemoryRepoPort,
        PushOutcome, PushTarget, RepoRemote, UpstreamManifest,
    };

    /// What one status read did.
    struct Read {
        status: MemoryStatusDto,
        fetches: u32,
        slot_held_while_fetching: bool,
    }

    /// The real Git port, counting fetches, and noting that the Publish
    /// slot could not be taken while one ran.
    struct CountingRepo<'a> {
        git: &'a GitCli,
        setup: &'a MemorySetup,
        fetches: std::cell::Cell<u32>,
        slot_held_while_fetching: std::cell::Cell<bool>,
        /// How long the manifest read takes to return after Git answered, so
        /// the fetch outcome describes the repository as it was.
        delay: Duration,
        /// Runs once Git has answered the manifest read and before it
        /// returns, so a test can order other threads against a fetch in
        /// flight whose outcome already describes the repository.
        in_fetch: Option<&'a dyn Fn()>,
        /// Runs before the remotes are listed, under the fetch slot of a
        /// publication-evidence read, so a test can hold that slot during a
        /// read that fetches nothing.
        in_remotes: Option<&'a dyn Fn()>,
    }

    impl MemoryRepoPort for CountingRepo<'_> {
        fn commit_engram_confirmed(
            &self,
            repository: &Path,
            confirm: &dyn Fn(Option<&[u8]>) -> bool,
        ) -> Result<ConfirmedCommit, MemoryRepoError> {
            self.git.commit_engram_confirmed(repository, confirm)
        }

        fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_current(repository)
        }

        fn push_confirmed(
            &self,
            repository: &Path,
            commit: &str,
            target: &PushTarget,
        ) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_confirmed(repository, commit, target)
        }

        fn fetch_upstream(&self, repository: &Path) -> Result<RepoFetch, MemoryRepoError> {
            self.fetches.set(self.fetches.get() + 1);
            if self.setup.try_fetch_slot().is_some() {
                self.slot_held_while_fetching.set(false);
            }
            self.git.fetch_upstream(repository)
        }

        fn fast_forward(
            &self,
            repository: &Path,
            commit: &str,
        ) -> Result<FastForward, MemoryRepoError> {
            self.git.fast_forward(repository, commit)
        }

        fn manifest_at_upstream(
            &self,
            repository: &Path,
        ) -> Result<UpstreamManifest, MemoryRepoError> {
            let manifest = self.git.manifest_at_upstream(repository);
            if let Some(hook) = self.in_fetch {
                hook();
            }
            std::thread::sleep(self.delay);
            manifest
        }

        fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError> {
            if let Some(hook) = self.in_remotes {
                hook();
            }
            self.git.remotes(repository)
        }
    }

    /// A device whose memory repository is a real Git clone of a bare
    /// upstream, plus a second clone that plays another device and a
    /// workspace repository. Never the network.
    struct Published {
        device: Device,
    }

    impl Published {
        fn new(label: &str) -> Self {
            let device = Device::ready(label);
            let published = Self { device };
            let root = published.root();
            std::fs::create_dir_all(root.join("scratch")).expect("scratch");
            std::fs::create_dir_all(root.join("xdg")).expect("xdg");
            published.git(&root, &["init", "-q", "--bare", "-b", "main", "bare.git"]);
            let repo = published.device.repo();
            published.git(&repo, &["init", "-q", "-b", "main"]);
            published.identify(&repo);
            std::fs::write(repo.join("README.md"), "memory\n").expect("readme");
            published.git(&repo, &["add", "-A"]);
            published.git(&repo, &["commit", "-q", "-m", "initial"]);
            published.git(&repo, &["remote", "add", "origin", &published.bare()]);
            published.git(&repo, &["push", "-q", "-u", "origin", "main"]);
            published
        }

        fn root(&self) -> PathBuf {
            self.device.root().to_path_buf()
        }

        fn bare(&self) -> String {
            self.root()
                .join("bare.git")
                .to_str()
                .expect("utf-8")
                .to_string()
        }

        fn git_env(&self) -> GitEnv {
            let root = self.root();
            let mut env = GitEnv::from_process();
            assert!(env.set("HOME", root.join("home")));
            assert!(env.set("USERPROFILE", root.join("home")));
            assert!(env.set("XDG_CONFIG_HOME", root.join("xdg")));
            env.remove("HOMEDRIVE");
            env.remove("HOMEPATH");
            env.skip_system_config();
            env
        }

        /// Run real `git` in `dir`, in the device's sandbox.
        fn git(&self, dir: &Path, args: &[&str]) -> String {
            let root = self.root();
            let output = std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("HOME", root.join("home"))
                .env("XDG_CONFIG_HOME", root.join("xdg"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("git runs");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        fn identify(&self, repo: &Path) {
            self.git(repo, &["config", "user.name", "Test User"]);
            self.git(repo, &["config", "user.email", "test@example.invalid"]);
        }

        /// Another device: a clone of the bare upstream.
        fn other(&self) -> PathBuf {
            let other = self.root().join("other");
            self.git(&self.root(), &["clone", "-q", &self.bare(), "other"]);
            self.identify(&other);
            other
        }

        /// The other device pushes `file` with `bytes`.
        fn push_from_other(&self, file: &str, bytes: &str) {
            let other = if self.root().join("other").exists() {
                self.root().join("other")
            } else {
                self.other()
            };
            if let Some(parent) = Path::new(file).parent() {
                std::fs::create_dir_all(other.join(parent)).expect("dir");
            }
            std::fs::write(other.join(file), bytes).expect("file");
            self.git(&other, &["add", "-A"]);
            self.git(&other, &["commit", "-q", "-m", "other device"]);
            self.git(&other, &["push", "-q", "origin", "main"]);
        }

        /// A workspace repository whose `origin` is `url`.
        fn workspace(&self, url: &str) -> PathBuf {
            let ws = self.root().join("workspace");
            std::fs::create_dir_all(&ws).expect("workspace");
            self.git(&ws, &["init", "-q", "-b", "main"]);
            self.git(&ws, &["remote", "add", "origin", url]);
            ws
        }

        fn git_cli(&self) -> GitCli {
            GitCli::locate(GitCliOptions {
                env: self.git_env(),
                scratch_root: self.root().join("scratch"),
                ..GitCliOptions::default()
            })
            .expect("git on PATH")
        }

        fn publish(
            &self,
            workspace: Option<&Path>,
            last_run_end: Option<u64>,
            now: u64,
        ) -> Result<MemoryStatusDto, ShellErrorCode> {
            let git = self.git_cli();
            let env = PublicationEnv {
                git: &git,
                workspace,
                run_end: RunEndSource::Fixed(last_run_end),
            };
            publish_memory(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                &env,
                now,
            )
            .map_err(|error| error.code)
        }

        fn status(
            &self,
            workspace: Option<&Path>,
            last_run_end: Option<u64>,
            now: u64,
        ) -> MemoryStatusDto {
            let git = self.git_cli();
            let env = PublicationEnv {
                git: &git,
                workspace,
                run_end: RunEndSource::Fixed(last_run_end),
            };
            observe_publication(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                &env,
                now,
            )
            .expect("observed")
        }

        /// The status read the section and the run-end proposal use, over a
        /// Git port that counts its fetches and notes whether the Publish
        /// slot was held while it fetched.
        fn read(&self, reuse_recent: bool, last_run_end: Option<u64>, now: u64) -> Read {
            self.read_gated(reuse_recent, last_run_end, now, Duration::ZERO, None)
        }

        /// [`Self::read`] that runs `in_remotes` under the fetch slot, before
        /// the evidence is gathered (it fetches or reuses after it).
        fn read_holding(&self, reuse_recent: bool, now: u64, in_remotes: &dyn Fn()) -> Read {
            self.read_hooked(
                reuse_recent,
                None,
                now,
                Duration::ZERO,
                None,
                Some(in_remotes),
            )
        }

        /// [`Self::read`] whose upstream read returns `delay` after Git answered.
        fn read_gated(
            &self,
            reuse_recent: bool,
            last_run_end: Option<u64>,
            now: u64,
            delay: Duration,
            in_fetch: Option<&dyn Fn()>,
        ) -> Read {
            self.read_hooked(reuse_recent, last_run_end, now, delay, in_fetch, None)
        }

        /// [`Self::read`] with every hook of [`CountingRepo`].
        fn read_hooked(
            &self,
            reuse_recent: bool,
            last_run_end: Option<u64>,
            now: u64,
            delay: Duration,
            in_fetch: Option<&dyn Fn()>,
            in_remotes: Option<&dyn Fn()>,
        ) -> Read {
            let git = self.git_cli();
            let counting = CountingRepo {
                git: &git,
                setup: &self.device.setup,
                fetches: std::cell::Cell::new(0),
                slot_held_while_fetching: std::cell::Cell::new(true),
                delay,
                in_fetch,
                in_remotes,
            };
            let env = PublicationEnv {
                git: &counting,
                workspace: None,
                run_end: RunEndSource::Fixed(last_run_end),
            };
            let status = read_memory_status(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                &env,
                reuse_recent,
                now,
            )
            .expect("read");
            Read {
                status,
                fetches: counting.fetches.get(),
                slot_held_while_fetching: counting.slot_held_while_fetching.get(),
            }
        }

        fn ledger_lines(&self) -> Vec<String> {
            std::fs::read_to_string(self.root().join("memory-ledger.jsonl"))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default()
        }

        /// What the upstream holds at `main:<path>`, when it does.
        fn upstream_file(&self, path: &str) -> Option<String> {
            let output = std::process::Command::new("git")
                .current_dir(self.root().join("bare.git"))
                .args(["show", &format!("main:{path}")])
                .output()
                .expect("git runs");
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        }
    }

    #[test]
    fn publishing_exports_records_commits_pushes_and_reads_current() {
        let p = Published::new("publish-happy");
        let status = p.publish(None, None, NOW).expect("published");
        assert_eq!(tokens(&status), ("current", "watermark-published"));
        assert_eq!(status.watermark.as_deref(), Some("a1b2c3d4"));
        assert_eq!(status.last_published_at, Some(NOW));
        assert!(
            status.visibility_unverified,
            "a remote nobody proved private"
        );
        let ledger = p.ledger_lines();
        assert_eq!(ledger.len(), 1);
        assert!(ledger[0].contains("created") && ledger[0].contains("a1b2c3d4"));
        assert!(
            !ledger[0].contains("/tmp"),
            "no path in the ledger: {}",
            ledger[0]
        );
        let manifest = p.upstream_file(".engram/manifest.json").expect("pushed");
        assert!(manifest.contains("a1b2c3d4"));
        // A fresh status agrees, and an unpublished device does not claim it.
        assert_eq!(p.status(None, None, NOW + 60).state, "current");
    }

    impl Published {
        /// Point the device at `repository` and `project` (Engram's own
        /// validation applies), keeping its approved binary.
        fn reconfigure(&self, repository: &Path, project: &str) {
            configure_memory(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                repository.to_str().expect("utf-8"),
                project,
                NOW,
            )
            .expect("reconfigured");
        }
    }

    /// The ledger is device-wide, so a publish proves only the target it
    /// was for (RSP-001 S5, R12): another project of the same repository
    /// is not `current` on its watermark, and coming back to the first one
    /// counts the publish again.
    #[test]
    fn a_publish_proves_only_its_project() {
        let p = Published::new("scoped-project");
        p.publish(None, None, NOW).expect("published");
        assert_eq!(p.status(None, None, NOW + 1).state, "current");

        p.reconfigure(&p.device.repo(), "another-project");
        let other = p.status(None, None, NOW + 2);
        assert_eq!(
            tokens(&other),
            ("uncertain", "export-unproven"),
            "{other:?}"
        );
        assert_eq!(other.watermark, None, "no watermark of another project");
        assert_eq!(other.last_published_at, None);

        p.reconfigure(&p.device.repo(), "omnifrons");
        let back = p.status(None, None, NOW + 3);
        assert_eq!(tokens(&back), ("current", "watermark-published"));
        assert_eq!(back.watermark.as_deref(), Some("a1b2c3d4"));
    }

    /// The same project name in another memory repository is another
    /// target, and the ledger holds neither repository's path.
    #[test]
    fn a_publish_proves_only_its_repository_and_the_ledger_holds_no_path() {
        let p = Published::new("scoped-repository");
        p.publish(None, None, NOW).expect("published");
        let other = p.other();

        p.reconfigure(&other, "omnifrons");
        let status = p.status(None, None, NOW + 1);
        assert_eq!(
            tokens(&status),
            ("uncertain", "export-unproven"),
            "{status:?}"
        );
        assert_eq!(status.watermark, None);

        let ledger = p.ledger_lines().join("\n");
        for path in [p.device.repo(), other] {
            let path = path.to_str().expect("utf-8");
            assert!(!ledger.contains(path), "no path in the ledger: {ledger}");
        }
    }

    #[test]
    fn an_unpublished_device_is_uncertain_and_reads_the_evidence() {
        let p = Published::new("unpublished");
        let status = p.status(None, None, NOW);
        assert_eq!(tokens(&status), ("uncertain", "export-unproven"));
        assert_eq!(status.last_published_at, None);
        assert!(status.visibility_unverified);
        assert!(p.ledger_lines().is_empty());
        assert!(
            !p.root().join("memory-ledger.jsonl").exists(),
            "observing never creates the ledger"
        );
    }

    #[test]
    fn nothing_new_is_a_success_with_its_own_ledger_entry() {
        let p = Published::new("nothing-new");
        p.device.modes(&["nothing-new"]);
        let status = p
            .publish(None, None, NOW)
            .expect("nothing new is not an error");
        assert_eq!(status.state, "uncertain", "no chunk proves anything");
        let ledger = p.ledger_lines();
        assert_eq!(ledger.len(), 1);
        assert!(ledger[0].contains("nothing-new"));
        assert_eq!(p.upstream_file(".engram/manifest.json"), None);
    }

    /// Another Engram export in the memory repository while Publish runs
    /// (#290) is reported as such: the ledger records a failed export and
    /// nothing is committed or pushed.
    #[test]
    fn a_concurrent_export_is_reported_and_nothing_is_published() {
        let p = Published::new("concurrent-export");
        let repo = p.device.repo();
        let head = p.git(&repo, &["rev-parse", "HEAD"]);
        p.device
            .modes(&["export-id=0123abcd", "concurrent=99999999"]);
        assert_eq!(
            p.publish(None, None, NOW),
            Err(ShellErrorCode::MemoryExportConcurrent)
        );
        let ledger = p.ledger_lines();
        assert_eq!(ledger.len(), 1);
        assert!(ledger[0].contains("\"failed\""), "{}", ledger[0]);
        assert_eq!(
            p.git(&repo, &["rev-parse", "HEAD"]),
            head,
            "nothing committed"
        );
        assert_eq!(
            p.upstream_file(".engram/manifest.json"),
            None,
            "nothing pushed"
        );
    }

    /// The real Git port, with something else writing the manifest between
    /// Publish's export and its commit, just before `.engram` is staged:
    /// another chunk appended, or the manifest torn mid-write.
    struct LateWriter<'a> {
        git: &'a GitCli,
        torn: bool,
    }

    impl MemoryRepoPort for LateWriter<'_> {
        fn commit_engram_confirmed(
            &self,
            repository: &Path,
            confirm: &dyn Fn(Option<&[u8]>) -> bool,
        ) -> Result<ConfirmedCommit, MemoryRepoError> {
            let path = repository.join(".engram").join("manifest.json");
            let text = std::fs::read_to_string(&path).expect("the export wrote a manifest");
            let late = if self.torn {
                text[..text.len() / 2].to_string()
            } else {
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&text).expect("manifest json");
                manifest["chunks"]
                    .as_array_mut()
                    .expect("chunks")
                    .push(serde_json::json!({ "id": "99999999" }));
                manifest.to_string()
            };
            std::fs::write(&path, late).expect("the late write");
            self.git.commit_engram_confirmed(repository, confirm)
        }

        fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_current(repository)
        }

        fn push_confirmed(
            &self,
            repository: &Path,
            commit: &str,
            target: &PushTarget,
        ) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_confirmed(repository, commit, target)
        }

        fn fetch_upstream(&self, repository: &Path) -> Result<RepoFetch, MemoryRepoError> {
            self.git.fetch_upstream(repository)
        }

        fn fast_forward(
            &self,
            repository: &Path,
            commit: &str,
        ) -> Result<FastForward, MemoryRepoError> {
            self.git.fast_forward(repository, commit)
        }

        fn manifest_at_upstream(
            &self,
            repository: &Path,
        ) -> Result<UpstreamManifest, MemoryRepoError> {
            self.git.manifest_at_upstream(repository)
        }

        fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError> {
            self.git.remotes(repository)
        }
    }

    /// A manifest changed after the export confirmed it and before the
    /// commit (#290), with another chunk or torn mid-write, is neither
    /// committed nor pushed: the manifest the commit would record is
    /// checked against the confirmed export, and nothing is left staged.
    #[test]
    fn a_manifest_changed_before_the_commit_is_neither_committed_nor_pushed() {
        for torn in [false, true] {
            let p = Published::new(if torn { "late-torn" } else { "late-chunk" });
            p.device.modes(&["export-id=0123abcd"]);
            let repo = p.device.repo();
            let head = p.git(&repo, &["rev-parse", "HEAD"]);
            let git = p.git_cli();
            let env = PublicationEnv {
                git: &LateWriter { git: &git, torn },
                workspace: None,
                run_end: RunEndSource::Fixed(None),
            };
            let refused = publish_memory(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                &env,
                NOW,
            )
            .expect_err("refused");
            assert_eq!(
                refused.code,
                ShellErrorCode::MemoryExportConcurrent,
                "torn {torn}"
            );
            assert_eq!(
                p.git(&repo, &["rev-parse", "HEAD"]),
                head,
                "torn {torn}: no commit"
            );
            assert_eq!(
                p.git(&repo, &["diff", "--cached", "--name-only"]),
                "",
                "torn {torn}: nothing left staged"
            );
            assert_eq!(
                p.upstream_file(".engram/manifest.json"),
                None,
                "torn {torn}"
            );
            let ledger = p.ledger_lines();
            assert_eq!(ledger.len(), 1);
            assert!(
                ledger[0].contains("\"created\""),
                "the export itself was clean"
            );
        }
    }

    /// The real Git port, with another process committing on the branch
    /// right after Publish's commit step and before its push.
    struct CommitsAfter<'a> {
        git: &'a GitCli,
        after: &'a dyn Fn(),
    }

    impl MemoryRepoPort for CommitsAfter<'_> {
        fn commit_engram_confirmed(
            &self,
            repository: &Path,
            confirm: &dyn Fn(Option<&[u8]>) -> bool,
        ) -> Result<ConfirmedCommit, MemoryRepoError> {
            let confirmed = self.git.commit_engram_confirmed(repository, confirm);
            (self.after)();
            confirmed
        }

        fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_current(repository)
        }

        fn push_confirmed(
            &self,
            repository: &Path,
            commit: &str,
            target: &PushTarget,
        ) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_confirmed(repository, commit, target)
        }

        fn fetch_upstream(&self, repository: &Path) -> Result<RepoFetch, MemoryRepoError> {
            self.git.fetch_upstream(repository)
        }

        fn fast_forward(
            &self,
            repository: &Path,
            commit: &str,
        ) -> Result<FastForward, MemoryRepoError> {
            self.git.fast_forward(repository, commit)
        }

        fn manifest_at_upstream(
            &self,
            repository: &Path,
        ) -> Result<UpstreamManifest, MemoryRepoError> {
            self.git.manifest_at_upstream(repository)
        }

        fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError> {
            self.git.remotes(repository)
        }
    }

    /// A commit another process makes on the branch between Publish's
    /// commit step and its push never travels with the push (#298): Publish
    /// pushes exactly the commit whose manifest it confirmed, whether it
    /// made one or had nothing new.
    #[test]
    fn a_commit_made_after_the_check_never_travels_with_the_push() {
        for nothing_new in [false, true] {
            let p = Published::new(if nothing_new {
                "after-nothing"
            } else {
                "after-created"
            });
            let repo = p.device.repo();
            if nothing_new {
                p.publish(None, None, NOW).expect("a first publish");
                p.device.modes(&["nothing-new"]);
            } else {
                p.device.modes(&["export-id=0123abcd"]);
            }
            let after = || {
                let path = repo.join(".engram").join("manifest.json");
                let text = std::fs::read_to_string(&path).expect("the manifest");
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&text).expect("manifest json");
                manifest["chunks"]
                    .as_array_mut()
                    .expect("chunks")
                    .push(serde_json::json!({ "id": "99999999" }));
                std::fs::write(&path, manifest.to_string()).expect("another manifest");
                p.git(
                    &repo,
                    &[
                        "commit",
                        "-q",
                        "-m",
                        "someone else",
                        "--",
                        ".engram/manifest.json",
                    ],
                );
            };
            let git = p.git_cli();
            let env = PublicationEnv {
                git: &CommitsAfter {
                    git: &git,
                    after: &after,
                },
                workspace: None,
                run_end: RunEndSource::Fixed(None),
            };
            publish_memory(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                &env,
                NOW + 1,
            )
            .expect("published");
            let upstream = p
                .upstream_file(".engram/manifest.json")
                .expect("a manifest upstream");
            assert!(
                !upstream.contains("99999999"),
                "nothing_new {nothing_new}: the other commit was pushed: {upstream}"
            );
            assert_eq!(
                p.git(&repo, &["log", "-1", "--format=%s"]),
                "someone else",
                "it stays local"
            );
        }
    }

    /// Another branch checked out between Publish's commit step and its push
    /// never redirects the push (#298): the confirmed commit goes to the
    /// remote ref of the branch it was built on, and the other branch's
    /// upstream is left alone.
    #[test]
    fn a_branch_switch_before_the_push_never_redirects_it() {
        let p = Published::new("switch-before-push");
        let repo = p.device.repo();
        p.git(&repo, &["branch", "other"]);
        p.git(&repo, &["push", "-q", "-u", "origin", "other"]);
        let other_before = p.git(&repo, &["rev-parse", "other"]);
        p.device.modes(&["export-id=0123abcd"]);
        let after = || {
            p.git(&repo, &["checkout", "-q", "other"]);
        };
        let git = p.git_cli();
        let env = PublicationEnv {
            git: &CommitsAfter {
                git: &git,
                after: &after,
            },
            workspace: None,
            run_end: RunEndSource::Fixed(None),
        };
        publish_memory(
            &p.device.setup,
            &p.device.executables,
            &p.device.factory(),
            &env,
            NOW,
        )
        .expect("published");
        let bare = p.root().join("bare.git");
        assert_eq!(
            p.git(&bare, &["rev-parse", "other"]),
            other_before,
            "the other branch's upstream is untouched"
        );
        assert!(
            p.upstream_file(".engram/manifest.json")
                .is_some_and(|manifest| manifest.contains("0123abcd")),
            "the memory reached the branch it was built on"
        );
    }

    #[test]
    fn every_refusal_runs_nothing_and_records_nothing() {
        // Unconfigured, then configured without an approved binary.
        let bare = Device::new("refuse-unconfigured");
        let env_git = Published::new("refuse-git");
        let git = env_git.git_cli();
        let env = PublicationEnv {
            git: &git,
            workspace: None,
            run_end: RunEndSource::Fixed(None),
        };
        let refuse = |device: &Device| {
            publish_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                &env,
                NOW,
            )
            .expect_err("refused")
            .code
        };
        assert_eq!(refuse(&bare), ShellErrorCode::MemoryRepositoryInvalid);
        bare.configure();
        assert_eq!(refuse(&bare), ShellErrorCode::MemoryNotEngram);
        assert_eq!(bare.runs(), 0);
        assert!(!bare.root().join("memory-ledger.jsonl").exists());

        // D7: a conflicted manifest.
        let p = Published::new("refuse-conflict");
        let repo = p.device.repo();
        std::fs::create_dir_all(repo.join(".engram")).expect(".engram");
        std::fs::write(
            repo.join(".engram").join("manifest.json"),
            "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n",
        )
        .expect("manifest");
        let before = p.git(&repo, &["rev-parse", "HEAD"]);
        let runs = p.device.exports();
        assert_eq!(
            p.publish(None, None, NOW).expect_err("refused"),
            ShellErrorCode::MemoryConflicted
        );
        assert_eq!(p.device.exports(), runs, "nothing was exported");
        assert_eq!(
            p.git(&repo, &["rev-parse", "HEAD"]),
            before,
            "nothing committed"
        );
        assert_eq!(
            p.upstream_file(".engram/manifest.json"),
            None,
            "nothing pushed"
        );
        assert!(p.ledger_lines().is_empty());

        // R10: the memory repository's remote is the workspace's.
        let p = Published::new("refuse-r10");
        let workspace = p.workspace(&p.bare());
        let runs = p.device.exports();
        assert_eq!(
            p.publish(Some(&workspace), None, NOW).expect_err("refused"),
            ShellErrorCode::AuthorityConflict
        );
        assert_eq!(p.device.exports(), runs);
        assert_eq!(p.upstream_file(".engram/manifest.json"), None);
        assert!(p.ledger_lines().is_empty());
        let status = p.status(Some(&workspace), None, NOW);
        assert_eq!(tokens(&status), ("authority-conflict", "public-remote"));
        assert!(
            !status.visibility_unverified,
            "it is a conflict, not a warning"
        );

        // A workspace with another remote only warns.
        let other_ws = Published::new("r10-other");
        let ws = other_ws.workspace("https://example.invalid/product.git");
        assert!(other_ws.publish(Some(&ws), None, NOW).is_ok());
    }

    #[test]
    fn a_refused_push_still_records_the_export_and_reads_publication_pending() {
        let p = Published::new("non-fast-forward");
        p.push_from_other("NOTES.md", "another device\n");
        let bare = p.root().join("bare.git");
        let remote_head = p.git(&bare, &["rev-parse", "main"]);
        assert_eq!(
            p.publish(None, None, NOW).expect_err("refused"),
            ShellErrorCode::MemoryReceiveFirst
        );
        let ledger = p.ledger_lines();
        assert_eq!(ledger.len(), 1, "the export is recorded");
        assert!(ledger[0].contains("created"));
        assert_eq!(p.upstream_file(".engram/manifest.json"), None);
        assert_eq!(
            p.git(&bare, &["rev-parse", "main"]),
            remote_head,
            "the remote is untouched"
        );
        let status = p.status(None, None, NOW + 1);
        assert_eq!(
            tokens(&status),
            ("publication-pending", "export-not-published")
        );
    }

    /// R3-005: when the remote is ahead and the ledger entry could not be
    /// written, the answer must not say the export is recorded here.
    #[test]
    fn a_refused_push_with_an_unwritable_ledger_does_not_claim_the_export_is_recorded() {
        let p = Published::new("receive-first-unrecorded");
        p.push_from_other("NOTES.md", "another device\n");
        // A directory where the ledger's lock file belongs: the ledger
        // opens, and its append fails.
        std::fs::create_dir(p.root().join("memory-ledger.jsonl.lock")).expect("lock blocker");
        let error = p.publish(None, None, NOW).expect_err("the remote is ahead");
        assert_eq!(error, ShellErrorCode::MemoryReceiveFirstUnrecorded);
        assert!(p.ledger_lines().is_empty(), "nothing was recorded");
        let sentence = super::receive_first_unrecorded().message;
        assert!(sentence.contains("could not record"), "{sentence}");
        assert!(!sentence.contains("is recorded"), "{sentence}");
    }

    /// The other device's published manifest, as Receive pulls it.
    const RECEIVED_MANIFEST: &str = "{\"version\":1,\"chunks\":[{\"id\":\"e5f6a7b8\"}]}\n";

    impl Published {
        fn receive(
            &self,
            workspace: Option<&Path>,
            now: u64,
        ) -> Result<MemoryStatusDto, ShellErrorCode> {
            let git = self.git_cli();
            let env = PublicationEnv {
                git: &git,
                workspace,
                run_end: RunEndSource::Fixed(None),
            };
            receive_memory(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                &env,
                now,
            )
            .map_err(|error| error.code)
        }

        /// The argv of every `engram sync --import` the fake ran, with the
        /// directory it ran in.
        fn imports(&self) -> Vec<(Vec<String>, PathBuf)> {
            std::fs::read_to_string(self.root().join("data").join("fake").join("calls.jsonl"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|call| call["argv"][1] == "--import")
                .map(|call| {
                    let argv = serde_json::from_value(call["argv"].clone()).expect("argv");
                    let cwd = PathBuf::from(call["cwd"].as_str().expect("cwd"));
                    (argv, cwd)
                })
                .collect()
        }

        fn ledger_entries(&self) -> Vec<serde_json::Value> {
            self.ledger_lines()
                .iter()
                .map(|line| serde_json::from_str(line).expect("a ledger line"))
                .collect()
        }

        fn head_of(&self, dir: &Path) -> String {
            self.git(dir, &["rev-parse", "HEAD"])
        }

        fn upstream_head(&self) -> String {
            self.git(&self.root().join("bare.git"), &["rev-parse", "main"])
        }
    }

    /// RSP-001 Receive: the user's click fetches the memory repository,
    /// fast-forwards it, imports with the approved Engram (`sync --import
    /// --project <p>` in the repository), records one R12 entry and answers
    /// a fresh status with nothing pending import. A receive is never
    /// publish evidence.
    #[test]
    fn receiving_pulls_imports_records_and_reads_the_status() {
        let p = Published::new("receive-happy");
        p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
        p.device
            .modes(&["import-count=1", "counts=0,1,1", "import-clears-pending"]);
        let repo = p.device.repo();

        let status = p.receive(None, NOW).expect("received");

        assert_eq!(p.head_of(&repo), p.upstream_head(), "fast-forwarded");
        assert_eq!(
            std::fs::read_to_string(repo.join(".engram/manifest.json")).expect("pulled"),
            RECEIVED_MANIFEST
        );
        let imports = p.imports();
        assert_eq!(imports.len(), 1, "one import");
        assert_eq!(imports[0].0, ["sync", "--import", "--project", "omnifrons"]);
        assert_eq!(
            std::fs::canonicalize(&imports[0].1).expect("cwd"),
            std::fs::canonicalize(&repo).expect("repo"),
            "run in the memory repository"
        );
        let ledger = p.ledger_entries();
        assert_eq!(ledger.len(), 1, "{ledger:?}");
        assert_eq!(ledger[0]["outcome"], "imported");
        assert_eq!(
            ledger[0]["command"],
            serde_json::json!(["engram", "sync", "--import", "--project", "omnifrons"])
        );
        assert_eq!(ledger[0]["watermarkBefore"], serde_json::Value::Null);
        assert_eq!(ledger[0]["watermarkAfter"], "e5f6a7b8");
        assert_eq!(ledger[0]["atUnixSecs"], NOW);
        assert_eq!(
            status.counts.as_ref().map(|counts| counts.pending_import),
            Some(0)
        );
        assert_eq!(status.last_published_at, None, "a receive is no publish");
    }

    /// Nothing to import is a success with its own ledger entry, and nothing
    /// moves.
    #[test]
    fn nothing_to_receive_is_a_success_with_its_own_ledger_entry() {
        let p = Published::new("receive-nothing");
        let repo = p.device.repo();
        let head = p.head_of(&repo);
        let status = p.receive(None, NOW).expect("nothing to import is no error");
        assert_eq!(p.head_of(&repo), head);
        assert_eq!(p.imports().len(), 1, "Engram was asked");
        let ledger = p.ledger_entries();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0]["outcome"], "nothing-to-import");
        assert_eq!(status.last_published_at, None);
    }

    /// An import that leaves chunks pending (a chunk file missing from the
    /// repository: Engram still answers success) is incomplete, recorded as
    /// failed, never a success; the pull stays, and receiving again once the
    /// chunks import completes it.
    #[test]
    fn chunks_left_pending_make_the_receive_incomplete_until_a_later_one() {
        let p = Published::new("receive-incomplete");
        p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
        p.device.modes(&["import-count=1", "counts=0,1,1"]);
        let repo = p.device.repo();

        assert_eq!(
            p.receive(None, NOW),
            Err(ShellErrorCode::MemoryImportIncomplete)
        );
        assert_eq!(p.head_of(&repo), p.upstream_head(), "the pull stays");
        let ledger = p.ledger_entries();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0]["outcome"], "failed");
        assert_eq!(ledger[0]["watermarkAfter"], "e5f6a7b8");

        p.device
            .modes(&["import-count=1", "counts=0,1,1", "import-clears-pending"]);
        p.receive(None, NOW + 1)
            .expect("received on the second try");
        let ledger = p.ledger_entries();
        assert_eq!(ledger.len(), 2);
        assert_eq!(ledger[1]["outcome"], "imported");
        assert_eq!(ledger[1]["watermarkBefore"], "e5f6a7b8");
    }

    /// A failed import and an undocumented answer are each
    /// `memory-import-failed` and a failed ledger entry. (An import cut off
    /// at its deadline is VP-S17's import row.)
    #[test]
    fn a_failed_import_is_reported_and_recorded() {
        for mode in ["import-fail", "import-garbage"] {
            let p = Published::new("receive-failed");
            p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
            p.device.modes(&[mode, "counts=0,1,1"]);
            assert_eq!(
                p.receive(None, NOW),
                Err(ShellErrorCode::MemoryImportFailed),
                "{mode}"
            );
            let ledger = p.ledger_entries();
            assert_eq!(ledger.len(), 1, "{mode}");
            assert_eq!(ledger[0]["outcome"], "failed", "{mode}");
        }
    }

    /// A memory repository that diverged from its remote, or whose local
    /// changes the pull would overwrite, is refused with the Receive codes
    /// (#memory-receive T2's mapping): nothing moves, nothing is imported
    /// and nothing is recorded.
    #[test]
    fn a_diverged_or_changed_repository_is_refused_before_any_import() {
        let p = Published::new("receive-diverged");
        p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
        let repo = p.device.repo();
        std::fs::write(repo.join("local.txt"), "local\n").expect("local file");
        p.git(&repo, &["add", "local.txt"]);
        p.git(&repo, &["commit", "-q", "-m", "local"]);
        let local = p.head_of(&repo);
        assert_eq!(p.receive(None, NOW), Err(ShellErrorCode::MemoryDiverged));
        assert_eq!(p.head_of(&repo), local);
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());

        let p = Published::new("receive-local-changes");
        p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
        let repo = p.device.repo();
        std::fs::create_dir_all(repo.join(".engram")).expect(".engram");
        std::fs::write(
            repo.join(".engram/manifest.json"),
            "{\"version\":1,\"chunks\":[]}\n",
        )
        .expect("local manifest");
        let head = p.head_of(&repo);
        assert_eq!(
            p.receive(None, NOW),
            Err(ShellErrorCode::MemoryLocalChanges)
        );
        assert_eq!(p.head_of(&repo), head);
        assert_eq!(
            std::fs::read_to_string(repo.join(".engram/manifest.json")).expect("kept"),
            "{\"version\":1,\"chunks\":[]}\n",
            "the local change is kept"
        );
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());
    }

    /// The refusals run before anything moves or is imported: an Engram
    /// outside the supported range, a conflicted manifest (D7, before the
    /// pull and in the pulled one), a branch with no upstream, and the
    /// workspace's own repository (R10).
    #[test]
    fn receiving_refuses_before_anything_is_imported() {
        let refused = |p: &Published, expected: ShellErrorCode, label: &str| {
            let repo = p.device.repo();
            let head = p.head_of(&repo);
            assert_eq!(p.receive(None, NOW), Err(expected), "{label}");
            assert_eq!(p.head_of(&repo), head, "{label}: nothing moved");
            assert!(p.imports().is_empty(), "{label}: nothing imported");
            assert!(p.ledger_lines().is_empty(), "{label}: nothing recorded");
        };
        for mode in ["version=3.8.0", "version-garbage"] {
            let p = Published::new("receive-version");
            p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
            p.device.modes(&[mode, "import-count=1"]);
            refused(&p, ShellErrorCode::MemoryEngramUnsupported, mode);
        }

        let p = Published::new("receive-conflicted");
        p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
        let repo = p.device.repo();
        std::fs::create_dir_all(repo.join(".engram")).expect(".engram");
        std::fs::write(
            repo.join(".engram/manifest.json"),
            "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n",
        )
        .expect("conflicted manifest");
        let tracking = p.git(&repo, &["rev-parse", "refs/remotes/origin/main"]);
        refused(
            &p,
            ShellErrorCode::MemoryConflicted,
            "a conflicted manifest",
        );
        assert_eq!(
            p.git(&repo, &["rev-parse", "refs/remotes/origin/main"]),
            tracking,
            "nothing was fetched"
        );

        let p = Published::new("receive-pulled-conflict");
        p.push_from_other(
            ".engram/manifest.json",
            "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> other\n",
        );
        let repo = p.device.repo();
        assert_eq!(p.receive(None, NOW), Err(ShellErrorCode::MemoryConflicted));
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());
        assert_eq!(
            p.head_of(&repo),
            p.upstream_head(),
            "the pull is a fast-forward"
        );

        let p = Published::new("receive-no-upstream");
        p.git(&p.device.repo(), &["branch", "--unset-upstream"]);
        refused(&p, ShellErrorCode::MemoryNoUpstream, "no upstream");

        let p = Published::new("receive-r10");
        let workspace = p.workspace(&p.bare());
        let repo = p.device.repo();
        let head = p.head_of(&repo);
        assert_eq!(
            p.receive(Some(&workspace), NOW),
            Err(ShellErrorCode::AuthorityConflict)
        );
        assert_eq!(p.head_of(&repo), head);
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());
    }

    /// Receive takes the one Publish slot: it never overlaps a publish or a
    /// status fetch.
    #[test]
    fn a_receive_waits_for_the_publish_slot() {
        let p = Published::new("receive-serialized");
        let runs = p.device.runs();
        let slot = p.device.setup.publish_slot();
        std::thread::scope(|scope| {
            let receiving = scope.spawn(|| p.receive(None, NOW));
            // A receive that ignored the slot would have reached Engram by now.
            std::thread::sleep(Duration::from_millis(1500));
            assert_eq!(p.device.runs(), runs, "the receive waits for the slot");
            drop(slot);
            assert!(receiving.join().expect("joined").is_ok());
        });
        assert_eq!(p.imports().len(), 1, "it ran once the slot was free");
    }

    /// A [`MemoryRepoPort`] over Git that runs `before_pull` first in
    /// `fast_forward`: where a test acts between a receive's fetch and its
    /// pull, after its ledger was opened.
    struct PullHook<'a> {
        git: &'a GitCli,
        before_pull: &'a dyn Fn(),
    }

    impl MemoryRepoPort for PullHook<'_> {
        fn commit_engram_confirmed(
            &self,
            repository: &Path,
            confirm: &dyn Fn(Option<&[u8]>) -> bool,
        ) -> Result<ConfirmedCommit, MemoryRepoError> {
            self.git.commit_engram_confirmed(repository, confirm)
        }

        fn push_current(&self, repository: &Path) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_current(repository)
        }

        fn push_confirmed(
            &self,
            repository: &Path,
            commit: &str,
            target: &PushTarget,
        ) -> Result<PushOutcome, MemoryRepoError> {
            self.git.push_confirmed(repository, commit, target)
        }

        fn fetch_upstream(&self, repository: &Path) -> Result<RepoFetch, MemoryRepoError> {
            self.git.fetch_upstream(repository)
        }

        fn fast_forward(
            &self,
            repository: &Path,
            commit: &str,
        ) -> Result<FastForward, MemoryRepoError> {
            (self.before_pull)();
            self.git.fast_forward(repository, commit)
        }

        fn manifest_at_upstream(
            &self,
            repository: &Path,
        ) -> Result<UpstreamManifest, MemoryRepoError> {
            self.git.manifest_at_upstream(repository)
        }

        fn remotes(&self, repository: &Path) -> Result<Vec<RepoRemote>, MemoryRepoError> {
            self.git.remotes(repository)
        }
    }

    impl Published {
        /// [`Self::receive`] through `git`, with Engram's deadline at
        /// `deadline` (an import gets six).
        fn receive_through(
            &self,
            git: &dyn MemoryRepoPort,
            deadline: Duration,
            now: u64,
        ) -> Result<MemoryStatusDto, ShellErrorCode> {
            let root = self.root();
            let factory = move |binary, approved| {
                let env = [
                    ("HOME", root.join("home").into_os_string()),
                    ("ENGRAM_DATA_DIR", root.join("data").into_os_string()),
                    ("PATH", OsString::from("/usr/bin")),
                ];
                EngramCli::with_environment_and_deadline(
                    binary,
                    approved,
                    deadline,
                    env.into_iter().map(|(k, v)| (OsString::from(k), v)),
                )
            };
            let env = PublicationEnv {
                git,
                workspace: None,
                run_end: RunEndSource::Fixed(None),
            };
            receive_memory(
                &self.device.setup,
                &self.device.executables,
                &factory,
                &env,
                now,
            )
            .map_err(|error| error.code)
        }

        /// The other device published; this one has not received yet.
        fn awaiting_receive(label: &str) -> Self {
            let p = Self::new(label);
            p.push_from_other(".engram/manifest.json", RECEIVED_MANIFEST);
            p
        }

        /// Receive with an import that completes, and check it did.
        fn completes(&self, now: u64) {
            self.device
                .modes(&["import-count=1", "counts=0,1,1", "import-clears-pending"]);
            let status = self.receive(None, now).expect("the next receive completes");
            assert_eq!(self.head_of(&self.device.repo()), self.upstream_head());
            assert_eq!(
                status.counts.as_ref().map(|counts| counts.pending_import),
                Some(0)
            );
            let ledger = self.ledger_entries();
            assert_eq!(ledger.last().expect("recorded")["outcome"], "imported");
        }
    }

    /// VP-S17, import row: a receive cut off at its fetch (the network
    /// lost) changes nothing, records nothing, and the next one completes.
    #[test]
    fn vp_s17_a_receive_cut_off_at_the_fetch_changes_nothing() {
        let p = Published::awaiting_receive("vp-s17-fetch");
        let repo = p.device.repo();
        let head = p.head_of(&repo);
        p.device.modes(&["import-count=1", "counts=0,1,1"]);
        p.git(
            &repo,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/omnifrons/remote.git",
            ],
        );
        assert_eq!(p.receive(None, NOW), Err(ShellErrorCode::MemoryOffline));
        assert_eq!(p.head_of(&repo), head);
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());

        p.git(&repo, &["remote", "set-url", "origin", &p.bare()]);
        p.completes(NOW + 1);
    }

    /// VP-S17, import row: a receive stopped after its fetch, or after its
    /// pull, leaves the memory `stale` (chunks pending import), never
    /// `current`, and the next receive completes it.
    #[test]
    fn vp_s17_a_receive_stopped_after_its_fetch_or_its_pull_reads_stale() {
        for (label, stopped_after) in [
            ("vp-s17-fetched", ["fetch", "-q", "origin"]),
            ("vp-s17-pulled", ["pull", "--ff-only", "-q"]),
        ] {
            let p = Published::awaiting_receive(label);
            let repo = p.device.repo();
            p.device.modes(&["counts=0,1,1"]);
            p.git(&repo, &stopped_after);
            let status = p.status(None, None, NOW);
            assert_eq!(status.state, "stale", "{label}: {status:?}");
            assert!(p.imports().is_empty(), "{label}");
            p.completes(NOW + 1);
        }
    }

    /// VP-S17, import row: an import cut off at its deadline (killed, or
    /// hung) is `memory-import-failed` and a failed entry; the pull stays,
    /// the memory reads `stale`, and the next receive completes it.
    #[test]
    fn vp_s17_an_import_cut_off_at_its_deadline_is_failed_and_stale() {
        let p = Published::awaiting_receive("vp-s17-import");
        let repo = p.device.repo();
        p.device.modes(&["import-hang", "counts=0,1,1"]);
        let git = p.git_cli();
        let started = std::time::Instant::now();
        assert_eq!(
            p.receive_through(&git, Duration::from_millis(300), NOW),
            Err(ShellErrorCode::MemoryImportFailed)
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "cut off, not waited out"
        );
        assert_eq!(p.head_of(&repo), p.upstream_head(), "the pull stays");
        assert_eq!(p.ledger_entries()[0]["outcome"], "failed");
        assert_eq!(p.status(None, None, NOW + 1).state, "stale");
        p.completes(NOW + 2);
    }

    /// VP-S17, import row: an import whose status read fails afterwards is
    /// not confirmed, so it is `memory-import-incomplete` and a failed
    /// entry, never a success; the next receive completes it.
    #[test]
    fn vp_s17_an_import_with_no_status_after_it_is_incomplete() {
        let p = Published::awaiting_receive("vp-s17-status");
        p.device
            .modes(&["import-count=1", "counts=0,1,1", "status-fail-after-import"]);
        assert_eq!(
            p.receive(None, NOW),
            Err(ShellErrorCode::MemoryImportIncomplete)
        );
        assert_eq!(p.ledger_entries()[0]["outcome"], "failed");
        p.completes(NOW + 1);
    }

    /// VP-S17, import row, R12: a ledger that cannot be opened stops the
    /// receive before anything runs; one lost after the import ran says so
    /// (`memory-ledger-unavailable`, never a plain success), and the memory
    /// it imported reads as imported.
    #[test]
    fn vp_s17_a_receive_that_cannot_record_says_so() {
        let p = Published::awaiting_receive("vp-s17-ledger-before");
        let repo = p.device.repo();
        let head = p.head_of(&repo);
        let ledger = p.root().join("memory-ledger.jsonl");
        std::fs::create_dir(&ledger).expect("a directory in the ledger's place");
        p.device
            .modes(&["import-count=1", "counts=0,1,1", "import-clears-pending"]);
        assert_eq!(
            p.receive(None, NOW),
            Err(ShellErrorCode::MemoryLedgerUnavailable)
        );
        assert_eq!(p.head_of(&repo), head, "nothing pulled");
        assert!(p.imports().is_empty(), "nothing imported");

        let p = Published::awaiting_receive("vp-s17-ledger-after");
        let ledger = p.root().join("memory-ledger.jsonl");
        p.device
            .modes(&["import-count=1", "counts=0,1,1", "import-clears-pending"]);
        let git = p.git_cli();
        let lose_the_ledger = || {
            std::fs::remove_file(&ledger).expect("the opened ledger");
            std::fs::create_dir(&ledger).expect("a directory in its place");
        };
        let hooked = PullHook {
            git: &git,
            before_pull: &lose_the_ledger,
        };
        assert_eq!(
            p.receive_through(&hooked, Duration::from_secs(10), NOW),
            Err(ShellErrorCode::MemoryLedgerUnavailable)
        );
        assert_eq!(p.imports().len(), 1, "the import ran");
        let status = p.status(None, None, NOW + 1);
        assert_eq!(
            status.counts.as_ref().map(|counts| counts.pending_import),
            Some(0),
            "{status:?}"
        );
    }

    /// VP-S17, import row: a Git process killed mid-pull leaves its index
    /// lock; the next receive is refused as busy and moves nothing, and
    /// once the lock is gone it completes.
    #[test]
    fn vp_s17_a_pull_killed_with_its_lock_held_is_busy_until_released() {
        let p = Published::awaiting_receive("vp-s17-lock");
        let repo = p.device.repo();
        let head = p.head_of(&repo);
        std::fs::write(repo.join(".git/index.lock"), b"").expect("a stale lock");
        p.device.modes(&["import-count=1", "counts=0,1,1"]);
        assert_eq!(p.receive(None, NOW), Err(ShellErrorCode::MemoryRepoBusy));
        assert_eq!(p.head_of(&repo), head);
        assert!(p.imports().is_empty() && p.ledger_lines().is_empty());
        std::fs::remove_file(repo.join(".git/index.lock")).expect("lock released");
        p.completes(NOW + 1);
    }

    /// A pull cut off at its deadline says the repository may need
    /// attention, never that nothing changed (#306).
    #[test]
    fn a_cut_off_pull_says_the_repository_may_need_attention() {
        let error = super::repo_error(MemoryRepoError::PullInterrupted(
            omnifrons_app::memory_repo::PullInterruptedCause::CutOff,
        ));
        assert_eq!(error.code, ShellErrorCode::MemoryPullInterrupted);
        assert!(error.message.contains("git"), "{}", error.message);
        assert!(!error.message.contains("nothing was"), "{}", error.message);
    }

    /// Every cause of an interrupted pull maps to the same wire code and
    /// message: the cause is kept for diagnostics, never sent.
    #[test]
    fn every_pull_interrupted_cause_maps_to_one_code() {
        use omnifrons_app::memory_repo::PullInterruptedCause as Cause;
        let mut messages = std::collections::HashSet::new();
        for cause in [
            Cause::CutOff,
            Cause::StaleLockKept,
            Cause::HeadUnreadable,
            Cause::BranchMoved,
            Cause::AddedPathsNotComparable,
            Cause::AddedPathNotAFile,
            Cause::ContentMismatch,
            Cause::AddedFileNotRemoved,
            Cause::SwitchNotRun,
            Cause::SwitchFailed,
            Cause::LockSwitchFailed,
            Cause::TakeBackLockHeld,
            Cause::RestoreIncomplete,
        ] {
            let error = super::repo_error(MemoryRepoError::PullInterrupted(cause));
            assert_eq!(
                error.code,
                ShellErrorCode::MemoryPullInterrupted,
                "{cause:?}"
            );
            messages.insert(error.message);
        }
        assert_eq!(messages.len(), 1, "the cause never reaches the message");
    }

    /// A panic in the receive task says nothing about what was done.
    #[test]
    fn a_panicking_receive_task_does_not_say_nothing_happened() {
        let error: crate::ipc::dto::ShellError = tauri::async_runtime::block_on(
            super::run_blocking(super::receive_interrupted(), || -> () {
                panic!("the receive task panics")
            }),
        )
        .expect_err("the task panicked");
        assert_eq!(error.code, ShellErrorCode::MemoryReceiveInterrupted);
        let message = error.message.to_lowercase();
        assert!(message.contains("stopped unexpectedly"), "{message}");
        assert!(!message.contains("nothing was"), "{message}");
    }

    /// A panic in the publish task says nothing about what was done.
    #[test]
    fn a_panicking_publish_task_does_not_say_nothing_happened() {
        let error: crate::ipc::dto::ShellError = tauri::async_runtime::block_on(
            super::run_blocking(super::publish_interrupted(), || -> () {
                panic!("the publish task panics")
            }),
        )
        .expect_err("the task panicked");
        assert_eq!(error.code, ShellErrorCode::MemoryPublishInterrupted);
        let message = error.message.to_lowercase();
        assert!(message.contains("stopped unexpectedly"), "{message}");
        for claim in ["nothing was", "not committed", "not pushed"] {
            assert!(!message.contains(claim), "{message}");
        }
    }

    #[test]
    fn two_publishes_never_overlap() {
        let p = Published::new("serialized");
        let runs = p.device.runs();
        let slot = p.device.setup.publish_slot();
        std::thread::scope(|scope| {
            let publishing = scope.spawn(|| p.publish(None, None, NOW));
            // A publish that ignored the slot would have reached Engram by now.
            std::thread::sleep(Duration::from_millis(3000));
            assert_eq!(p.device.runs(), runs, "the publish waits for the slot");
            drop(slot);
            assert!(publishing.join().expect("joined").is_ok());
        });
        assert!(
            p.device.runs() > runs,
            "the publish ran once the slot was free"
        );
    }

    /// RSP-001 S4f: the status fetch takes the fetch slot a publish also
    /// holds, so it never overlaps an export or a push.
    #[test]
    fn a_status_fetch_holds_the_publish_slot_while_it_runs() {
        let p = Published::new("fetch-slot");
        let read = p.read(false, None, NOW);
        assert_eq!(read.fetches, 1);
        assert!(
            read.slot_held_while_fetching,
            "the fetch ran under the slot"
        );
        assert!(
            p.device.setup.try_fetch_slot().is_some(),
            "the slot is free again"
        );
    }

    /// A status read that finds a publish running does not wait and does not
    /// fetch: it reports what it has, and never `current`.
    #[test]
    fn a_status_during_a_publish_does_not_fetch_and_does_not_wait() {
        let p = Published::new("status-during-publish");
        p.publish(None, None, NOW).expect("published");
        assert_eq!(p.read(false, None, NOW + 1).status.state, "current");
        // This thread holds the publish slot for the whole read, so a read
        // that waited for it would never return.
        let slot = p.device.setup.publish_slot();
        let read = p.read(false, None, NOW + 2);
        drop(slot);
        assert_eq!(read.fetches, 0, "no fetch while a publish runs");
        assert_ne!(read.status.state, "current", "no fetch proves nothing");
        assert_eq!(
            tokens(&read.status),
            ("uncertain", "export-unproven"),
            "the evidence it has"
        );
        assert!(
            read.status.last_published_at.is_some(),
            "the ledger is read"
        );
        // Once the publish is over, the read fetches and proves again.
        let after = p.read(false, None, NOW + 3);
        assert_eq!((after.fetches, after.status.state), (1, "current"));
    }

    /// Block until `count` status reads wait for another one's fetch: the
    /// order the overlap tests need, observed rather than slept for. A
    /// minute without it means the read never waited, a failure.
    fn until_waiting(setup: &MemorySetup, count: usize) {
        let started = std::time::Instant::now();
        while setup.waiting_status_reads() != count {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no status read waited"
            );
            std::thread::yield_now();
        }
    }

    /// Two status reads that overlap, with no publish anywhere, are both
    /// ordinary reads (R4-001): the second waits for the first and reports
    /// the fetched continuity, never `export-unproven`. The first is let go
    /// only once the second is seen waiting, so no time slack orders them.
    #[test]
    fn two_overlapping_status_reads_both_report_the_fetched_continuity() {
        let p = Published::new("overlap");
        p.publish(None, None, NOW).expect("published");
        let (inside_tx, inside_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let p = &p;
        std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                p.read_gated(
                    false,
                    None,
                    NOW + 1,
                    Duration::ZERO,
                    Some(&|| {
                        let _ = inside_tx.send(());
                        let _ = release_rx.recv();
                    }),
                )
            });
            // The second read starts once the first holds the fetch slot
            // and is inside its fetch.
            inside_rx
                .recv()
                .expect("the first read is inside its fetch");
            let second = scope.spawn(move || p.read(false, None, NOW + 1));
            until_waiting(&p.device.setup, 1);
            release_tx.send(()).expect("release the first read");
            let second = second.join().expect("the second read");
            let first = first.join().expect("the first read");
            assert_eq!(first.status.state, "current", "{:?}", first.status);
            assert_eq!(second.status.state, "current", "{:?}", second.status);
            assert_eq!(second.fetches, 0, "it reused the fetch it waited for");
            assert_eq!(p.device.setup.waiting_status_reads(), 0);
        });
    }

    /// A read that waited for another one reuses only a fetch kept while
    /// it waited (#287): when the read it waited for reused an older fetch
    /// and kept none, it fetches for itself instead of reporting that older
    /// fetch.
    #[test]
    fn a_read_that_waited_for_one_that_kept_no_fetch_fetches_for_itself() {
        let p = Published::new("waited-no-fetch");
        p.publish(None, None, NOW).expect("published");
        assert_eq!(p.read(false, None, NOW + 1).fetches, 1, "a fetch is kept");
        let (inside_tx, inside_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let p = &p;
        std::thread::scope(|scope| {
            // A run-end read, which reuses the kept fetch, holds the slot.
            let run_end = scope.spawn(move || {
                p.read_holding(true, NOW + 5, &|| {
                    let _ = inside_tx.send(());
                    let _ = release_rx.recv();
                })
            });
            inside_rx.recv().expect("the run-end read holds the slot");
            let refresh = scope.spawn(move || p.read(false, None, NOW + 5));
            until_waiting(&p.device.setup, 1);
            release_tx.send(()).expect("release the run-end read");
            let run_end = run_end.join().expect("the run-end read");
            let refresh = refresh.join().expect("the refresh");
            assert_eq!(run_end.fetches, 0, "the run-end read reused the kept fetch");
            assert_eq!(refresh.fetches, 1, "the refresh fetched for itself");
            assert_eq!(refresh.status.state, "current", "{:?}", refresh.status);
        });
    }

    /// A read waiting for another one's fetch waits longer than that read
    /// can take with every call at its deadline (#287): it reports the
    /// fetch it waited for, and never gives up just before it ends. The
    /// budget: two Engram calls, one network call and eight local Git calls
    /// (the remotes of both repositories and the upstream manifest).
    #[test]
    fn the_wait_for_another_read_outlasts_every_deadline_of_that_read() {
        let git = GitCliOptions::default();
        let holder = omnifrons_adapters::engram_cli::DEADLINE * 2
            + git.network_timeout
            + git.local_timeout * 8;
        let wait = crate::ipc::memory::FETCH_WAIT_SECS;
        assert!(
            Duration::from_secs(wait) > holder,
            "{wait} s against {holder:?}"
        );
    }

    /// A fetch that started before a publish cannot end after the push (R3-004):
    /// every evidence read fetches under the slot a publish holds, so the
    /// publish waits for the fetch in flight, and what is kept afterwards is
    /// the publish's own read.
    #[test]
    fn a_publish_waits_for_a_fetch_in_flight_and_its_own_read_is_kept() {
        let p = Published::new("fetch-across-publish");
        let (captured_tx, captured_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let p = &p;
        std::thread::scope(|scope| {
            let slow = scope.spawn(move || {
                let git = p.git_cli();
                let counting = CountingRepo {
                    git: &git,
                    setup: &p.device.setup,
                    fetches: std::cell::Cell::new(0),
                    slot_held_while_fetching: std::cell::Cell::new(true),
                    delay: Duration::ZERO,
                    in_fetch: Some(&|| {
                        // The fetch has answered and holds the slot.
                        let _ = captured_tx.send(());
                        let _ = release_rx.recv();
                    }),
                    in_remotes: None,
                };
                let env = PublicationEnv {
                    git: &counting,
                    workspace: None,
                    run_end: RunEndSource::Fixed(None),
                };
                observe_publication(
                    &p.device.setup,
                    &p.device.executables,
                    &p.device.factory(),
                    &env,
                    NOW,
                )
                .expect("observed")
            });
            captured_rx
                .recv()
                .expect("the observation is inside its fetch");
            let publishing = scope.spawn(move || {
                let status = p.publish(None, None, NOW + 1).expect("published");
                let _ = done_tx.send(());
                status
            });
            assert!(
                done_rx.recv_timeout(Duration::from_millis(1500)).is_err(),
                "the publish does not run across a fetch in flight"
            );
            release_tx.send(()).expect("release the observation");
            slow.join().expect("the slow observation");
            let status = publishing.join().expect("the publish");
            assert_eq!(status.state, "current");
            let generation = p.device.setup.generation();
            assert!(
                p.device
                    .setup
                    .recent_fetch(generation, NOW + 2, 1000)
                    .is_some(),
                "the publish's own read is kept"
            );
        });
    }

    /// An agent run that ends while a publish is still running (here: during
    /// the closing fetch, after the export) is in the closing evidence: the
    /// publish answers `publication-pending`, never `current` (S5). The
    /// evidence reads the live clock when it is gathered.
    #[test]
    fn a_run_end_during_the_publish_makes_it_publication_pending() {
        let p = Published::new("run-end-during-publish");
        let clock = super::RunEndClock::default();
        let git = p.git_cli();
        let record = || clock.record(NOW);
        let counting = CountingRepo {
            git: &git,
            setup: &p.device.setup,
            fetches: std::cell::Cell::new(0),
            slot_held_while_fetching: std::cell::Cell::new(true),
            delay: Duration::ZERO,
            in_fetch: Some(&record),
            in_remotes: None,
        };
        let env = PublicationEnv {
            git: &counting,
            workspace: None,
            run_end: RunEndSource::Live(&clock),
        };
        let status = publish_memory(
            &p.device.setup,
            &p.device.executables,
            &p.device.factory(),
            &env,
            NOW,
        )
        .expect("published");
        assert_eq!(clock.last(), Some(NOW), "the run end was recorded");
        assert_eq!(status.state, "publication-pending", "{status:?}");
    }

    /// The run-end read reuses a fetch made inside the window; the
    /// section's open and refresh always fetch.
    #[test]
    fn run_end_reads_inside_the_window_fetch_once_and_a_refresh_always_fetches() {
        let p = Published::new("fetch-window");
        assert_eq!(p.read(true, None, NOW).fetches, 1, "the first read fetches");
        assert_eq!(
            p.read(true, None, NOW + FETCH_REUSE_SECS).fetches,
            0,
            "the second run end, at the edge of the window, reuses it"
        );
        assert_eq!(
            p.read(true, None, NOW + FETCH_REUSE_SECS + 1).fetches,
            1,
            "past the window it fetches again"
        );
        assert_eq!(p.read(false, None, NOW + FETCH_REUSE_SECS + 2).fetches, 1);
        assert_eq!(
            p.read(false, None, NOW + FETCH_REUSE_SECS + 2).fetches,
            1,
            "a refresh fetches even when one was just made"
        );
        assert_eq!(
            p.read(true, None, NOW + FETCH_REUSE_SECS + 3).fetches,
            0,
            "and its fetch is the one a run end reuses"
        );
    }

    /// A reused fetch is still read against the run end: it moves `current`
    /// to `publication-pending` with no new fetch.
    #[test]
    fn a_reused_fetch_still_sees_the_run_that_ended() {
        let p = Published::new("fetch-reuse-run-end");
        p.publish(None, None, NOW).expect("published");
        let before = p.read(true, None, NOW + 1);
        assert_eq!(before.status.state, "current");
        let after = p.read(true, Some(NOW + 2), NOW + 3);
        assert_eq!(after.fetches, 0, "reused");
        assert_eq!(after.status.state, "publication-pending");
    }

    /// A publish drops the fetch it made no longer true: a read after it
    /// proves against the pushed head, not against an earlier fetch.
    #[test]
    fn a_publish_drops_an_earlier_fetch() {
        let p = Published::new("fetch-after-publish");
        let first = p.read(true, None, NOW);
        assert_eq!(first.fetches, 1);
        assert_ne!(first.status.state, "current");
        p.publish(None, None, NOW + 1).expect("published");
        let after = p.read(true, None, NOW + 2);
        assert_eq!(after.status.state, "current", "{:?}", after.status);
    }

    #[test]
    fn a_run_end_after_the_publish_makes_current_pending() {
        let p = Published::new("run-end");
        p.publish(None, None, NOW).expect("published");
        assert_eq!(p.status(None, Some(NOW - 1), NOW + 5).state, "current");
        assert_eq!(
            tokens(&p.status(None, Some(NOW), NOW + 5)),
            ("publication-pending", "export-not-published"),
            "a run ending in the publish second cannot be proven earlier"
        );
        assert_eq!(
            tokens(&p.status(None, Some(NOW + 1), NOW + 5)),
            ("publication-pending", "export-not-published")
        );
        assert_eq!(
            p.status(None, None, NOW + 24 * 3600 + 1).state,
            "publication-pending",
            "24 hours is the other limit"
        );
    }

    #[test]
    fn a_memory_repository_without_an_upstream_proves_nothing() {
        let p = Published::new("no-upstream");
        p.publish(None, None, NOW).expect("published");
        p.git(&p.device.repo(), &["branch", "--unset-upstream"]);
        assert_eq!(
            tokens(&p.status(None, None, NOW + 1)),
            ("uncertain", "export-unproven")
        );
        p.device.modes(&["nothing-new"]);
        assert_eq!(
            p.publish(None, None, NOW + 2).expect_err("refused"),
            ShellErrorCode::MemoryNoUpstream
        );
    }

    #[test]
    fn an_unreachable_upstream_reads_offline() {
        let p = Published::new("offline");
        p.publish(None, None, NOW).expect("published");
        p.git(
            &p.device.repo(),
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/omnifrons/remote.git",
            ],
        );
        assert_eq!(
            tokens(&p.status(None, None, NOW + 1)),
            ("offline", "remote-unreachable")
        );
    }

    #[test]
    fn an_upstream_chunk_missing_locally_reads_stale() {
        let p = Published::new("stale-upstream");
        p.publish(None, None, NOW).expect("published");
        p.push_from_other(
            ".engram/manifest.json",
            r#"{"version":1,"chunks":[{"id":"a1b2c3d4"},{"id":"deadbeef"}]}"#,
        );
        assert_eq!(
            tokens(&p.status(None, None, NOW + 1)),
            ("stale", "pending-import")
        );
    }

    #[test]
    fn every_git_failure_maps_to_a_closed_code_without_a_path_or_url() {
        use omnifrons_app::memory_repo::MemoryRepoError as E;
        let all = [
            (E::Unavailable, ShellErrorCode::MemoryRepoUnusable),
            (E::NotARepository, ShellErrorCode::MemoryRepoUnusable),
            (E::NoIdentity, ShellErrorCode::MemoryNoIdentity),
            (E::EngramIgnored, ShellErrorCode::MemoryEngramIgnored),
            (E::Busy, ShellErrorCode::MemoryRepoBusy),
            (E::NoUpstream, ShellErrorCode::MemoryNoUpstream),
            (E::Offline, ShellErrorCode::MemoryOffline),
            (E::AuthenticationFailed, ShellErrorCode::MemoryAuthFailed),
            (E::NonFastForward, ShellErrorCode::MemoryReceiveFirst),
            (E::Rejected, ShellErrorCode::MemoryPushRejected),
            (E::ManifestTooLarge, ShellErrorCode::MemoryRepoUnusable),
            (E::Unreadable, ShellErrorCode::MemoryRepoUnusable),
            (E::PullFailed, ShellErrorCode::MemoryPullFailed),
        ];
        for (error, code) in all {
            let shell = super::repo_error(error);
            assert_eq!(shell.code, code);
            assert!(
                !shell.message.contains(['/', '\\']) && !shell.message.contains("://"),
                "{}",
                shell.message
            );
        }
        let plain = super::repo_error(E::NonFastForward).message;
        assert!(plain.contains("receive the memory first"));
        assert!(
            super::repo_error(E::NoUpstream)
                .message
                .contains("upstream")
        );
    }

    // ---- Corrections after the independent verifier (A1, A2, A7) ----------

    #[test]
    fn publishing_refuses_an_unsupported_or_unreadable_engram_before_anything_runs() {
        for mode in ["version=3.8.0", "version-garbage"] {
            let p = Published::new("refuse-version");
            let repo = p.device.repo();
            let head = p.git(&repo, &["rev-parse", "HEAD"]);
            p.device.modes(&[mode]);
            let refused = p.publish(None, None, NOW).expect_err("refused");
            assert_eq!(refused, ShellErrorCode::MemoryEngramUnsupported, "{mode}");
            assert_eq!(p.device.exports(), 0, "{mode}: nothing exported");
            assert_eq!(p.git(&repo, &["rev-parse", "HEAD"]), head, "{mode}");
            assert!(!repo.join(".engram").exists(), "{mode}: nothing written");
            assert_eq!(p.upstream_file(".engram/manifest.json"), None, "{mode}");
            assert!(p.ledger_lines().is_empty(), "{mode}: no ledger entry");
        }
        let message = super::publish_refusal_for_version().message;
        assert!(!message.contains(['/', '\\']), "{message}");
    }

    /// Every way to spell the workspace's own repository is refused (R10),
    /// and nothing runs.
    #[test]
    fn a_workspace_remote_spelled_differently_is_still_the_memory_repository() {
        type Spell = fn(&str) -> String;
        let spellings: [(&str, Spell); 3] = [
            ("slash", |bare| format!("{bare}/")),
            ("file-url", |bare| format!("file://{bare}")),
            ("dotdot", |bare| format!("{bare}/../bare.git")),
        ];
        for (label, spell) in spellings {
            let p = Published::new(label);
            let workspace = p.workspace(&spell(&p.bare()));
            assert_eq!(
                p.publish(Some(&workspace), None, NOW).expect_err("refused"),
                ShellErrorCode::AuthorityConflict,
                "{label}"
            );
            assert_eq!(p.device.exports(), 0, "{label}");
            assert_eq!(p.upstream_file(".engram/manifest.json"), None, "{label}");
            assert!(p.ledger_lines().is_empty(), "{label}");
            assert_eq!(
                p.status(Some(&workspace), None, NOW).state,
                "authority-conflict",
                "{label}"
            );
        }
    }

    /// Git resolves a relative remote against the repository that owns it,
    /// not against this process's working directory (R3-006).
    #[test]
    fn a_relative_workspace_remote_is_resolved_against_its_repository() {
        let p = Published::new("r10-relative");
        // `workspace/` and `bare.git` are siblings under the root.
        let workspace = p.workspace("../bare.git");
        assert_eq!(
            p.publish(Some(&workspace), None, NOW).expect_err("refused"),
            ShellErrorCode::AuthorityConflict
        );
        assert_eq!(p.device.exports(), 0);
        assert_eq!(
            p.status(Some(&workspace), None, NOW).state,
            "authority-conflict"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_path_to_the_memory_remote_is_the_same_repository() {
        let p = Published::new("r10-symlink");
        let link = p.root().join("link.git");
        std::os::unix::fs::symlink(p.root().join("bare.git"), &link).expect("symlink");
        let workspace = p.workspace(link.to_str().expect("utf-8"));
        assert_eq!(
            p.publish(Some(&workspace), None, NOW).expect_err("refused"),
            ShellErrorCode::AuthorityConflict
        );
        assert_eq!(p.device.exports(), 0);
    }

    #[test]
    fn network_spellings_of_one_repository_are_the_same_repository() {
        let p = Published::new("r10-network");
        p.git(
            &p.device.repo(),
            &["remote", "set-url", "origin", "git@example.invalid:o/r.git"],
        );
        for url in [
            "https://example.invalid/o/r",
            "https://EXAMPLE.invalid/o/r.git/",
            "ssh://git@example.invalid/o/r",
        ] {
            let workspace = p.root().join("workspace");
            let _ = std::fs::remove_dir_all(&workspace);
            let workspace = p.workspace(url);
            assert_eq!(
                p.publish(Some(&workspace), None, NOW).expect_err("refused"),
                ShellErrorCode::AuthorityConflict,
                "{url}"
            );
            assert_eq!(p.device.exports(), 0, "{url}");
        }
    }

    /// Remotes that cannot be read never skip R10: Publish refuses, and the
    /// status claims no conflict it did not read.
    #[test]
    fn unreadable_workspace_remotes_refuse_publish_and_claim_no_conflict() {
        let p = Published::new("r10-unreadable");
        let workspace = p.workspace("https://example.invalid/product.git");
        std::fs::write(
            workspace.join(".git").join("config"),
            "[remote \"origin\"\n",
        )
        .expect("broken config");
        assert_eq!(
            p.publish(Some(&workspace), None, NOW).expect_err("refused"),
            ShellErrorCode::MemoryRepoUnusable
        );
        assert_eq!(p.device.exports(), 0);
        assert_eq!(p.upstream_file(".engram/manifest.json"), None);
        assert!(p.ledger_lines().is_empty());
        let status = p.status(Some(&workspace), None, NOW);
        assert_ne!(status.state, "authority-conflict");
        assert!(status.visibility_unverified, "it could not be verified");
    }

    /// A workspace that is not a repository shares no remote: Publish runs.
    #[test]
    fn a_workspace_that_is_not_a_repository_does_not_block_publish() {
        let p = Published::new("r10-plain-folder");
        let folder = p.root().join("plain");
        std::fs::create_dir_all(&folder).expect("folder");
        assert!(p.publish(Some(&folder), None, NOW).is_ok());
    }

    /// An unknown fetch failure is never read as "no upstream", which would
    /// quietly downgrade a refused fetch to `export-unproven`.
    #[test]
    fn only_a_genuine_missing_upstream_reads_as_no_upstream() {
        use omnifrons_app::memory_repo::MemoryRepoError as E;
        use omnifrons_domain::memory_sync::FetchOutcome;
        for error in [
            E::Offline,
            E::AuthenticationFailed,
            E::Unavailable,
            E::NotARepository,
            E::Unreadable,
            E::Busy,
            E::NonFastForward,
            E::Rejected,
            E::ManifestTooLarge,
            E::NoIdentity,
            E::EngramIgnored,
        ] {
            assert_eq!(
                super::fetch_error_outcome(error),
                FetchOutcome::Unreachable,
                "{error:?}"
            );
        }
        assert_eq!(
            super::fetch_error_outcome(E::NoUpstream),
            FetchOutcome::NoUpstream
        );
    }

    /// S5's two limits at their edges: a run that ended a second before the
    /// publish does not outdate it, one in the publish second does; 24 hours still prove it,
    /// 24 hours and a second do not.
    #[test]
    fn the_publication_limits_hold_at_their_edges() {
        let p = Published::new("s5-edges");
        p.publish(None, None, NOW).expect("published");
        assert_eq!(p.status(None, Some(NOW - 1), NOW).state, "current");
        assert_eq!(p.status(None, Some(NOW), NOW).state, "publication-pending");
        assert_eq!(
            p.status(None, Some(NOW + 1), NOW + 1).state,
            "publication-pending"
        );
        assert_eq!(p.status(None, None, NOW + 24 * 3600).state, "current");
        assert_eq!(
            p.status(None, None, NOW + 24 * 3600 + 1).state,
            "publication-pending"
        );
    }

    /// Reading the status or the handoff plane never publishes: no export,
    /// no commit, no push, no ledger entry, however often it is read.
    #[test]
    fn reading_the_status_or_the_plane_never_publishes() {
        let p = Published::new("read-only");
        let repo = p.device.repo();
        let head = p.git(&repo, &["rev-parse", "HEAD"]);
        let remote = p.git(&p.root().join("bare.git"), &["rev-parse", "main"]);
        for at in [NOW, NOW + 1] {
            let _ = p.status(None, None, at);
            let _ = p.plane(None, at);
        }
        assert_eq!(p.device.exports(), 0);
        assert_eq!(p.git(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            p.git(&p.root().join("bare.git"), &["rev-parse", "main"]),
            remote
        );
        assert!(!repo.join(".engram").exists());
        assert!(p.ledger_lines().is_empty());
    }

    /// An unreachable remote refuses the push after the export: the export
    /// is recorded once, and the status then reads `offline`.
    #[test]
    fn publishing_to_an_unreachable_remote_records_the_export_and_reads_offline() {
        let p = Published::new("publish-offline");
        p.git(
            &p.device.repo(),
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/omnifrons/remote.git",
            ],
        );
        assert_eq!(
            p.publish(None, None, NOW).expect_err("refused"),
            ShellErrorCode::MemoryOffline
        );
        let ledger = p.ledger_lines();
        assert_eq!(ledger.len(), 1, "the export is recorded once");
        assert!(ledger[0].contains("created"));
        assert_eq!(
            tokens(&p.status(None, None, NOW + 1)),
            ("offline", "remote-unreachable")
        );
    }

    // ---- The handoff's memory plane with delivery-2 evidence (R9) ---------

    use crate::ipc::handoff::{handoff_memory_plane, receiver_memory};
    use omnifrons_domain::handoff::vector::MemoryPlane;
    use omnifrons_domain::memory_sync::{ChunkId, ContinuityState};

    impl Published {
        fn plane(&self, last_run_end: Option<u64>, now: u64) -> MemoryPlane {
            let git = self.git_cli();
            let env = PublicationEnv {
                git: &git,
                workspace: None,
                run_end: RunEndSource::Fixed(last_run_end),
            };
            handoff_memory_plane(
                &self.device.setup,
                &self.device.executables,
                &self.device.factory(),
                Some(&env),
                now,
            )
        }
    }

    /// After a publish, the handoff carries `current` with the published
    /// chunk as its watermark; delivery 1's reading (no evidence) never does.
    #[test]
    fn a_published_device_hands_off_current_with_its_watermark() {
        let p = Published::new("plane-current");
        p.publish(None, None, NOW).expect("published");
        let plane = p.plane(None, NOW + 1);
        let seen = plane.observed().expect("observed");
        assert_eq!(seen.state(), ContinuityState::Current);
        assert_eq!(seen.watermark().map(ChunkId::as_str), Some("a1b2c3d4"));
        let without = handoff_memory_plane(
            &p.device.setup,
            &p.device.executables,
            &p.device.factory(),
            None,
            NOW + 1,
        );
        assert_ne!(
            without.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current),
            "delivery 1's evidence proves no publish"
        );
    }

    /// A run that ended after the publish makes the plane
    /// `publication-pending`, which is what the prepare proposes on.
    #[test]
    fn a_run_end_after_a_publish_hands_off_publication_pending() {
        let p = Published::new("plane-pending");
        p.publish(None, None, NOW).expect("published");
        let plane = p.plane(Some(NOW + 1), NOW + 5);
        assert_eq!(
            plane.observed().map(MemoryContinuity::state),
            Some(ContinuityState::PublicationPending)
        );
    }

    /// The receiver's reading carries the local manifest's chunk ids and
    /// its pending count, from the same evidence path.
    #[test]
    fn the_receivers_reading_carries_its_chunks_and_pending_count() {
        let p = Published::new("receiver-reading");
        p.publish(None, None, NOW).expect("published");
        let git = p.git_cli();
        let env = PublicationEnv {
            git: &git,
            workspace: None,
            run_end: RunEndSource::Fixed(None),
        };
        let memory = receiver_memory(
            &p.device.setup,
            &p.device.executables,
            &p.device.factory(),
            Some(&env),
            NOW + 1,
        );
        assert_eq!(memory.pending_import, Some(0));
        let local = memory.local_chunks.expect("chunk ids");
        assert!(local.contains(&ChunkId::parse("a1b2c3d4").expect("id")));
        assert_eq!(
            memory.plane.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current)
        );
    }

    // ---- Every evidence read goes through the publish guard ---------------

    impl Published {
        /// Run `read` over a Git port that counts its fetches and notes
        /// whether the fetch slot was held while one ran.
        fn counted<T>(
            &self,
            last_run_end: Option<u64>,
            read: impl FnOnce(&PublicationEnv<'_>) -> T,
        ) -> (T, u32, bool) {
            let git = self.git_cli();
            let counting = CountingRepo {
                git: &git,
                setup: &self.device.setup,
                fetches: std::cell::Cell::new(0),
                slot_held_while_fetching: std::cell::Cell::new(true),
                delay: Duration::ZERO,
                in_fetch: None,
                in_remotes: None,
            };
            let env = PublicationEnv {
                git: &counting,
                workspace: None,
                run_end: RunEndSource::Fixed(last_run_end),
            };
            let value = read(&env);
            (
                value,
                counting.fetches.get(),
                counting.slot_held_while_fetching.get(),
            )
        }
    }

    /// The handoff's plane is publication evidence like the status: while a
    /// publish runs it does not fetch and never reads `current`; with the
    /// publish over it fetches under the slot and proves again.
    #[test]
    fn a_handoff_plane_read_during_a_publish_does_not_fetch_and_is_not_current() {
        let p = Published::new("plane-during-publish");
        p.publish(None, None, NOW).expect("published");
        let slot = p.device.setup.publish_slot();
        let (plane, fetches, _) = p.counted(None, |env| {
            handoff_memory_plane(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                Some(env),
                NOW + 1,
            )
        });
        drop(slot);
        assert_eq!(fetches, 0, "no fetch while a publish runs");
        assert_ne!(
            plane.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current),
            "no fetch proves nothing"
        );

        let (after, fetches, held) = p.counted(None, |env| {
            handoff_memory_plane(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                Some(env),
                NOW + 2,
            )
        });
        assert_eq!(fetches, 1);
        assert!(held, "the fetch ran under the slot");
        assert_eq!(
            after.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current)
        );
    }

    /// The receiver's reading has the same rule.
    #[test]
    fn a_receiver_read_during_a_publish_does_not_fetch_and_is_not_current() {
        let p = Published::new("receiver-during-publish");
        p.publish(None, None, NOW).expect("published");
        let slot = p.device.setup.publish_slot();
        let (memory, fetches, _) = p.counted(None, |env| {
            receiver_memory(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                Some(env),
                NOW + 1,
            )
        });
        drop(slot);
        assert_eq!(fetches, 0, "no fetch while a publish runs");
        assert_ne!(
            memory.plane.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current)
        );

        let (after, fetches, held) = p.counted(None, |env| {
            receiver_memory(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                Some(env),
                NOW + 2,
            )
        });
        assert_eq!((fetches, held), (1, true), "under the slot");
        assert_eq!(
            after.plane.observed().map(MemoryContinuity::state),
            Some(ContinuityState::Current)
        );
    }

    /// The observation a publish ends with runs while the publish still
    /// holds the slot, so no status read can fetch across it.
    #[test]
    fn the_post_publish_observation_runs_under_the_publish_slot() {
        let p = Published::new("post-publish-guard");
        let (status, fetches, held) = p.counted(None, |env| {
            publish_memory(
                &p.device.setup,
                &p.device.executables,
                &p.device.factory(),
                env,
                NOW,
            )
            .expect("published")
        });
        assert_eq!(status.state, "current");
        assert_eq!(fetches, 1, "the observation fetched once");
        assert!(held, "the observation's fetch ran under the slot");
        assert!(
            p.device.setup.try_fetch_slot().is_some(),
            "the slot is free again"
        );
    }
}
