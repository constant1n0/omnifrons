//! The portable-work handoff as application services (S1-S10 of
//! `odd/tasks/portable-work-handoff.md`; HTP-001; target architecture §
//! Initial portable-work contract): pure orchestration over the
//! [`HandoffGit`] and [`HandoffStore`] ports, the hasher and the clock.
//!
//! # Sender
//!
//! 1. [`prepare`], once the harness is stopped: builds the candidate tree
//!    in a temporary index from worktree bytes, classifies every path,
//!    scans what would travel, and records `prepared` with the approval
//!    binding. Returns the domain [`Preview`].
//! 2. [`approve`]: rebuilds the candidate and refuses on drift or while a
//!    block remains.
//! 3. [`check_consent`] and [`grant_consent`] (once per remote, S6), and
//!    [`confirm_public_remote`] (per handoff, R17).
//! 4. [`publish`]: journaled steps (commit, create-only local ref, exact
//!    non-forced push, `published-unverified`); it resumes after any
//!    interruption and never records `published-unverified` before the
//!    push succeeded (R12, R15).
//! 5. [`cancel`] and [`list_sent`].
//!
//! # Receiver
//!
//! [`list_remote`], [`receive_preview`] (fetch into a private namespace,
//! validate, preview; the checkout is untouched), [`claim`] (a new
//! detached worktree, then the remote ref deleted under a lease) and
//! [`cleanup_stale`].
//!
//! # States
//!
//! Every non-terminal state is the record's; `claimed` and `aborted` are
//! written once through [`HandoffStore::record_terminal`]. A manual claim
//! moves a first-contact handoff from `published-unverified` straight to
//! `claimed`, an edge the domain allows for that case: an unsigned
//! envelope never becomes `claimable` (R9, R10). [`claim`] checks the
//! transition before it records the terminal state.

mod candidate;
pub mod git_port;
pub mod message;
mod receiver;
pub mod record;
mod resume;
mod sender;
pub mod store;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::candidate::{Drift, NotApprovable};
use omnifrons_domain::handoff::ids::{HandoffId, ProjectIdentity};
use omnifrons_domain::handoff::remote::{RemoteUrl, RemoteUrlError};
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::TaskError;
use omnifrons_domain::switch_checkpoint::Unproven;

use crate::clock::Clock;
use crate::content_hasher::ContentHasher;

pub use git_port::{ConfigFindingView, GitPortError, HandoffGit, RemoteRejection};
pub use omnifrons_domain::handoff::candidate::Preview;
pub use receiver::{
    Claim, ClaimRequest, ReceivePreview, RemoteHandoff, RemoteListing, StaleCleanup, claim,
    cleanup_stale, list_remote, receive_preview,
};
pub use record::UncertainReason;
pub use resume::{
    ClaimedItem, ClaimedSummary, InterruptedClaim, PlanRequest, ReleaseView, ResumeEnd, ResumePlan,
    ResumePreview, ResumeRefusal, ResumeRequest, ResumeState, UnreadableClaim, UnreadableReason,
    abandon_resume, begin_resume, discard_unreadable, inspect_release, list_claimed, plan_resume,
    prepare_resume, record_resume, release_resume,
};
pub use sender::{
    Cancelled, HarnessRun, PrepareRequest, Prepared, Published, RefCleanup, SentItem, SentSummary,
    UnreadableSent, approve, approve_with_task, cancel, check_consent, confirm_public_remote,
    grant_consent, list_sent, prepare, publish,
};
pub use store::{HandoffStore, HandoffStoreError, Role, Terminal};

/// How long an unclaimed handoff ref stays before it is offered for
/// cleanup (S8; HTP-001 D1's default).
pub const CLEANUP_AFTER: Duration = Duration::from_hours(7 * 24);

/// The local namespace a receiver fetches handoff refs into.
pub const RECEIVED_PREFIX: &str = "refs/omnifrons/received/";

/// The ports one handoff operation runs over.
pub struct HandoffPorts<'a> {
    /// The installed Git.
    pub git: &'a dyn HandoffGit,
    /// Records, terminal states and consent.
    pub store: &'a dyn HandoffStore,
    /// SHA-256 for the manifest digest, consent and handoff ids.
    pub hasher: &'a dyn ContentHasher,
    /// The time handoff ids and cleanup ages are read from.
    pub clock: &'a dyn Clock,
}

/// What the user is asked to consent to before Git reaches a remote (S6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRequest {
    /// The remote's name.
    pub remote: String,
    /// Its URL, any credential redacted.
    pub url: String,
    /// Every helper, command or channel setting Git would use with it.
    pub findings: Vec<ConfigFindingView>,
    /// What a grant binds: a digest of that configuration, never the
    /// configuration itself. [`grant_consent`] takes it back.
    pub digest: Sha256Digest,
}

/// Whether consent for the upstream remote holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentCheck {
    /// Granted for exactly the current configuration.
    Granted {
        /// The remote's name.
        remote: String,
    },
    /// Never granted, or granted for a configuration that changed since.
    Needed(ConsentRequest),
}

/// Why a received handoff commit fails validation (HTP-001-R4): nothing
/// is previewed and nothing can be claimed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidHandoff {
    /// The message is not a handoff message, or its envelope or manifest
    /// does not parse.
    #[error("{0}")]
    Message(message::MessageError),
    /// The envelope names another handoff or agent than its ref.
    #[error("the envelope does not belong to its ref")]
    RefMismatch,
    /// The commit is not parented to exactly the envelope's base.
    #[error("the handoff commit is not parented to its base")]
    ParentMismatch,
    /// The manifest's base or tree is not the commit's.
    #[error("the manifest does not describe the handoff commit")]
    TreeMismatch,
    /// The envelope's project is not the base's root commits.
    #[error("the envelope's project identity is not the base's")]
    ProjectClaimMismatch,
    /// The manifest recomputed from base..commit does not match the
    /// envelope's digest.
    #[error("the manifest does not match the handoff commit")]
    ManifestMismatch,
    /// The envelope's task fails the check the sender runs at approval.
    #[error("the handoff's task cannot travel: {0}")]
    Task(TaskError),
    /// The local copy of the ref moved: the remote ref changed since.
    #[error("the handoff ref changed on the remote")]
    RefMoved,
}

/// Why a handoff operation was refused or failed. No message carries a
/// path or a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandoffError {
    /// The harness run is not proven stopped (stop-first, HTP :148).
    #[error("stop the harness first: {}", .0.as_str())]
    HarnessActive(Unproven),
    /// The path is not the root of its Git worktree, or its Git directory
    /// is redirected outside it other than as a linked worktree its
    /// repository registered back to it ([`git_port::GitDirectory`]): a
    /// `.git` file (or link) naming another repository or another
    /// worktree's registration, a submodule checkout, `--separate-git-dir`.
    /// TM-001 counts that redirection as execution-capable configuration;
    /// it is refused conservatively, with no consent path.
    #[error("the folder is not the root of a Git worktree, or its Git directory is redirected")]
    NotRepositoryRoot,
    /// A shallow clone: its root commits are not the project's.
    #[error("a shallow clone cannot hand off: its root commits are a boundary")]
    ShallowRepository,
    /// The current branch has no upstream (S5).
    #[error("the current branch has no upstream remote to hand off through")]
    NoUpstream,
    /// The remote URL is outside the https/ssh policy (S6).
    #[error("the remote is refused: {0}")]
    RemoteRefused(RemoteUrlError),
    /// The remote needs the user's consent first (S6).
    #[error("Git needs consent before it reaches `{}`", .0.remote)]
    ConsentNeeded(Box<ConsentRequest>),
    /// The configuration changed after it was shown; show it again.
    #[error("the configuration for `{}` changed; review it again", .0.remote)]
    ConsentChanged(Box<ConsentRequest>),
    /// No handoff is recorded under that id.
    #[error("no such handoff")]
    NotFound,
    /// The handoff already ended.
    #[error("the handoff already ended as `{}`", .0.as_str())]
    Concluded(Terminal),
    /// The operation does not apply in this state.
    #[error("the handoff is `{0}`")]
    WrongState(HandoffState),
    /// The task text cannot travel (HTP-001-R18): nothing was recorded.
    #[error("the task cannot travel: {0}")]
    TaskRefused(TaskError),
    /// A block remains, or no candidate was built (S4).
    #[error("{0}")]
    NotApprovable(NotApprovable),
    /// The candidate changed after the preview (target architecture :160).
    #[error("{0}")]
    Drift(Drift),
    /// Publish before approval.
    #[error("the handoff is not approved")]
    NotApproved,
    /// The remote may be public and this handoff is not confirmed for it
    /// (HTP-001-R17).
    #[error("confirm publishing this handoff to a possibly public remote first")]
    PublicRemoteNotConfirmed,
    /// The remote refused the push; the local ref and manifest are kept
    /// for a retry (R12).
    #[error("the remote refused the push: {}", .0.as_str())]
    PushRejected(RemoteRejection),
    /// The handoff is now `uncertain` (R15).
    #[error("the handoff is uncertain: {}", .0.as_str())]
    Uncertain(UncertainReason),
    /// The worktree changed while the candidate was built; prepare again.
    #[error("the worktree changed while the candidate was built")]
    WorktreeChanged,
    /// The remote no longer has the handoff ref.
    #[error("the handoff is no longer on the remote")]
    NotOnRemote,
    /// The received commit failed validation.
    #[error("the handoff failed validation: {0}")]
    Invalid(InvalidHandoff),
    /// The handoff belongs to another project (S9).
    #[error("the handoff belongs to another project")]
    ProjectMismatch,
    /// The claim's worktree path is relative, inside the repository, or not
    /// valid UTF-8 (the record holds text, so it could not name that path).
    #[error("the worktree must be an absolute path outside the repository, and valid UTF-8")]
    WorktreePathRefused,
    /// Another checkout is at the claim's worktree path.
    #[error("another checkout is already at the worktree path")]
    WorktreePathTaken,
    /// Claim before a preview validated the handoff.
    #[error("preview the handoff before claiming it")]
    NotPreviewed,
    /// The ref is younger than [`CLEANUP_AFTER`].
    #[error("the handoff is not old enough to clean up")]
    NotStale,
    /// A stored record is not one this version reads.
    #[error("the handoff record is malformed")]
    RecordCorrupt,
    /// A resume after a claim was refused.
    #[error("{0}")]
    Resume(ResumeRefusal),
    /// The store failed.
    #[error("{0}")]
    Store(HandoffStoreError),
    /// Git failed.
    #[error("{0}")]
    Git(GitPortError),
}

impl From<GitPortError> for HandoffError {
    fn from(error: GitPortError) -> Self {
        Self::Git(error)
    }
}

impl From<HandoffStoreError> for HandoffError {
    fn from(error: HandoffStoreError) -> Self {
        match error {
            HandoffStoreError::NotFound => Self::NotFound,
            HandoffStoreError::Concluded(terminal) => Self::Concluded(terminal),
            HandoffStoreError::Unavailable | HandoffStoreError::Malformed => Self::Store(error),
        }
    }
}

impl From<record::RecordError> for HandoffError {
    fn from(_: record::RecordError) -> Self {
        Self::RecordCorrupt
    }
}

/// The domain tag of a handoff id's suffix preimage.
const HANDOFF_ID_DOMAIN: &[u8] = b"omnifrons-handoff-id-v1\0";
/// The domain tag of a consent key's preimage.
const CONSENT_KEY_DOMAIN: &[u8] = b"omnifrons-handoff-consent-key-v1\0";
/// The domain tag of a consent digest's preimage.
const CONSENT_DOMAIN: &[u8] = b"omnifrons-handoff-consent-v1\0";

/// A new handoff id: the clock's UTC second and an 8-byte suffix, made
/// greater than every id this device's store holds as a sender
/// ([`HandoffId::after`]), so a later prepare never gets a smaller id than
/// an earlier one, even in the same second or after the clock went back
/// (HTP-001-R10 compares one device's ids). Prepares are serialized by
/// the shell, and only a stored record can ever be published, so the
/// store is the floor; ids received from other devices are not mixed in.
///
/// This crate has no random source, so the suffix is the first 8 bytes of
/// `sha256(HANDOFF_ID_DOMAIN ‖ nanoseconds since the epoch ‖ process id ‖
/// a process-wide counter)`: unique per process and call, unpredictable
/// to no one. It only has to keep two handoffs of one agent apart; the
/// create-only local ref and the create-only push refuse a collision.
fn new_handoff_id(ports: &HandoffPorts<'_>) -> Result<HandoffId, HandoffError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let since = ports
        .clock
        .now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let mut preimage = HANDOFF_ID_DOMAIN.to_vec();
    preimage.extend_from_slice(&since.as_nanos().to_be_bytes());
    preimage.extend_from_slice(&std::process::id().to_be_bytes());
    preimage.extend_from_slice(&COUNTER.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    let digest = ports.hasher.sha256(&preimage);
    let mut suffix = [0u8; 8];
    suffix.copy_from_slice(&digest.0[..8]);
    let floor = ports.store.list(store::Role::Sender)?.into_iter().max();
    // Past the year 9999 the clock is wrong; the id keeps the last second
    // its form can write rather than failing the handoff. Only a floor at
    // that very second with no larger suffix left (2^32 prepares there at
    // the least) gives up the ordering, never the id.
    let seconds = since.as_secs().min(LAST_ID_SECOND);
    Ok(HandoffId::after(floor.as_ref(), seconds, suffix)
        .or_else(|_| HandoffId::new(seconds, suffix))
        .unwrap_or_else(|_| unreachable!("9999-12-31T23:59:59Z is in range")))
}

/// 9999-12-31T23:59:59Z, the last second a handoff id can write.
const LAST_ID_SECOND: u64 = 253_402_300_799;

/// The repository's facts, refused unless `repo` is its worktree root and
/// holds its Git directory or is a linked worktree registered back to it
/// (no other `.git` redirection outside it), before any other Git call
/// reads or writes the repository.
fn repository(
    ports: &HandoffPorts<'_>,
    repo: &Path,
) -> Result<git_port::RepositoryFacts, HandoffError> {
    if !repo.is_absolute() {
        return Err(HandoffError::NotRepositoryRoot);
    }
    let facts = ports.git.repository(repo)?;
    if facts.top_level != repo || facts.git_dir == git_port::GitDirectory::Redirected {
        return Err(HandoffError::NotRepositoryRoot);
    }
    if facts.shallow {
        return Err(HandoffError::ShallowRepository);
    }
    Ok(facts)
}

/// The project identity of `roots`, `None` for none (an unborn branch).
fn project_of(roots: &[omnifrons_domain::handoff::ids::GitObjectId]) -> Option<ProjectIdentity> {
    ProjectIdentity::from_roots(roots.iter().cloned()).ok()
}

/// A remote whose every URL passed the https/ssh policy: the first fetch
/// and push URLs, which the UI shows.
struct CheckedUrls {
    fetch: git_port::PortUrl,
    push: git_port::PortUrl,
}

/// `remote`'s URLs, refused unless every fetch and push URL passes the
/// https/ssh policy: a push to a remote goes to each of its push URLs, so
/// one local path or `http://` URL among them is refused before any
/// network step. The URLs checked are the ones Git uses, after
/// `insteadOf`/`pushInsteadOf` rewriting.
fn checked_remote(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    remote: &str,
) -> Result<CheckedUrls, HandoffError> {
    let urls = ports.git.remote_urls(repo, remote)?;
    let check = |list: Vec<git_port::PortUrl>| {
        for url in &list {
            RemoteUrl::parse(&url.raw).map_err(HandoffError::RemoteRefused)?;
        }
        list.into_iter()
            .next()
            .ok_or(HandoffError::RemoteRefused(RemoteUrlError::Empty))
    };
    Ok(CheckedUrls {
        fetch: check(urls.fetch)?,
        push: check(urls.push)?,
    })
}

/// The consent key of `remote` in the project whose roots are `roots`.
fn consent_key(
    ports: &HandoffPorts<'_>,
    roots: &[omnifrons_domain::handoff::ids::GitObjectId],
    remote: &str,
) -> store::ConsentKey {
    let mut preimage = CONSENT_KEY_DOMAIN.to_vec();
    for root in roots {
        preimage.extend_from_slice(root.as_str().as_bytes());
        preimage.push(b',');
    }
    preimage.push(0);
    preimage.extend_from_slice(remote.as_bytes());
    store::ConsentKey::from_digest(&ports.hasher.sha256(&preimage))
}

/// The consent request for `remote`'s current configuration: its digest
/// is taken here and the raw configuration dropped.
fn consent_request(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    remote: &str,
    urls: &CheckedUrls,
) -> Result<ConsentRequest, HandoffError> {
    let config = ports.git.remote_config(repo, remote)?;
    let mut preimage = CONSENT_DOMAIN.to_vec();
    preimage.extend_from_slice(&config.digest_input);
    Ok(ConsentRequest {
        remote: remote.to_owned(),
        url: urls.push.display.clone(),
        findings: config.findings,
        digest: ports.hasher.sha256(&preimage),
    })
}

/// Refuse unless consent for `remote`'s current configuration holds.
fn require_consent(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    roots: &[omnifrons_domain::handoff::ids::GitObjectId],
    remote: &str,
    urls: &CheckedUrls,
) -> Result<(), HandoffError> {
    let request = consent_request(ports, repo, remote, urls)?;
    let granted = ports.store.consent(&consent_key(ports, roots, remote))?;
    if granted == Some(request.digest) {
        Ok(())
    } else {
        Err(HandoffError::ConsentNeeded(Box::new(request)))
    }
}

/// The worktree a claim creates by default: `<repo>-handoffs/<handoff>`
/// beside the repository, never inside it.
#[must_use]
pub fn default_worktree(top_level: &Path, handoff: &HandoffId) -> PathBuf {
    let name = top_level.file_name().map_or_else(
        || "repository".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    top_level
        .with_file_name(format!("{name}-handoffs"))
        .join(handoff.as_str())
}
