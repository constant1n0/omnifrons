//! Resume after a claim (handoff-resume S2, S3): from a claimed handoff,
//! re-validate the handoff from the kept received ref, render the startup
//! brief from its state vector, plan the target's prompt, and record what
//! became of the resume in the switch's vocabulary.
//!
//! Nothing here starts a process: the shell spawns the target in the
//! claimed worktree once the user approves, and reports back through
//! [`ResumeEnd`], never naming the outcome itself (HTP-001-R15).
//!
//! # Re-validation
//!
//! Every step reads the record, requires `claimed`, resolves the local
//! received ref the preview kept (`refs/omnifrons/received/<agent>/<id>`),
//! requires it to still be at the claimed commit, and validates that
//! commit again exactly as a preview does ([`super::receiver::validate`]):
//! its message, manifest, parentage and project. A 1.0 handoff carries no
//! vector and is refused [`ResumeRefusal::NoVector`]; the memory plane is
//! always `uncertain` (pre-alpha exception), so the brief says the memory
//! did not travel and the plan stays `ready` only for what the worktree
//! shows.

use std::path::{Path, PathBuf};

use omnifrons_domain::adapter::{AdapterId, AgentPrompt, PromptError};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::candidate::DEFAULT_MAX_FILE_BYTES;
use omnifrons_domain::handoff::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManagedRef, ProjectIdentity,
};
use omnifrons_domain::handoff::manifest::ChangeKind;
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::StateVector;
use omnifrons_domain::switch_brief::{WorktreeCondition, compose_prompt, render_resume_brief};

use crate::definition::{DefinitionError, DefinitionPorts};
use crate::harness_adapter::WorkspaceRoot;
use crate::switch::SwitchOutcome;
use crate::switch_check::{SwitchCheck, switch_check};

use super::git_port::{CandidateBuild, GitFailure, StatusFacts, WorktreeEntry};
use super::message;
use super::receiver::{Received, advertised_on_remote, read_received, received_ref, validate};
use super::record::{ReceivedRecord, ReleasedMark, ResumeMark, ResumeRelease, UncertainReason};
use super::store::{Role, Terminal};
use super::{HandoffError, HandoffPorts, InvalidHandoff, project_of, repository};

/// Why a resume was refused. No message carries a path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeRefusal {
    /// The handoff is not `claimed` on this device: resume follows a claim.
    #[error("the handoff is not claimed here")]
    NotClaimed,
    /// A 1.0 handoff: it carries no state vector, so it cannot be resumed.
    #[error("the handoff carries no state vector")]
    NoVector,
    /// The claimed worktree is gone.
    #[error("the claimed worktree is missing")]
    WorktreeMissing,
    /// The claimed worktree could not be read as a workspace.
    #[error("the claimed worktree cannot be used as a workspace")]
    WorktreeUnreadable,
    /// The resume already came to this outcome, which is terminal.
    #[error("the resume already concluded as `{}`", .0.as_str())]
    Concluded(SwitchOutcome),
    /// The switch check's definition scan of the worktree failed.
    #[error("the target check failed: {0}")]
    Definition(DefinitionError),
    /// Only an unreadable claimed row can be discarded.
    #[error("only an unreadable claimed handoff can be discarded")]
    NotDiscardable,
    /// Only a resume marked `uncertain` or still `starting` can be released.
    #[error("only an uncertain or unfinished resume can be released")]
    NotReleasable,
    /// The worktree's `HEAD` or changes differ from what the release
    /// preview showed.
    #[error("the worktree changed since the release preview")]
    ReleaseDrifted,
    /// The worktree's changes are too many or too large to bind a release
    /// to their contents, so the release is refused rather than bound to
    /// less.
    #[error("the worktree's changes are too many or too large to release over")]
    ReleaseTooLarge,
    /// The brief and the user's prompt together exceed the prompt cap.
    #[error("the startup brief and the prompt together exceed the prompt size cap")]
    PromptTooLarge,
    /// The composed prompt holds a NUL byte (not expected).
    #[error("the composed prompt contains an interior NUL byte")]
    PromptContainsNul,
}

impl From<ResumeRefusal> for HandoffError {
    fn from(refusal: ResumeRefusal) -> Self {
        Self::Resume(refusal)
    }
}

/// What [`prepare_resume`] needs.
#[derive(Debug, Clone, Copy)]
pub struct ResumeRequest<'a> {
    /// The receiving repository's worktree root (where the received ref lives).
    pub repo: &'a Path,
    /// The claimed handoff's ref.
    pub managed_ref: &'a ManagedRef,
    /// The adapter the user chose to resume with.
    pub target: &'a AdapterId,
    /// The host the user chose, for a target bound to none.
    pub chosen_host: Option<&'a str>,
}

/// What the panel shows before the user approves a resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePreview {
    /// The handoff.
    pub handoff: HandoffId,
    /// The claimed worktree the target would run in, for display.
    pub worktree: PathBuf,
    /// The validated vector.
    pub vector: StateVector,
    /// What the worktree shows now.
    pub condition: WorktreeCondition,
    /// The switch check for the target, run over the worktree.
    pub switch_check: SwitchCheck,
    /// The startup brief the target would receive ahead of the prompt.
    pub brief: String,
}

/// What [`plan_resume`] needs.
#[derive(Debug, Clone)]
pub struct PlanRequest<'a> {
    /// The receiving repository's worktree root.
    pub repo: &'a Path,
    /// The claimed handoff's ref.
    pub managed_ref: &'a ManagedRef,
    /// The adapter to resume with.
    pub target: AdapterId,
    /// The user's prompt for the target.
    pub prompt: AgentPrompt,
}

/// Whether the resume may be recorded `claimed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeState {
    /// The worktree is as the claim left it.
    Ready,
    /// The worktree moved or changed; the reason's token.
    Uncertain(&'static str),
}

/// What the shell spawns the target with. Only [`plan_resume`] builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePlan {
    handoff: HandoffId,
    worktree: WorkspaceRoot,
    target: AdapterId,
    prompt: AgentPrompt,
    brief: String,
    condition: WorktreeCondition,
    state: ResumeState,
}

impl ResumePlan {
    /// The handoff.
    #[must_use]
    pub const fn handoff(&self) -> &HandoffId {
        &self.handoff
    }

    /// The claimed worktree, where the target runs.
    #[must_use]
    pub const fn worktree(&self) -> &WorkspaceRoot {
        &self.worktree
    }

    /// The adapter to spawn.
    #[must_use]
    pub const fn target(&self) -> &AdapterId {
        &self.target
    }

    /// The target's prompt: the brief, then the user's prompt.
    #[must_use]
    pub const fn prompt(&self) -> &AgentPrompt {
        &self.prompt
    }

    /// The startup brief, as the shell shows and captures it.
    #[must_use]
    pub fn brief(&self) -> &str {
        &self.brief
    }

    /// What the worktree showed at the plan.
    #[must_use]
    pub const fn condition(&self) -> WorktreeCondition {
        self.condition
    }

    /// Whether the resume may be claimed.
    #[must_use]
    pub const fn state(&self) -> &ResumeState {
        &self.state
    }
}

/// What the shell did with a resume, which [`record_resume`] turns into
/// its outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeEnd<'a> {
    /// The shell spawned the target with the plan's prompt.
    Spawned(&'a ResumePlan),
    /// The shell tried to spawn the target, and the spawn failed.
    SpawnFailed(&'a ResumePlan),
    /// The user cancelled before any spawn.
    Cancelled(&'a HandoffId),
}

impl<'a> ResumeEnd<'a> {
    const fn handoff(&self) -> &'a HandoffId {
        match *self {
            Self::Spawned(plan) | Self::SpawnFailed(plan) => &plan.handoff,
            Self::Cancelled(handoff) => handoff,
        }
    }

    /// `claimed` for a ready plan that spawned, `aborted` for a cancel,
    /// `uncertain` for anything else (HTP-001-R15).
    #[must_use]
    pub fn outcome(&self) -> SwitchOutcome {
        match self {
            Self::Spawned(plan) if plan.state == ResumeState::Ready => SwitchOutcome::Claimed,
            Self::Spawned(_) | Self::SpawnFailed(_) => SwitchOutcome::Uncertain,
            Self::Cancelled(_) => SwitchOutcome::Aborted,
        }
    }
}

/// One handoff this device claimed, as the store holds it: no Git
/// validation, so listing never moves a ref or a record. The only Git
/// reads are the worktree probe and the claimed commit's message, read
/// to tell whether it carries a resume vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedSummary {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent that handed off.
    pub agent: LogicalAgentId,
    /// The worktree the claim created.
    pub worktree: PathBuf,
    /// Whether Git still finds a checkout at `worktree`. A Git failure
    /// reads as absent: the entry is then not offered.
    pub worktree_present: bool,
    /// What the resume has come to; `None` while it was never started.
    pub resume: Option<ResumeMark>,
    /// The releases of an `uncertain` resume, and what the last cleared.
    pub released: Option<ResumeRelease>,
    /// Whether the claimed commit's envelope carries a resume vector
    /// (minor 1.1 and later): `Some(false)` for a 1.0 handoff, which a
    /// resume refuses; `None` when the commit cannot be read or its
    /// message does not decode. Read without validating anything.
    pub carries_vector: Option<bool>,
    /// When the handoff was prepared, from its id (the record keeps no
    /// claim time).
    pub created_unix_seconds: u64,
}

/// Why a handoff's row, sent or claimed, cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadableReason {
    /// What the store holds for the record, or its terminal state, is not
    /// valid for this version (a file that does not decode, a malformed
    /// one).
    RecordUnreadable,
    /// The store failed to read the record or its terminal state right
    /// now ([`HandoffStoreError::Unavailable`](super::HandoffStoreError::Unavailable)):
    /// the content may be sound, and a later list may show it.
    StoreUnavailable,
    /// The claimed record names no worktree.
    WorktreeNotRecorded,
}

impl UnreadableReason {
    /// The reason's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RecordUnreadable => "record-unreadable",
            Self::StoreUnavailable => "store-unavailable",
            Self::WorktreeNotRecorded => "worktree-not-recorded",
        }
    }
}

/// A claimed handoff whose record cannot be used: it is shown, with its
/// id, and it can only be set aside ([`discard_unreadable`]), which the
/// store refuses for [`UnreadableReason::StoreUnavailable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableClaim {
    /// The handoff, from the record's file name.
    pub handoff: HandoffId,
    /// Why it cannot be used.
    pub reason: UnreadableReason,
}

/// A claim that began on this device and never ended: its record names the
/// worktree the claim created and no terminal `claimed` marker was written.
/// It is not a claimed handoff. The claim's remote delete may have landed
/// (or been another device's) with its answer lost, and this device cannot
/// tell which, so the row is `uncertain` with the reason `claim-raced`
/// (HTP-001-R15) and is never completed from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptedClaim {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent that handed off.
    pub agent: LogicalAgentId,
    /// The worktree the claim created.
    pub worktree: PathBuf,
    /// Whether Git still finds a checkout at `worktree`.
    pub worktree_present: bool,
    /// The state the record holds: `published-unverified` for a claim that
    /// stopped before the record said more (a kill after the remote delete
    /// and before it was journaled), or `uncertain` once a retry found the
    /// ref gone or elsewhere.
    pub recorded: HandoffState,
    /// Why the claim is `uncertain`: what the record names, else
    /// [`UncertainReason::ClaimRaced`].
    pub reason: UncertainReason,
    /// When the handoff was prepared, from its id.
    pub created_unix_seconds: u64,
}

/// One row of [`list_claimed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimedItem {
    /// A claimed handoff of this project.
    Ready(ClaimedSummary),
    /// A claim that did not finish: shown as `uncertain`, never as claimed.
    Interrupted(InterruptedClaim),
    /// A claimed record that cannot be used.
    Unreadable(UnreadableClaim),
}

/// Every handoff this device claimed in `repo`'s project, ascending, with
/// its resume mark, whether its worktree is still there and whether its
/// claimed commit carries a resume vector (that message is decoded, not
/// validated: no ref moves and no record is written). Records that
/// are not claimed (previewed, aborted) are not listed, and another
/// project's record is skipped from what its text says of its project,
/// readable or not beyond that. A claimed record that cannot be read or
/// used is a row of its own ([`ClaimedItem::Unreadable`]) and the others
/// are still listed; only a record that names no readable project and
/// whose terminal state is `claimed` cannot be told from this project's.
///
/// # Errors
/// [`HandoffError::NotRepositoryRoot`], or a Git failure or a store that
/// cannot list.
pub fn list_claimed(
    ports: &HandoffPorts<'_>,
    repo: &Path,
) -> Result<Vec<ClaimedItem>, HandoffError> {
    let facts = repository(ports, repo)?;
    let Some(project) = project_of(&facts.root_commits) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for handoff in ports.store.list(Role::Receiver)? {
        let (record, worktree) = match classify_claimed(ports, &project, &handoff) {
            Classification::Skipped => continue,
            Classification::Interrupted(record, worktree) => {
                out.push(ClaimedItem::Interrupted(InterruptedClaim {
                    created_unix_seconds: handoff.unix_seconds(),
                    worktree_present: matches!(ports.git.worktree_head(&worktree), Ok(Some(_))),
                    handoff,
                    agent: record.agent,
                    worktree,
                    recorded: record.state,
                    reason: record.reason.unwrap_or(UncertainReason::ClaimRaced),
                }));
                continue;
            }
            Classification::Unreadable(reason, _) => {
                out.push(ClaimedItem::Unreadable(UnreadableClaim { handoff, reason }));
                continue;
            }
            Classification::Readable(record, worktree) => (record, worktree),
        };
        let worktree_present = matches!(ports.git.worktree_head(&worktree), Ok(Some(_)));
        let carries_vector = ports
            .git
            .commit(repo, &record.commit)
            .ok()
            .and_then(|facts| message::decode(&facts.message, &record.commit).ok())
            .map(|decoded| decoded.envelope.fields().vector.is_some());
        out.push(ClaimedItem::Ready(ClaimedSummary {
            created_unix_seconds: handoff.unix_seconds(),
            handoff,
            agent: record.agent,
            worktree,
            worktree_present,
            resume: record.resume,
            released: record.released,
            carries_vector,
        }));
    }
    Ok(out)
}

/// What [`classify_claimed`] makes of one received handoff.
enum Classification {
    /// Not a row of this project's claimed list: another project's, not
    /// claimed, or gone.
    Skipped,
    /// A claimed record that cannot be used, and why.
    Unreadable(UnreadableReason, Cause),
    /// A claim that began and never ended, with the worktree it names.
    Interrupted(Box<ReceivedRecord>, PathBuf),
    /// A claimed record of this project, with the worktree it names.
    Readable(Box<ReceivedRecord>, PathBuf),
}

/// Why a claimed row is unreadable: the stored content is not valid, or
/// the store failed to answer. Only the first can be set aside, because the
/// second may pass and leave a sound record.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// The store answered, and what it holds is not valid for this version.
    Content,
    /// The store failed to read it.
    StoreIo,
}

/// The one rule that says whether a received handoff is a row of `project`'s
/// claimed list and of which kind: [`list_claimed`] lists by it and
/// [`discard_unreadable`] re-checks by it. It reads the store only.
fn classify_claimed(
    ports: &HandoffPorts<'_>,
    project: &ProjectIdentity,
    handoff: &HandoffId,
) -> Classification {
    let mut io_failed = false;
    let text = match ports.store.load(Role::Receiver, handoff) {
        Ok(text) => Some(text),
        Err(super::HandoffStoreError::NotFound) => return Classification::Skipped,
        Err(error) => {
            io_failed = error == super::HandoffStoreError::Unavailable;
            None
        }
    };
    if let Some(other) = text.as_deref().and_then(ReceivedRecord::peek_project)
        && other != *project
    {
        return Classification::Skipped;
    }
    let unreadable = |io_failed: bool| {
        if io_failed {
            Classification::Unreadable(UnreadableReason::StoreUnavailable, Cause::StoreIo)
        } else {
            Classification::Unreadable(UnreadableReason::RecordUnreadable, Cause::Content)
        }
    };
    match ports.store.terminal(Role::Receiver, handoff) {
        Ok(Some(Terminal::Claimed)) => {}
        // No terminal marker: a claim that began is an interrupted one.
        Ok(None) => return interrupted(text.as_deref(), project),
        Ok(Some(_)) | Err(super::HandoffStoreError::NotFound) => return Classification::Skipped,
        Err(error) => {
            io_failed |= error == super::HandoffStoreError::Unavailable;
            return unreadable(io_failed);
        }
    }
    let Some(Ok(mut record)) = text.as_deref().map(ReceivedRecord::decode) else {
        return unreadable(io_failed);
    };
    if record.project != *project {
        return Classification::Skipped;
    }
    match record.worktree.take() {
        Some(worktree) => Classification::Readable(Box::new(record), worktree),
        None => Classification::Unreadable(UnreadableReason::WorktreeNotRecorded, Cause::Content),
    }
}

/// A received record with no terminal marker is a row of the claimed list
/// only when its claim began (it names the worktree the claim created) and
/// it is still `published-unverified` or `uncertain`: a preview alone names
/// no worktree, and a record that does not read is the Remote list's to
/// flag. Nothing is written.
fn interrupted(text: Option<&str>, project: &ProjectIdentity) -> Classification {
    let Some(Ok(mut record)) = text.map(ReceivedRecord::decode) else {
        return Classification::Skipped;
    };
    let begun = matches!(
        record.state,
        HandoffState::PublishedUnverified | HandoffState::Uncertain
    );
    match record.worktree.take() {
        Some(worktree) if begun && record.project == *project => {
            Classification::Interrupted(Box::new(record), worktree)
        }
        _ => Classification::Skipped,
    }
}

/// Set one unreadable claimed row aside: its record and terminal marker
/// move to the store's `discarded` folder, where they can be recovered by
/// hand. The row is judged again here by the rule [`list_claimed`] uses; a
/// row that is readable, another project's, not claimed or not stored is
/// refused with [`ResumeRefusal::NotDiscardable`] and the store is left as
/// it was. Only a row whose stored content is not valid (a record that does
/// not decode, a malformed file, a worktree not recorded) is set aside: a
/// row unreadable because the store failed to answer is refused with
/// [`HandoffStoreError::Unavailable`](super::HandoffStoreError::Unavailable),
/// as a retry may find a sound record. A received record of a handoff that
/// was previewed but never claimed is set aside the same way when it cannot
/// be loaded, decoded or classified (the row [`list_remote`](super::list_remote)
/// flags as unreadable); a readable one is refused. Neither the worktree nor the received ref is touched: no Git
/// port is written.
///
/// # Errors
/// [`HandoffError::NotRepositoryRoot`], a Git failure reading the
/// repository's identity, [`ResumeRefusal::NotDiscardable`], or a store
/// that cannot move the files.
pub fn discard_unreadable(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
) -> Result<(), HandoffError> {
    let facts = repository(ports, repo)?;
    let Some(project) = project_of(&facts.root_commits) else {
        return Err(ResumeRefusal::NotDiscardable.into());
    };
    match classify_claimed(ports, &project, handoff) {
        Classification::Unreadable(_, Cause::Content) => {
            ports.store.discard(Role::Receiver, handoff)?;
        }
        Classification::Unreadable(_, Cause::StoreIo) => {
            return Err(HandoffError::Store(super::HandoffStoreError::Unavailable));
        }
        Classification::Readable(..) | Classification::Interrupted(..) => {
            return Err(ResumeRefusal::NotDiscardable.into());
        }
        Classification::Skipped => discard_unclaimed(ports, repo, &project, handoff)?,
    }
    Ok(())
}

/// The received record of a handoff that is not a claimed row of `project`:
/// set aside when it is a previewed or ended one this version cannot use,
/// by the rule [`list_remote`](super::list_remote) flags it with, and only
/// when this project's upstream remote advertises the handoff. A record
/// that reads, one that is not stored, one whose readable text names
/// another project, or one the remote does not advertise is refused, and
/// the store is left as it was; a remote that cannot be asked refuses with
/// the error [`list_remote`](super::list_remote) answers.
fn discard_unclaimed(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    project: &ProjectIdentity,
    handoff: &HandoffId,
) -> Result<(), HandoffError> {
    let Received::Unreadable(reason) = read_received(ports, handoff) else {
        return Err(ResumeRefusal::NotDiscardable.into());
    };
    let other_project = ports
        .store
        .load(Role::Receiver, handoff)
        .ok()
        .and_then(|text| ReceivedRecord::peek_project(&text))
        .is_some_and(|other| other != *project);
    if other_project {
        return Err(ResumeRefusal::NotDiscardable.into());
    }
    if reason == UnreadableReason::StoreUnavailable {
        return Err(HandoffError::Store(super::HandoffStoreError::Unavailable));
    }
    // The record is unreadable by definition, so its text cannot say whose
    // it is and the store is shared by every project: only an id this
    // project's own remote advertises is tied to it. Asked last, so every
    // local refusal above costs no remote call.
    if !advertised_on_remote(ports, repo, handoff)? {
        return Err(ResumeRefusal::NotDiscardable.into());
    }
    Ok(ports.store.discard(Role::Receiver, handoff)?)
}

/// What the user sees before releasing an `uncertain` resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseView {
    /// The handoff.
    pub handoff: HandoffId,
    /// The claimed worktree.
    pub worktree: PathBuf,
    /// The commit the worktree is at now.
    pub head: GitObjectId,
    /// Whether the worktree holds tracked, untracked, submodule or nested
    /// changes now, for display.
    pub changed: bool,
    /// A digest of the worktree's `HEAD` and status entries now: the
    /// release refuses a worktree whose digest differs, so a worktree
    /// already dirty at the preview whose changes then differ is refused too.
    pub state: Sha256Digest,
    /// What the release would clear.
    pub mark: ReleasedMark,
    /// How many releases already happened.
    pub releases: u32,
}

/// The resume mark a release may clear: `uncertain` or `starting`.
const fn releasable(mark: Option<ResumeMark>) -> Option<ReleasedMark> {
    match mark {
        Some(ResumeMark::Starting) => Some(ReleasedMark::Starting),
        Some(ResumeMark::Outcome(SwitchOutcome::Uncertain)) => Some(ReleasedMark::Uncertain),
        _ => None,
    }
}

/// Read what releasing the resume of the claimed handoff would clear, and
/// the worktree as it is now. Read-only: nothing is validated against the
/// received ref, started, recorded or changed.
///
/// # Errors
/// [`HandoffError::NotPreviewed`] for another agent's ref,
/// [`ResumeRefusal::NotClaimed`], [`ResumeRefusal::NotReleasable`] for any
/// mark but `uncertain` or `starting`, [`ResumeRefusal::WorktreeMissing`],
/// and the store's and Git's failures.
pub fn inspect_release(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
) -> Result<ReleaseView, HandoffError> {
    let record = load(ports, managed_ref)?;
    let mark = releasable(record.resume).ok_or(ResumeRefusal::NotReleasable)?;
    let worktree = record.worktree.ok_or(HandoffError::RecordCorrupt)?;
    let head = ports
        .git
        .worktree_head(&worktree)?
        .ok_or(ResumeRefusal::WorktreeMissing)?;
    let status = ports.git.status(&worktree)?;
    let changed = !status_is_clean(&status);
    let state = worktree_digest(ports, &worktree, &head, &status)?;
    Ok(ReleaseView {
        handoff: record.handoff,
        worktree,
        head,
        changed,
        state,
        mark,
        releases: record.released.map_or(0, |released| released.count),
    })
}

/// Release an `uncertain` (or unfinished) resume the user confirmed after
/// [`inspect_release`]: the mark is cleared so the handoff can be resumed
/// again, and the release is recorded with what it cleared and a running
/// count. The worktree must still be at `head` with the same `changed`
/// state the preview showed.
///
/// # Errors
/// As [`inspect_release`], and [`ResumeRefusal::ReleaseDrifted`] when the
/// worktree differs from the preview; nothing is recorded then.
pub fn release_resume(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    state: &Sha256Digest,
) -> Result<ResumeRelease, HandoffError> {
    let view = inspect_release(ports, managed_ref)?;
    if &view.state != state {
        return Err(ResumeRefusal::ReleaseDrifted.into());
    }
    let mut record = load(ports, managed_ref)?;
    let released = ResumeRelease {
        previous: view.mark,
        count: view.releases.saturating_add(1),
    };
    record.resume = None;
    record.released = Some(released);
    ports
        .store
        .save(Role::Receiver, &view.handoff, &record.encode()?)?;
    Ok(released)
}

/// A claimed handoff, validated again from its received ref.
struct Resumable {
    record: ReceivedRecord,
    worktree: PathBuf,
    vector: StateVector,
    condition: WorktreeCondition,
}

/// The claimed handoff's record.
fn load(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
) -> Result<ReceivedRecord, HandoffError> {
    let handoff = managed_ref.handoff();
    let record = ReceivedRecord::decode(&ports.store.load(Role::Receiver, handoff)?)?;
    if &record.agent != managed_ref.agent() {
        return Err(HandoffError::NotPreviewed);
    }
    match ports.store.terminal(Role::Receiver, handoff)? {
        Some(Terminal::Claimed) => {}
        _ => return Err(ResumeRefusal::NotClaimed.into()),
    }
    Ok(record)
}

fn resumable(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    managed_ref: &ManagedRef,
) -> Result<Resumable, HandoffError> {
    let record = load(ports, managed_ref)?;
    // The received ref the preview kept: it must still be at the claimed
    // commit, and that commit is validated again, as a preview does.
    let local = received_ref(managed_ref);
    if ports.git.resolve_ref(repo, &local)?.as_ref() != Some(&record.commit) {
        return Err(HandoffError::Invalid(InvalidHandoff::RefMoved));
    }
    let decoded = validate(ports, repo, managed_ref, &record.commit)?;
    let facts = repository(ports, repo)?;
    if project_of(&facts.root_commits).as_ref() != Some(&decoded.envelope.fields().project) {
        return Err(HandoffError::ProjectMismatch);
    }
    let vector = decoded
        .envelope
        .fields()
        .vector
        .clone()
        .ok_or(ResumeRefusal::NoVector)?;
    if let Some(mark) = record.resume {
        // An unfinished start reads as uncertain: a second resume could
        // start a second target.
        return Err(ResumeRefusal::Concluded(mark.outcome()).into());
    }
    let worktree = record.worktree.clone().ok_or(HandoffError::RecordCorrupt)?;
    let head = ports
        .git
        .worktree_head(&worktree)?
        .ok_or(ResumeRefusal::WorktreeMissing)?;
    let condition = if head != record.commit {
        WorktreeCondition::Moved
    } else if clean(ports, &worktree)? {
        WorktreeCondition::Unchanged
    } else {
        WorktreeCondition::Changed
    };
    Ok(Resumable {
        record,
        worktree,
        vector,
        condition,
    })
}

/// Whether the worktree has no tracked, untracked, submodule or nested
/// change since the claim (ignored paths do not count).
fn clean(ports: &HandoffPorts<'_>, worktree: &Path) -> Result<bool, HandoffError> {
    Ok(status_is_clean(&ports.git.status(worktree)?))
}

fn status_is_clean(status: &StatusFacts) -> bool {
    status.tracked.is_empty()
        && status.untracked.is_empty()
        && status.submodules.is_empty()
        && status.nested_repositories.is_empty()
        && status.unrepresentable == 0
}

/// The most changed paths (tracked and untracked) a release binds to
/// their contents; more is refused rather than bound to less.
const MAX_RELEASE_PATHS: usize = 2048;

/// The most bytes of changed files a release reads in one preview.
const MAX_RELEASE_BYTES: u64 = 256 * 1024 * 1024;

/// A digest of the worktree's `HEAD` and every status entry that counts
/// as a change (not the ignored ones), in a fixed order, binding each
/// changed tracked file that still exists and each untracked file to its
/// content and mode: two worktrees share it only with the same commit,
/// the same changed paths and the same bytes and modes in them.
///
/// The contents are read by the path candidate building reads worktree
/// bytes by: `worktree_entry` for what a path is and its size (checked
/// against the caps first), then `build_candidate` over those paths, which
/// reads one file at a time, refuses one over the per-file limit, and
/// answers each path's mode and blob id (a link's target is its blob).
/// Nothing is held beyond those ids. A deleted file keeps its path and
/// kind; a special file or a directory keeps its entry with no content.
///
/// # Errors
/// [`ResumeRefusal::ReleaseTooLarge`] over the caps,
/// [`ResumeRefusal::ReleaseDrifted`] for a path that vanished or was
/// refused during the read, and Git failures.
fn worktree_digest(
    ports: &HandoffPorts<'_>,
    worktree: &Path,
    head: &GitObjectId,
    status: &StatusFacts,
) -> Result<Sha256Digest, HandoffError> {
    let candidates = status
        .tracked
        .iter()
        .filter(|(_, kind)| *kind != ChangeKind::Deleted)
        .map(|(path, _)| path)
        .chain(&status.untracked);
    let changed = status.tracked.len() + status.untracked.len();
    if changed > MAX_RELEASE_PATHS {
        return Err(ResumeRefusal::ReleaseTooLarge.into());
    }
    let mut lines = vec![format!("head {}", head.as_str())];
    let (mut include, mut total) = (Vec::new(), 0_u64);
    for path in candidates {
        match ports.git.worktree_entry(worktree, path)? {
            WorktreeEntry::File { size, .. } => {
                total = total.saturating_add(size);
                if size > DEFAULT_MAX_FILE_BYTES || total > MAX_RELEASE_BYTES {
                    return Err(ResumeRefusal::ReleaseTooLarge.into());
                }
                include.push(path.clone());
            }
            WorktreeEntry::Symlink { .. } => include.push(path.clone()),
            WorktreeEntry::Directory => lines.push(format!("directory {}", path.as_str())),
            WorktreeEntry::Special => lines.push(format!("special {}", path.as_str())),
            WorktreeEntry::Missing => lines.push(format!("missing {}", path.as_str())),
        }
    }
    if !include.is_empty() {
        let built = ports
            .git
            .build_candidate(
                worktree,
                &CandidateBuild {
                    base: head,
                    include: &include,
                    delete: &[],
                    max_file_bytes: DEFAULT_MAX_FILE_BYTES,
                },
            )
            .map_err(|error| match error.kind {
                GitFailure::PathRefused => HandoffError::Resume(ResumeRefusal::ReleaseDrifted),
                _ => HandoffError::from(error),
            })?;
        lines.extend(built.written.iter().map(|written| {
            format!(
                "content {} {} {}",
                written.mode.as_str(),
                written.object.as_str(),
                written.path.as_str()
            )
        }));
    }
    lines.extend(
        status
            .tracked
            .iter()
            .map(|(path, kind)| format!("tracked {} {}", kind.as_str(), path.as_str())),
    );
    lines.extend(
        status
            .submodules
            .iter()
            .map(|sub| format!("submodule {} {}", sub.dirty, sub.path.as_str())),
    );
    lines.extend(
        status
            .untracked
            .iter()
            .map(|path| format!("untracked {}", path.as_str())),
    );
    lines.extend(
        status
            .nested_repositories
            .iter()
            .map(|path| format!("nested {}", path.as_str())),
    );
    lines.push(format!("unrepresentable {}", status.unrepresentable));
    lines[1..].sort();
    Ok(ports.hasher.sha256(lines.join("\n").as_bytes()))
}

/// Preview a resume of the claimed handoff with `request.target`: the
/// handoff validated again from its received ref, the target checked over
/// the claimed worktree, and the brief rendered from the vector.
/// Nothing is recorded and nothing is started.
///
/// # Errors
/// [`HandoffError::Resume`] ([`ResumeRefusal`]) when the handoff is not
/// claimed, carries no vector, has concluded a resume, has lost its
/// worktree or fails the target check; [`HandoffError::Invalid`] (`ref-moved`
/// when the received ref is gone or elsewhere); and the store's and Git's
/// failures.
pub fn prepare_resume(
    ports: &HandoffPorts<'_>,
    definition: &DefinitionPorts<'_>,
    request: &ResumeRequest<'_>,
) -> Result<ResumePreview, HandoffError> {
    let resumable = resumable(ports, request.repo, request.managed_ref)?;
    let workspace =
        WorkspaceRoot::new(&resumable.worktree).map_err(|_| ResumeRefusal::WorktreeUnreadable)?;
    let check = switch_check(definition, &workspace, request.target, request.chosen_host)
        .map_err(ResumeRefusal::Definition)?;
    let brief = render_resume_brief(
        &resumable.record.handoff,
        &resumable.vector,
        resumable.condition,
    );
    Ok(ResumePreview {
        handoff: resumable.record.handoff,
        worktree: resumable.worktree,
        vector: resumable.vector,
        condition: resumable.condition,
        switch_check: check,
        brief,
    })
}

/// Plan the resume: validate again, re-check the worktree, and compose
/// the target's prompt from the brief and the user's prompt. Spawns and
/// records nothing; `uncertain` when the worktree moved or changed since
/// the claim.
///
/// # Errors
/// As [`prepare_resume`], and [`ResumeRefusal::PromptTooLarge`] or
/// [`ResumeRefusal::PromptContainsNul`] for a composed prompt that does
/// not fit.
pub fn plan_resume(
    ports: &HandoffPorts<'_>,
    request: &PlanRequest<'_>,
) -> Result<ResumePlan, HandoffError> {
    let resumable = resumable(ports, request.repo, request.managed_ref)?;
    let worktree =
        WorkspaceRoot::new(&resumable.worktree).map_err(|_| ResumeRefusal::WorktreeUnreadable)?;
    let brief = render_resume_brief(
        &resumable.record.handoff,
        &resumable.vector,
        resumable.condition,
    );
    let prompt = compose_prompt(&brief, &request.prompt).map_err(|error| match error {
        PromptError::TooLarge => ResumeRefusal::PromptTooLarge,
        PromptError::ContainsNul => ResumeRefusal::PromptContainsNul,
    })?;
    let state = resumable
        .condition
        .risk()
        .map_or(ResumeState::Ready, ResumeState::Uncertain);
    Ok(ResumePlan {
        handoff: resumable.record.handoff,
        worktree,
        target: request.target.clone(),
        prompt,
        brief,
        condition: resumable.condition,
        state,
    })
}

/// The claimed handoff's record for `managed_ref`, whose agent it must
/// carry, and the handoff `end` names it for.
fn claimed_record(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    handoff: &HandoffId,
) -> Result<ReceivedRecord, HandoffError> {
    if managed_ref.handoff() != handoff {
        return Err(HandoffError::NotPreviewed);
    }
    load(ports, managed_ref)
}

/// Write the start ahead of the spawn: `starting` goes into the record
/// before the shell starts the target, so an outcome that is lost after a
/// successful spawn still refuses a second resume ([`prepare_resume`] and
/// [`plan_resume`] read it as `uncertain`). Only a resume with nothing
/// recorded may begin.
///
/// # Errors
/// [`HandoffError::NotPreviewed`] for another agent's ref,
/// [`ResumeRefusal::NotClaimed`], [`ResumeRefusal::Concluded`] when a start
/// or an outcome is already recorded, and the store's failures.
pub fn begin_resume(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    plan: &ResumePlan,
) -> Result<(), HandoffError> {
    let mut record = claimed_record(ports, managed_ref, &plan.handoff)?;
    if let Some(mark) = record.resume {
        return Err(ResumeRefusal::Concluded(mark.outcome()).into());
    }
    record.resume = Some(ResumeMark::Starting);
    ports
        .store
        .save(Role::Receiver, &plan.handoff, &record.encode()?)?;
    Ok(())
}

/// Clear the marker [`begin_resume`] wrote, once the start is known to have
/// made no process (a refused approval, an adapter that could not launch):
/// the resume is open again and no outcome is recorded. A cleared marker is
/// acknowledged. If this write fails the marker stays and the handoff reads
/// `uncertain`.
///
/// # Errors
/// [`HandoffError::NotPreviewed`] for another agent's ref,
/// [`ResumeRefusal::Concluded`] with the outcome already recorded, and the
/// store's failures.
pub fn abandon_resume(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    plan: &ResumePlan,
) -> Result<(), HandoffError> {
    let mut record = claimed_record(ports, managed_ref, &plan.handoff)?;
    match record.resume {
        None => return Ok(()),
        Some(ResumeMark::Outcome(outcome)) => {
            return Err(ResumeRefusal::Concluded(outcome).into());
        }
        Some(ResumeMark::Starting) => {}
    }
    record.resume = None;
    ports
        .store
        .save(Role::Receiver, &plan.handoff, &record.encode()?)?;
    Ok(())
}

/// Record what became of a resume, derived from what the shell did
/// ([`ResumeEnd::outcome`]), and return it. The first outcome is final:
/// the same one again is acknowledged, another is refused. A `starting`
/// marker from [`begin_resume`] is replaced by a spawn's outcome; a cancel
/// is refused over it, as the start may already have made a process.
///
/// # Errors
/// [`HandoffError::NotPreviewed`] for another agent's ref,
/// [`ResumeRefusal::NotClaimed`] for a handoff not claimed here,
/// [`ResumeRefusal::Concluded`] with the outcome already recorded when it
/// is another one, and the store's failures.
pub fn record_resume(
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    end: ResumeEnd<'_>,
) -> Result<SwitchOutcome, HandoffError> {
    let handoff = end.handoff();
    let mut record = claimed_record(ports, managed_ref, handoff)?;
    if ports.store.terminal(Role::Receiver, handoff)? != Some(Terminal::Claimed) {
        return Err(ResumeRefusal::NotClaimed.into());
    }
    let outcome = end.outcome();
    match (record.resume, end) {
        (Some(ResumeMark::Outcome(existing)), _) if existing == outcome => return Ok(outcome),
        (Some(ResumeMark::Outcome(existing)), _) => {
            return Err(ResumeRefusal::Concluded(existing).into());
        }
        (Some(ResumeMark::Starting), ResumeEnd::Cancelled(_)) => {
            return Err(ResumeRefusal::Concluded(SwitchOutcome::Uncertain).into());
        }
        (Some(ResumeMark::Starting) | None, _) => {}
    }
    record.resume = Some(ResumeMark::Outcome(outcome));
    ports
        .store
        .save(Role::Receiver, handoff, &record.encode()?)?;
    Ok(outcome)
}
