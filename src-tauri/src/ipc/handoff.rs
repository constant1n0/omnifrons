//! The portable-work handoff's IPC commands (S2-S10 of
//! `odd/tasks/portable-work-handoff.md`; HTP-001), over the application
//! coordinators in `omnifrons_app::handoff`. Every command is `async` and
//! runs its Git and store work on the blocking pool; every answer is a
//! DTO (`crate::ipc::dto`) or a typed [`ShellError`] whose code is fixed
//! per refusal ([`handoff_error`]).
//!
//! # Commands
//!
//! Sender: `handoff_prepare` (the untracked and binary paths the user
//! opted in, S3), `handoff_approve`, `handoff_consent_check`,
//! `handoff_consent_grant` (the digest the user was shown, so a
//! configuration changed in between is refused), `handoff_confirm_public_remote`,
//! `handoff_publish`, `handoff_cancel`, `handoff_list_sent`. Receiver:
//! `handoff_list_remote`, `handoff_list_claimed` (the claimed handoffs
//! with their resume state, so a resume is offered after a restart too),
//! `handoff_receive_preview`, `handoff_claim` (an
//! optional worktree path; by default `<repo>-handoffs/<handoff-id>` beside
//! the repository), `handoff_cleanup_stale`. After a claim, the resume
//! (handoff-resume S3): `handoff_resume_prepare` previews it, validating
//! the handoff again from its received ref, `handoff_resume_start` makes
//! the claimed worktree the active workspace and spawns the target there
//! once the user approved it, and `handoff_resume_cancel` records
//! `aborted`; the outcome is recorded as the switch's is.
//!
//! The preview/apply pair is `handoff_prepare` then `handoff_approve`: the
//! handoff id is the plan id. Each prepare mints a new id whose record
//! holds the binding the preview showed (handoff, base, tree, manifest
//! digest), and approve rebuilds the candidate and refuses any drift from
//! it, so an approval only ever binds what was previewed under that id.
//!
//! # Repository and run state
//!
//! The repository is the active workspace, canonical as `WorkspaceRoot`
//! is; without one every command but `handoff_confirm_public_remote`
//! answers `workspace-unavailable`. `handoff_prepare` and
//! `handoff_approve` read the worktree, so each holds the shell's launch
//! slot for its whole run (`crate::adapter_state::RunTracker`): it is
//! refused `run-active` while a launch, a workspace pick, a switch step
//! or another handoff step holds it, and while a supervised process runs;
//! no launch or pick can start until it ends. The harness run handed to
//! `prepare` is read from the run tracker as the switch reads it: the
//! workspace's live run (whose end is not yet observed, so stop-first
//! refuses it `harness-not-stopped`), else its last finished run with the
//! terminal state its forwarder observed, else none.
//!
//! # Assumptions
//!
//! - The logical agent id (S5's ref component) is the active adapter's
//!   id, as the renderer names it to `handoff_prepare`: it must be one of
//!   the built-in adapters (`unknown-adapter`) and a valid
//!   `LogicalAgentId` (`invalid-request`). ADR-0005's agent definition id
//!   replaces it once definitions carry one.
//! - A launch refused while a handoff step holds the slot is answered
//!   with the switch's own wording ("a model switch is in progress"): the
//!   slot does not say which step holds it.
//! - A claim's worktree path must be absolute with no `.` or `..`
//!   component; the coordinator then refuses one inside the repository.
//!
//! # Memory (RSP-001, delivery 1)
//!
//! Memory sync is observed, never run. `handoff_prepare` takes a fresh
//! reading of the memory repository ([`observe_reading_with`]) when this device
//! has one configured, and the handoff carries it as an observed plane
//! (envelope 1.2); a configured device whose reading failed still sends an
//! observed `uncertain` plane with its reason. A device with no memory
//! repository configured sends no plane, exactly as before (envelope 1.1).
//! The sender is never blocked. `handoff_claim` takes a fresh reading too,
//! and refuses `memory-import-pending` while this device's own memory is
//! `stale`; any other reading, or none, claims as before.
//!
//! Delivery 2 adds the publication evidence to both readings (the path
//! `memory_status` takes, so a plane can be `current` with its watermark),
//! the sender's proposal to publish memory first when it is
//! `publication-pending` (never a block), and the receiver's watermark
//! check: a configured receiver claiming a handoff whose vector carries
//! a `current` watermark W is refused with the same code unless W is in its
//! local manifest and nothing is pending import (RSP-001-R9).
//!
//! # Paths and secrets
//!
//! The only paths that cross the wire are repository-relative ones
//! (HTP-001-R18), the claim's worktree (for display, as the workspace's
//! own path is) and, inside `git-failed`, Git's own message as the
//! adapter scrubbed it of secret-shaped values. Messages are fixed text.

use std::collections::HashSet;
use std::path::{Component, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use omnifrons_adapters::EngramCli;
use omnifrons_app::WorkspaceRoot;
use omnifrons_app::definition::DefinitionPorts;
use omnifrons_app::handoff::git_port::GitFailure;
use omnifrons_app::handoff::message::MessageError;
use omnifrons_app::handoff::record::{ReceivedRecord, SenderWatermark};
use omnifrons_app::handoff::{
    ClaimRequest, GitPortError, HandoffError, HandoffPorts, HarnessRun, InvalidHandoff,
    PlanRequest, PrepareRequest, RemoteRejection, ResumeEnd, ResumePlan, ResumeRefusal,
    ResumeRequest, ResumeState, StaleCleanup, approve_with_task, cancel, check_consent, claim,
    cleanup_stale, confirm_public_remote, discard_unreadable, grant_consent, inspect_release,
    list_claimed, list_remote, list_sent, plan_resume, prepare, prepare_resume, publish,
    receive_preview, record_resume, release_resume,
};
use omnifrons_app::handoff::{HandoffStoreError, Role, abandon_resume, begin_resume};
use omnifrons_app::launch_gate::GateDecision;
use omnifrons_app::switch::SwitchOutcome;
use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::candidate::{BindingPart, NotApprovable};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, LogicalAgentId, ManagedRef};
use omnifrons_domain::handoff::manifest::{Manifest, RepoPath};
use omnifrons_domain::handoff::remote::RemoteUrlError;
use omnifrons_domain::handoff::vector::{MemoryPlane, TaskError};
use omnifrons_domain::memory_sync::{
    ChunkId, ContinuityReason, ContinuityState, ManifestState, MemoryContinuity, MemoryProbe,
    derive_memory_continuity,
};
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_supervisor::TokioProcessSupervisor;
use tauri::{AppHandle, Manager as _};

use crate::adapter_state::{AdapterState, LaunchOrigin, RunTracker, SlotRefusal, SwitchTicket};
use crate::executable_state::ExecutableState;
use crate::handoff_state::HandoffShellState;
use crate::ipc::commands::{run_blocking, task_panicked, with_gate};
use crate::ipc::dto::{
    ApprovalIdDto, HANDOFF_DISCARD_SCHEMA, HANDOFF_GIT_MESSAGE_MAX_CHARS, HandoffApproveDto,
    HandoffCancelDto, HandoffClaimDto, HandoffClaimedListDto, HandoffCleanupDto, HandoffConfirmDto,
    HandoffConsentCheckDto, HandoffConsentDto, HandoffConsentGrantDto, HandoffDiscardDto,
    HandoffPrepareDto, HandoffPublishDto, HandoffReceivePreviewDto, HandoffRemoteListDto,
    HandoffResumeCancelDto, HandoffResumePrepareDto, HandoffResumeReleaseDto,
    HandoffResumeReleasePreviewDto, HandoffResumeResultDto, HandoffResumeStartDto,
    HandoffSentListDto, HarnessFrame, HarnessKindDto, ProcessIdDto, ShellError, ShellErrorCode,
    ShellErrorDetail, SwitchOutcomeTag, WorkspaceDto,
};
use crate::ipc::memory::{
    EngineFactory, PublicationEnv, observe_reading_with, observe_receiver, with_publication_env,
};
use crate::ipc::publication::RunActivity;
use crate::memory_state::MemorySetup;
use crate::outbox_state::OutboxState;

/// The most characters a remote name from the wire may hold.
const MAX_REMOTE_NAME_CHARS: usize = 255;

/// The refusal while a supervised process runs: the handoff is
/// stop-first (HTP :148).
fn process_running() -> ShellError {
    ShellError::new(
        ShellErrorCode::RunActive,
        "a run is still active; stop it before handing off",
    )
}

/// The `run-active` refusal of the launch slot for one handoff step.
pub(crate) fn slot_refused(refusal: SlotRefusal) -> ShellError {
    let message = match refusal {
        SlotRefusal::SwitchInProgress => {
            "a model switch or another handoff step is in progress; hand off once it has finished"
        }
        SlotRefusal::LaunchInFlight => "a run is being launched; hand off once it has stopped",
        SlotRefusal::WorkspaceChanging => {
            "the active workspace is changing; hand off once it is picked"
        }
        SlotRefusal::AppClosing => return crate::ipc::switch::app_closing(),
    };
    ShellError::new(ShellErrorCode::RunActive, message)
}

/// Take the launch slot for one handoff step.
fn begin_step(tracker: &RunTracker) -> Result<SwitchTicket, ShellError> {
    tracker.begin_switch().map_err(slot_refused)
}

/// The active workspace, or `workspace-unavailable`.
pub(crate) fn workspace_in(state: &AdapterState) -> Result<WorkspaceRoot, ShellError> {
    crate::lock_recovery::lock(&state.active_workspace, "active_workspace")
        .clone()
        .ok_or_else(|| {
            ShellError::new(
                ShellErrorCode::WorkspaceUnavailable,
                "no workspace has been picked yet; pick the repository to hand off",
            )
        })
}

/// The harness run of `workspace`, as the switch reads it: its live run,
/// whose end is not observed yet; else its last finished run, with the
/// terminal state the forwarder observed; else none.
pub(crate) fn harness_run(tracker: &RunTracker, workspace: &WorkspaceRoot) -> HarnessRun {
    if let Some(live) = tracker.latest_live_in(workspace) {
        return HarnessRun {
            run: Some(live.run_id),
            terminal: None,
            adapter: Some(live.adapter),
        };
    }
    tracker.last_finished_in(workspace).map_or(
        HarnessRun {
            run: None,
            terminal: None,
            adapter: None,
        },
        |finished| HarnessRun {
            run: Some(finished.run.run_id),
            terminal: finished.terminal,
            adapter: Some(finished.run.adapter),
        },
    )
}

fn invalid_request(message: &str) -> ShellError {
    ShellError::new(ShellErrorCode::InvalidRequest, message)
}

/// The logical agent of `adapter_id`, the active adapter (see the
/// module's assumptions).
///
/// # Errors
///
/// `unknown-adapter` outside the built-in set; `invalid-request` for an
/// id that is not a logical agent id.
pub(crate) fn parse_agent(adapter_id: &str) -> Result<LogicalAgentId, ShellError> {
    let adapter = AdapterId::parse(adapter_id).ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::UnknownAdapter,
            "the requested adapter is not recognized",
        )
    })?;
    LogicalAgentId::new(adapter.as_str())
        .map_err(|_| invalid_request("the adapter id is not a valid logical agent id"))
}

/// The paths the user opted in (S3), each a repository-relative path.
///
/// # Errors
///
/// `invalid-request` for a path that is not repository-relative, a path
/// named twice, or more paths than a manifest holds.
pub(crate) fn parse_selection(selected: Vec<String>) -> Result<Vec<RepoPath>, ShellError> {
    if selected.len() > Manifest::MAX_ENTRIES {
        return Err(invalid_request("too many paths are selected"));
    }
    let mut paths = Vec::with_capacity(selected.len());
    let mut seen = std::collections::BTreeSet::new();
    for text in selected {
        let path = RepoPath::new(text)
            .map_err(|_| invalid_request("a selected path is not repository-relative"))?;
        if !seen.insert(path.clone()) {
            return Err(invalid_request("a selected path is named twice"));
        }
        paths.push(path);
    }
    Ok(paths)
}

/// A handoff id from the wire.
pub(crate) fn parse_handoff_id(token: &str) -> Result<HandoffId, ShellError> {
    HandoffId::parse(token).map_err(|_| invalid_request("the handoff id is malformed"))
}

/// A managed ref from the wire.
pub(crate) fn parse_managed_ref(token: &str) -> Result<ManagedRef, ShellError> {
    ManagedRef::parse(token).map_err(|_| invalid_request("the handoff ref is malformed"))
}

/// A commit id from the wire.
pub(crate) fn parse_commit(token: &str) -> Result<GitObjectId, ShellError> {
    GitObjectId::parse(token).map_err(|_| invalid_request("the commit id is malformed"))
}

/// A consent digest from the wire: the hex `handoff_consent_check` gave.
pub(crate) fn parse_digest(token: &str) -> Result<Sha256Digest, ShellError> {
    Sha256Digest::from_hex(token).ok_or_else(|| invalid_request("the consent digest is malformed"))
}

/// A remote name from the wire: what `handoff_consent_check` named.
pub(crate) fn parse_remote(name: String) -> Result<String, ShellError> {
    let refused = name.is_empty()
        || name.chars().count() > MAX_REMOTE_NAME_CHARS
        || name.starts_with('-')
        || name.chars().any(|ch| ch.is_control() || ch.is_whitespace());
    if refused {
        return Err(invalid_request("the remote name is malformed"));
    }
    Ok(name)
}

/// A claim's worktree path from the wire: absolute, with no `.` or `..`
/// component, so the coordinator's inside-the-repository check compares
/// the path that will be used.
pub(crate) fn parse_worktree(path: Option<String>) -> Result<Option<PathBuf>, ShellError> {
    let Some(text) = path else {
        return Ok(None);
    };
    let path = PathBuf::from(&text);
    let normal = path
        .components()
        .all(|component| !matches!(component, Component::CurDir | Component::ParentDir));
    if text.contains('\0') || !path.is_absolute() || !normal {
        return Err(invalid_request(
            "the worktree path must be absolute, with no `.` or `..` component",
        ));
    }
    Ok(Some(path))
}

/// The token of the URL rule a refused remote breaks (S6).
const fn remote_rule(error: &RemoteUrlError) -> &'static str {
    match error {
        RemoteUrlError::Empty => "empty",
        RemoteUrlError::ControlOrWhitespace => "control-or-whitespace",
        RemoteUrlError::DisallowedScheme(_) => "disallowed-scheme",
        RemoteUrlError::RemoteHelper => "remote-helper",
        RemoteUrlError::LocalPath => "local-path",
        RemoteUrlError::CredentialInUrl => "credential-in-url",
        RemoteUrlError::MissingHost => "missing-host",
        RemoteUrlError::InvalidHost => "invalid-host",
        RemoteUrlError::MissingPath => "missing-path",
    }
}

/// The token of the check a received handoff failed (HTP-001-R4).
const fn invalid_reason(invalid: &InvalidHandoff) -> &'static str {
    match invalid {
        InvalidHandoff::Message(MessageError::Malformed) => "malformed-message",
        // A task refusal has its own code in `handoff_error`, before this
        // table; it is listed here only to keep the match exhaustive.
        InvalidHandoff::Message(MessageError::Envelope(_)) | InvalidHandoff::Task(_) => {
            "invalid-envelope"
        }
        InvalidHandoff::Message(MessageError::Manifest(_)) => "invalid-manifest",
        InvalidHandoff::RefMismatch => "ref-mismatch",
        InvalidHandoff::ParentMismatch => "parent-mismatch",
        InvalidHandoff::TreeMismatch => "tree-mismatch",
        InvalidHandoff::ProjectClaimMismatch => "project-claim-mismatch",
        InvalidHandoff::ManifestMismatch => "manifest-mismatch",
        InvalidHandoff::RefMoved => "ref-moved",
    }
}

/// The refusal of a task the R18 check rejects at approval: one fixed code
/// per reason, naming what to remove, never the task itself.
fn task_refusal(refused: TaskError) -> ShellError {
    use ShellErrorCode as Code;
    match refused {
        TaskError::Empty => invalid_request("the task is empty"),
        TaskError::TooLong => ShellError::new(
            Code::HandoffTaskTooLong,
            "the task is over 2048 bytes; shorten it",
        ),
        TaskError::ControlCharacter => ShellError::new(
            Code::HandoffTaskControlCharacter,
            "the task holds a control character; remove it",
        ),
        TaskError::SecretShaped => ShellError::new(
            Code::HandoffTaskSecretShaped,
            "the task holds a secret-shaped value; remove it",
        ),
        TaskError::AbsolutePath => ShellError::new(
            Code::HandoffTaskAbsolutePath,
            "the task names an absolute path; use a repository-relative one",
        ),
    }
}

/// The token of one approval binding part.
const fn binding_part(part: BindingPart) -> &'static str {
    match part {
        BindingPart::Handoff => "handoff",
        BindingPart::Base => "base",
        BindingPart::Tree => "tree",
        BindingPart::Manifest => "manifest",
    }
}

/// `text`, at most [`HANDOFF_GIT_MESSAGE_MAX_CHARS`] characters of it.
fn capped(text: &str) -> String {
    text.chars().take(HANDOFF_GIT_MESSAGE_MAX_CHARS).collect()
}

/// The typed error of a failed Git port call: `filter-driver-unsupported`
/// for a filter driver the adapter cannot turn off (S4's filter block,
/// L12), else `git-failed`. Both carry the kind and Git's scrubbed
/// message.
pub(crate) fn git_failed(error: &GitPortError) -> ShellError {
    let detail = ShellErrorDetail::HandoffGit {
        kind: error.kind.as_str(),
        git_message: capped(&error.detail),
    };
    let (code, message) = match error.kind {
        GitFailure::UnsupportedFilterDriver => (
            ShellErrorCode::FilterDriverUnsupported,
            "the handoff is blocked by a Git filter: a configured filter driver cannot be \
             turned off, so Git was not run",
        ),
        GitFailure::Authentication => (
            ShellErrorCode::GitFailed,
            "Git could not authenticate with the remote",
        ),
        GitFailure::RemoteUnavailable => {
            (ShellErrorCode::GitFailed, "the remote could not be reached")
        }
        GitFailure::TimedOut => (
            ShellErrorCode::GitFailed,
            "a Git call ran past its deadline",
        ),
        GitFailure::PathRefused => (
            ShellErrorCode::GitFailed,
            "a path changed while Git read it; prepare again",
        ),
        GitFailure::Failed => (ShellErrorCode::GitFailed, "a Git call failed"),
    };
    ShellError::with_detail(code, message, detail)
}

/// The typed IPC error of a handoff coordinator's error: one fixed code
/// and message per variant, a reason, state or consent in the detail.
#[allow(clippy::too_many_lines)] // one exhaustive table, an arm per variant
pub(crate) fn handoff_error(error: HandoffError) -> ShellError {
    use ShellErrorCode as Code;
    let reason = |code, message: &str, reason| {
        ShellError::with_detail(code, message, ShellErrorDetail::HandoffReason { reason })
    };
    let state = |code, message: &str, state| {
        ShellError::with_detail(code, message, ShellErrorDetail::HandoffState { state })
    };
    let consent = |code, message: &str, request: &omnifrons_app::handoff::ConsentRequest| {
        let consent = Box::new(HandoffConsentDto::from_request(request));
        ShellError::with_detail(code, message, ShellErrorDetail::HandoffConsent { consent })
    };
    match error {
        HandoffError::HarnessActive(unproven) => reason(
            Code::HarnessNotStopped,
            "the harness run is not proven stopped; stop it and let it end before handing off",
            unproven.as_str(),
        ),
        HandoffError::NotRepositoryRoot => ShellError::new(
            Code::NotRepositoryRoot,
            "the workspace is not the root of a Git worktree",
        ),
        HandoffError::ShallowRepository => ShellError::new(
            Code::ShallowRepository,
            "a shallow clone cannot hand off: its root commits are not the project's",
        ),
        HandoffError::NoUpstream => ShellError::new(
            Code::NoUpstream,
            "the current branch has no upstream remote to hand off through",
        ),
        HandoffError::RemoteRefused(rule) => reason(
            Code::RemoteRefused,
            "the remote is refused: only https and ssh URLs without a credential are allowed",
            remote_rule(&rule),
        ),
        HandoffError::ConsentNeeded(request) => consent(
            Code::ConsentNeeded,
            "Git needs your consent before it reaches this remote",
            &request,
        ),
        HandoffError::ConsentChanged(request) => consent(
            Code::ConsentChanged,
            "the remote's Git configuration changed since it was shown; review it again",
            &request,
        ),
        HandoffError::NotFound => {
            ShellError::new(Code::HandoffUnknown, "no handoff is recorded under that id")
        }
        HandoffError::Concluded(terminal) => state(
            Code::HandoffConcluded,
            "the handoff has already ended",
            terminal.as_str(),
        ),
        HandoffError::WrongState(current) => state(
            Code::HandoffWrongState,
            "the handoff's state does not allow this step",
            current.as_str(),
        ),
        HandoffError::NotApprovable(refusal) => {
            let (reason, path_blocks, repository_blocks) = match refusal {
                NotApprovable::Blocked { paths, repository } => ("blocked", paths, repository),
                NotApprovable::NoCandidate => ("no-candidate", 0, 0),
            };
            ShellError::with_detail(
                Code::HandoffNotApprovable,
                "the handoff cannot be approved while a block remains or without a candidate",
                ShellErrorDetail::HandoffNotApprovable {
                    reason,
                    path_blocks,
                    repository_blocks,
                },
            )
        }
        HandoffError::TaskRefused(refused) => task_refusal(refused),
        HandoffError::Drift(drift) => ShellError::with_detail(
            Code::HandoffDrift,
            "the candidate changed after the preview; prepare and approve it again",
            ShellErrorDetail::HandoffDrift {
                changed: drift.changed().iter().copied().map(binding_part).collect(),
            },
        ),
        HandoffError::NotApproved => ShellError::new(
            Code::HandoffNotApproved,
            "approve the handoff before publishing it",
        ),
        HandoffError::PublicRemoteNotConfirmed => ShellError::new(
            Code::PublicRemoteUnconfirmed,
            "confirm publishing this handoff to a possibly public remote first",
        ),
        HandoffError::PushRejected(rejection) => ShellError::with_detail(
            Code::PushRejected,
            "the remote refused the push; the handoff is kept for a retry",
            ShellErrorDetail::HandoffPushRejected {
                reason: rejection.as_str(),
                remote_message: match &rejection {
                    RemoteRejection::Refused(text) => Some(capped(text)),
                    RemoteRejection::NonFastForward | RemoteRejection::StaleLease => None,
                },
            },
        ),
        HandoffError::Uncertain(why) => reason(
            Code::HandoffUncertain,
            "the handoff is uncertain and needs review",
            why.as_str(),
        ),
        HandoffError::WorktreeChanged => ShellError::new(
            Code::WorktreeChanged,
            "the worktree changed while the candidate was built; prepare again",
        ),
        HandoffError::NotOnRemote => ShellError::new(
            Code::HandoffNotOnRemote,
            "the handoff is no longer on the remote",
        ),
        HandoffError::Invalid(InvalidHandoff::Task(refused)) => reason(
            Code::HandoffReceivedTaskRefused,
            "the handoff's task cannot travel; nothing was previewed or claimed",
            refused.as_str(),
        ),
        HandoffError::Invalid(invalid) => reason(
            Code::HandoffInvalid,
            "the handoff failed validation; nothing was previewed or claimed",
            invalid_reason(&invalid),
        ),
        HandoffError::ProjectMismatch => ShellError::new(
            Code::ProjectMismatch,
            "the handoff belongs to another project",
        ),
        HandoffError::WorktreePathRefused => ShellError::new(
            Code::WorktreePathRefused,
            "the worktree must be an absolute path outside the repository, and valid UTF-8",
        ),
        HandoffError::WorktreePathTaken => ShellError::new(
            Code::WorktreePathTaken,
            "another checkout is already at the worktree path",
        ),
        HandoffError::NotPreviewed => ShellError::new(
            Code::HandoffNotPreviewed,
            "preview the handoff before claiming it",
        ),
        HandoffError::NotStale => ShellError::new(
            Code::HandoffNotStale,
            "the handoff is not old enough to clean up",
        ),
        HandoffError::RecordCorrupt => ShellError::new(
            Code::HandoffRecordCorrupt,
            "the handoff record is malformed",
        ),
        HandoffError::Resume(refusal) => resume_refusal(refusal),
        HandoffError::Store(_) => ShellError::new(
            Code::HandoffStoreUnavailable,
            "the handoff store could not be read or written",
        ),
        HandoffError::Git(error) => git_failed(&error),
    }
}

/// The typed error of a refused resume. No message carries a path; a
/// concluded resume carries the outcome it already has, which stays.
fn resume_refusal(refusal: ResumeRefusal) -> ShellError {
    use ShellErrorCode as Code;
    match refusal {
        ResumeRefusal::NotClaimed => ShellError::new(
            Code::HandoffNotClaimed,
            "the handoff is not claimed on this device; claim it before resuming",
        ),
        ResumeRefusal::NoVector => ShellError::new(
            Code::HandoffNotResumable,
            "the handoff carries no state vector (envelope 1.0), so it cannot be resumed",
        ),
        ResumeRefusal::WorktreeMissing | ResumeRefusal::WorktreeUnreadable => ShellError::new(
            Code::HandoffWorktreeMissing,
            "the claimed worktree is missing or cannot be used as a workspace",
        ),
        ResumeRefusal::Concluded(outcome) => ShellError::with_detail(
            Code::HandoffResumeConcluded,
            "the resume has already concluded",
            ShellErrorDetail::CheckpointConcluded {
                outcome: outcome.into(),
            },
        ),
        ResumeRefusal::NotDiscardable => ShellError::new(
            Code::HandoffNotDiscardable,
            "only an unreadable handoff record can be discarded; the list is out of date",
        ),
        ResumeRefusal::NotReleasable => ShellError::new(
            Code::HandoffNotReleasable,
            "only a resume marked uncertain or still starting can be released",
        ),
        ResumeRefusal::ReleaseDrifted => ShellError::new(
            Code::HandoffReleaseDrifted,
            "the worktree changed since the release preview; preview it again",
        ),
        ResumeRefusal::ReleaseTooLarge => ShellError::new(
            Code::HandoffReleaseTooLarge,
            "the worktree's changes are too many or too large to release over; resolve them first",
        ),
        ResumeRefusal::Definition(error) => ShellError::from(error),
        ResumeRefusal::PromptTooLarge => ShellError::new(
            Code::PromptTooLarge,
            &format!(
                "the startup brief and the prompt together exceed the {} KiB prompt cap",
                AgentPrompt::MAX_BYTES / 1024
            ),
        ),
        ResumeRefusal::PromptContainsNul => ShellError::new(
            Code::InvalidRequest,
            "the composed prompt contains a NUL byte",
        ),
    }
}

/// The current UTC unix time in seconds (0 before the epoch).
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// What this device observed of its memory, as the handoff carries it
/// (RSP-001 S4f): a fresh reading, taken now, never a stored one.
///
/// A device with no memory repository configured observed nothing
/// ([`MemoryPlane::NotObserved`], envelope 1.1, as before). Any other
/// reading is an observation, an `uncertain` one included (the binary is
/// not approved, the status is unreadable, the version is unsupported): the
/// handoff says so rather than saying nothing. A configuration file that
/// exists but cannot be read is an observed `uncertain` `status-unreadable`:
/// the device is configured, only its memory cannot be observed. The plane
/// is built from the domain continuity, with no conversion that could fail.
///
/// Blocking: it may hash and run the approved Engram binary.
pub(crate) fn handoff_memory_plane(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    now: u64,
) -> MemoryPlane {
    // The configuration file is there but cannot be read: the device is
    // configured and its memory cannot be observed, which is an
    // observation (never an unconfigured device).
    let continuity = observe_reading_with(setup, executables, factory, env, now)
        .map_or_else(|_| unreadable_continuity(), |(_, continuity)| continuity);
    if continuity.reason() == ContinuityReason::NotConfigured {
        return MemoryPlane::NotObserved;
    }
    MemoryPlane::Observed(continuity)
}

/// [`handoff_memory_plane`] with the shell's own state, the real Engram
/// adapter and, when Git can be located, delivery 2's publication evidence
/// (the same path `memory_status` takes), so the plane can be `current`
/// with its watermark. Blocking.
fn observe_now(app: &AppHandle) -> MemoryPlane {
    with_publication_env(app, |env| {
        handoff_memory_plane(
            &app.state::<MemorySetup>(),
            &app.state::<ExecutableState>(),
            &EngramCli::new,
            env,
            unix_now(),
        )
    })
}

/// What this device's memory offers a claim (RSP-001-R9): its observed
/// plane, and, when they could be read, how many chunks wait to be imported
/// and the chunk ids of its local manifest.
pub(crate) struct ReceiverMemory {
    /// The plane, by the rule [`handoff_memory_plane`] applies.
    pub plane: MemoryPlane,
    /// Chunks waiting to be imported; `None` when it could not be read.
    pub pending_import: Option<u64>,
    /// The local manifest's chunk ids; `None` when they could not be read.
    pub local_chunks: Option<HashSet<ChunkId>>,
}

impl From<MemoryPlane> for ReceiverMemory {
    /// A plane with nothing read beside it.
    fn from(plane: MemoryPlane) -> Self {
        Self {
            plane,
            pending_import: None,
            local_chunks: None,
        }
    }
}

/// The receiver's fresh delivery-2 reading ([`observe_receiver`]), shaped
/// by the same rule as the sender's plane: a device with no memory
/// repository observed nothing, and a configuration that cannot be read is
/// an observed `uncertain` one.
///
/// Blocking: it may hash and run the approved Engram binary and run Git.
pub(crate) fn receiver_memory(
    setup: &MemorySetup,
    executables: &ExecutableState,
    factory: EngineFactory<'_>,
    env: Option<&PublicationEnv<'_>>,
    now: u64,
) -> ReceiverMemory {
    let Ok(reading) = observe_receiver(setup, executables, factory, env, now) else {
        return unreadable_plane().into();
    };
    if reading.continuity.reason() == ContinuityReason::NotConfigured {
        return MemoryPlane::NotObserved.into();
    }
    ReceiverMemory {
        plane: MemoryPlane::Observed(reading.continuity),
        pending_import: reading.pending_import,
        local_chunks: reading.local_chunks,
    }
}

/// What a configured device observed when its memory could not be read
/// at all: `uncertain`, `status-unreadable`.
fn unreadable_continuity() -> MemoryContinuity {
    derive_memory_continuity(MemoryProbe::Read {
        version: None,
        manifest: ManifestState::Absent,
        status: None,
    })
}

/// The observed plane of a memory reading that could not complete (a
/// panicked observation, a task that never reported): the observation
/// failed, so it is `uncertain`, never "not observed".
fn unreadable_plane() -> MemoryPlane {
    MemoryPlane::Observed(unreadable_continuity())
}

/// Run `reader`, a panic in it becoming [`unreadable_plane`].
///
/// The guard is `catch_unwind`, so the contract "a panic is an observed
/// `uncertain` plane" holds only with `panic = "unwind"`, the default (the
/// workspace sets no release profile). Under `panic = "abort"` a panic
/// aborts the whole app, so no wrong plane is ever recorded silently.
fn read_guarded(reader: MemoryReader) -> MemoryPlane {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(reader))
        .unwrap_or_else(|_| unreadable_plane())
}

/// [`observe_now`] on the blocking pool. A panicked observation or task
/// is an observed `uncertain` plane.
async fn observe_for_claim(app: &AppHandle) -> ReceiverMemory {
    let observer = app.clone();
    run_blocking(
        task_panicked(
            ShellErrorCode::HandoffStoreUnavailable,
            "the memory could not be observed",
        ),
        move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                with_publication_env(&observer, |env| {
                    receiver_memory(
                        &observer.state::<MemorySetup>(),
                        &observer.state::<ExecutableState>(),
                        &EngramCli::new,
                        env,
                        unix_now(),
                    )
                })
            }))
            .unwrap_or_else(|_| unreadable_plane().into())
        },
    )
    .await
    .unwrap_or_else(|_| {
        plane_after_task_failure(&app.state::<MemorySetup>(), &app.state::<ExecutableState>())
            .into()
    })
}

/// The plane of an observation whose blocking task failed to report (the
/// join error, not a panic caught inside it): decided without running
/// Engram, by the rule [`handoff_memory_plane`] applies. A device with no
/// memory configuration observed nothing; any other device, an unreadable
/// configuration included, observed an `uncertain` `status-unreadable`.
fn plane_after_task_failure(setup: &MemorySetup, executables: &ExecutableState) -> MemoryPlane {
    match setup.resolve(executables) {
        Ok(view) if view.target.is_none() => MemoryPlane::NotObserved,
        _ => unreadable_plane(),
    }
}

/// What `handoff_prepare` asks for, once validated.
pub(crate) struct PrepareInput {
    pub workspace: WorkspaceRoot,
    pub outbox: OutboxPath,
    pub agent: LogicalAgentId,
    pub selected: Vec<RepoPath>,
    /// What this device observed of its memory (see
    /// [`handoff_memory_plane`]), read by [`read_memory_for_prepare`]
    /// outside the launch slot and the ports.
    pub memory: MemoryPlane,
}

/// A deferred memory observation.
pub(crate) type MemoryReader = Box<dyn FnOnce() -> MemoryPlane + Send>;

/// The refusals of a prepare that cost nothing to check: a supervised
/// process runs (`run-active`), or the harness run is not proven stopped.
/// The coordinator refuses the second the same way; checking here keeps
/// the memory reading (which may run Engram) behind both.
///
/// # Errors
///
/// `run-active`; the mapped coordinator error, `harness-not-stopped`
/// among them.
fn prepare_refusals(
    activity: &(impl RunActivity + ?Sized),
    tracker: &RunTracker,
    workspace: &WorkspaceRoot,
) -> Result<HarnessRun, ShellError> {
    if activity.any_running() {
        return Err(process_running());
    }
    let harness = harness_run(tracker, workspace);
    harness
        .outcome()
        .map_err(|unproven| handoff_error(HandoffError::HarnessActive(unproven)))?;
    Ok(harness)
}

/// Read the memory plane a prepare of `workspace` carries: the cheap
/// refusals first, in a launch slot released before `reader` runs (the
/// reading may take as long as Engram's deadline, and no other handoff
/// step waits on it), then the reading, a panic in it an observed
/// `uncertain` plane. A refused prepare reads nothing.
///
/// # Errors
///
/// The slot's `run-active`, then [`prepare_refusals`]'s.
pub(crate) fn read_memory_for_prepare(
    activity: &(impl RunActivity + ?Sized),
    tracker: &RunTracker,
    workspace: &WorkspaceRoot,
    reader: MemoryReader,
) -> Result<(MemoryPlane, HarnessRun), ShellError> {
    let marker = {
        let _slot = begin_step(tracker)?;
        prepare_refusals(activity, tracker, workspace)?
    };
    Ok((read_guarded(reader), marker))
}

/// Read the memory for a prepare, then take the launch slot for it.
///
/// The reading runs with the slot released, so a run can start and end in
/// that window and change the memory the plane describes. The harness run
/// the cheap refusals saw is kept as a marker: when the slot is taken again
/// and the tracker's harness run is no longer that one, the reading is
/// stale and is taken once more. A second change refuses with `run-active`,
/// the code a busy slot gets; there is no loop.
///
/// # Errors
///
/// The refusals of [`read_memory_for_prepare`]; `run-active` when a run
/// started or ended again during the second reading, or the slot is taken.
pub(crate) fn read_memory_and_take_slot(
    activity: &(impl RunActivity + ?Sized),
    tracker: &RunTracker,
    workspace: &WorkspaceRoot,
    mut reader: impl FnMut() -> MemoryReader,
) -> Result<(SwitchTicket, MemoryPlane), ShellError> {
    let (mut memory, mut marker) = read_memory_for_prepare(activity, tracker, workspace, reader())?;
    for reread in [true, false] {
        let slot = begin_step(tracker)?;
        if harness_run(tracker, workspace) == marker {
            return Ok((slot, memory));
        }
        drop(slot);
        if !reread {
            break;
        }
        (memory, marker) = read_memory_for_prepare(activity, tracker, workspace, reader())?;
    }
    Err(process_running())
}

/// Prepare a handoff of `input.workspace` within the launch slot `_slot`
/// holds: refuse while a supervised process runs, then hand the harness
/// run the tracker holds to the stop-first coordinator.
///
/// # Errors
///
/// `run-active` while a process runs, before anything is read; the mapped
/// coordinator error ([`handoff_error`]), `harness-not-stopped` among
/// them. Blocks are not errors: the preview lists them.
pub(crate) fn prepare_for(
    activity: &(impl RunActivity + ?Sized),
    tracker: &RunTracker,
    _slot: &SwitchTicket,
    ports: &HandoffPorts<'_>,
    input: PrepareInput,
) -> Result<HandoffPrepareDto, ShellError> {
    let harness = prepare_refusals(activity, tracker, &input.workspace)?;
    let memory = input.memory;
    let propose_publish = memory
        .observed()
        .is_some_and(|seen| seen.state() == ContinuityState::PublicationPending);
    let request = PrepareRequest {
        repo: input.workspace.path().to_path_buf(),
        agent: input.agent,
        harness,
        outbox: input.outbox,
        selected: input.selected,
        memory,
    };
    let prepared = prepare(ports, request).map_err(handoff_error)?;
    Ok(HandoffPrepareDto::from_prepared(&prepared)
        .with_task(task_prefill(tracker, &input.workspace))
        .with_memory_proposal(propose_publish))
}

/// The task the panel prefills: the prompt of the run the handoff leaves
/// (the workspace's last finished one, the source the switch takes its
/// goal from), unchecked, or `None` when there was no run or its prompt
/// is blank. Prepare has already refused a live run.
fn task_prefill(tracker: &RunTracker, workspace: &WorkspaceRoot) -> Option<String> {
    let finished = tracker.last_finished_in(workspace)?;
    let prompt = finished.run.prompt.as_str();
    (!prompt.trim().is_empty()).then(|| prompt.to_string())
}

/// Approve the prepared `handoff` within the launch slot `_slot` holds:
/// the harness run the tracker holds must still be proven stopped, as for
/// prepare (a run may have started and ended since), then the candidate is
/// rebuilt and checked against the previewed binding. `task` is the edited
/// task the user approved: empty or `None` means no task; one the R18
/// check refuses answers its own code and records nothing.
///
/// # Errors
///
/// `run-active` while a process runs; `harness-not-stopped` when the
/// latest run is not proven stopped, before anything is rebuilt; the
/// mapped coordinator error (`handoff-task-too-long`,
/// `handoff-task-control-character`, `handoff-task-secret-shaped` and
/// `handoff-task-absolute-path` among them).
pub(crate) fn approve_for(
    activity: &(impl RunActivity + ?Sized),
    tracker: &RunTracker,
    _slot: &SwitchTicket,
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    handoff: &HandoffId,
    task: Option<&str>,
) -> Result<HandoffApproveDto, ShellError> {
    if activity.any_running() {
        return Err(process_running());
    }
    let run = harness_run(tracker, workspace);
    run.quiescence()
        .map_err(|unproven| handoff_error(HandoffError::HarnessActive(unproven)))?;
    let binding =
        approve_with_task(ports, workspace.path(), handoff, task, &run).map_err(handoff_error)?;
    Ok(HandoffApproveDto::from_binding(&binding))
}

/// Whether consent holds for the upstream remote, and what to show when
/// it does not (S6).
///
/// # Errors
///
/// The mapped coordinator error.
pub(crate) fn consent_check_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<HandoffConsentCheckDto, ShellError> {
    check_consent(ports, workspace.path())
        .map(|check| HandoffConsentCheckDto::from_check(&check))
        .map_err(handoff_error)
}

/// Grant consent for `remote`'s configuration as it was shown, `shown`
/// being the digest `handoff_consent_check` gave.
///
/// # Errors
///
/// `consent-changed`, with the configuration as it is now, when it
/// changed since; the mapped coordinator error.
pub(crate) fn consent_grant_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    remote: &str,
    shown: &Sha256Digest,
) -> Result<HandoffConsentGrantDto, ShellError> {
    grant_consent(ports, workspace.path(), remote, shown).map_err(handoff_error)?;
    Ok(HandoffConsentGrantDto {
        schema: "omnifrons.handoff-consent-grant/1".to_string(),
        remote: remote.to_string(),
    })
}

/// Confirm publishing `handoff` to a possibly public remote (R17).
pub(crate) fn confirm_for(
    ports: &HandoffPorts<'_>,
    handoff: &HandoffId,
) -> Result<HandoffConfirmDto, ShellError> {
    confirm_public_remote(ports, handoff).map_err(handoff_error)?;
    Ok(HandoffConfirmDto {
        schema: "omnifrons.handoff-confirm-public-remote/1".to_string(),
        handoff_id: handoff.as_str().to_string(),
    })
}

/// Publish (or resume publishing) the approved `handoff`.
pub(crate) fn publish_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    handoff: &HandoffId,
) -> Result<HandoffPublishDto, ShellError> {
    publish(ports, workspace.path(), handoff)
        .map(|published| HandoffPublishDto::from_published(&published))
        .map_err(handoff_error)
}

/// Cancel `handoff` before it is claimed.
pub(crate) fn cancel_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    handoff: &HandoffId,
) -> Result<HandoffCancelDto, ShellError> {
    cancel(ports, workspace.path(), handoff)
        .map(|cancelled| HandoffCancelDto::from_cancelled(handoff, &cancelled))
        .map_err(handoff_error)
}

/// The handoffs this device prepared in the workspace's project.
pub(crate) fn list_sent_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<HandoffSentListDto, ShellError> {
    list_sent(ports, workspace.path())
        .map(|sent| HandoffSentListDto::from_sent(&sent))
        .map_err(handoff_error)
}

/// The handoffs this device claimed in the workspace's project.
pub(crate) fn list_claimed_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<HandoffClaimedListDto, ShellError> {
    list_claimed(ports, workspace.path())
        .map(|claimed| HandoffClaimedListDto::from_claimed(&claimed))
        .map_err(handoff_error)
}

/// The upstream remote's handoff refs.
pub(crate) fn list_remote_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<HandoffRemoteListDto, ShellError> {
    list_remote(ports, workspace.path())
        .map(|listing| HandoffRemoteListDto::from_listing(&listing))
        .map_err(handoff_error)
}

/// Fetch, validate and preview `managed_ref`; the checkout is untouched.
pub(crate) fn receive_preview_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    managed_ref: &ManagedRef,
) -> Result<HandoffReceivePreviewDto, ShellError> {
    receive_preview(ports, workspace.path(), managed_ref)
        .map(|preview| HandoffReceivePreviewDto::from_preview(&preview))
        .map_err(handoff_error)
}

/// The receiver gates (RSP-001 R9, S4e). `memory` is the device's own
/// fresh reading, taken when the user claims.
///
/// Both apply only to a claim still to be made: a handoff that already
/// ended on this device (claimed: acknowledged as before; aborted: reported
/// as before) is left to the coordinator, as is one this device never
/// previewed. A device with no observation (none configured) is not gated.
///
/// 1. While this device's own memory is `stale`, the claim is refused
///    (`memory-import-pending`, "import memory first").
/// 2. When the sender's vector carried a `current` plane with watermark W,
///    the claim is refused with the same code unless W is among this
///    device's local manifest chunk ids and nothing is pending import. A
///    reading that could not establish either is a refusal, never a pass.
///
/// W is read from this device's own received record, where the preview
/// kept it: the claim makes no remote call and writes nothing. A record
/// from before the preview kept it holds no answer, and the claim is
/// refused with `handoff-not-previewed` ("preview again"), because a
/// watermark may have been there and delivery 1's rule would pass a
/// receiver that lacks it. A vector without a watermark keeps delivery 1's
/// rule: only `stale` refuses.
///
/// The terminal state is read only when a gate could refuse (`stale`, or a
/// watermark present or unrecorded). Any other observed device goes
/// straight to the coordinator, as at the baseline, so a store or record
/// error there surfaces through the coordinator.
fn require_memory_imported(
    ports: &HandoffPorts<'_>,
    handoff: &HandoffId,
    memory: &ReceiverMemory,
) -> Result<(), ShellError> {
    let Some(seen) = memory.plane.observed() else {
        return Ok(());
    };
    let stale = seen.state() == ContinuityState::Stale;
    let sender = if stale {
        None
    } else {
        match recorded_sender_watermark(ports, handoff)? {
            Some(SenderWatermark::Absent) | None => return Ok(()),
            recorded => recorded,
        }
    };
    match ports.store.terminal(Role::Receiver, handoff) {
        Ok(None) => {}
        // Ended already, or never previewed here: the coordinator answers.
        Ok(Some(_)) | Err(HandoffStoreError::NotFound) => return Ok(()),
        Err(error) => return Err(handoff_error(HandoffError::Store(error))),
    }
    if stale {
        return Err(ShellError::new(
            ShellErrorCode::MemoryImportPending,
            "import memory first",
        ));
    }
    let Some(SenderWatermark::Published(watermark)) = sender else {
        return Err(ShellError::new(
            ShellErrorCode::HandoffNotPreviewed,
            "preview the handoff again before claiming: this device's record of it does not say whether the sender's memory has to be imported first",
        ));
    };
    let imported = memory.pending_import == Some(0)
        && memory
            .local_chunks
            .as_ref()
            .is_some_and(|local| local.contains(&watermark));
    if imported {
        return Ok(());
    }
    Err(ShellError::new(
        ShellErrorCode::MemoryImportPending,
        "receive the memory first: pull and import it, so this device holds the memory chunk the handoff names",
    ))
}

/// The sender's watermark this device's preview recorded for `handoff`.
/// `None` when no record exists (never previewed): the claim itself reports
/// that.
///
/// A record that cannot be read or decoded is an error, never a pass: the
/// gate cannot tell whether a watermark was recorded, so a transient store
/// failure must not let a configured receiver claim past R9.
fn recorded_sender_watermark(
    ports: &HandoffPorts<'_>,
    handoff: &HandoffId,
) -> Result<Option<SenderWatermark>, ShellError> {
    let text = match ports.store.load(Role::Receiver, handoff) {
        Ok(text) => text,
        Err(HandoffStoreError::NotFound) => return Ok(None),
        Err(error) => return Err(handoff_error(HandoffError::Store(error))),
    };
    ReceivedRecord::decode(&text)
        .map(|record| Some(record.sender_watermark))
        .map_err(|_| handoff_error(HandoffError::Store(HandoffStoreError::Malformed)))
}

/// Claim the previewed `managed_ref` into a new worktree, unless this
/// device's own `memory` says an import is pending or lacks the sender's
/// watermark ([`require_memory_imported`]).
pub(crate) fn claim_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    managed_ref: ManagedRef,
    worktree: Option<PathBuf>,
    memory: &ReceiverMemory,
) -> Result<HandoffClaimDto, ShellError> {
    require_memory_imported(ports, managed_ref.handoff(), memory)?;
    let handoff_id = managed_ref.handoff().as_str().to_string();
    let request = ClaimRequest {
        repo: workspace.path().to_path_buf(),
        managed_ref,
        worktree,
    };
    let claimed = claim(ports, request).map_err(handoff_error)?;
    Ok(HandoffClaimDto {
        schema: "omnifrons.handoff-claim/1".to_string(),
        handoff_id,
        worktree_display_path: claimed.worktree.to_string_lossy().into_owned(),
        state: claimed.state.as_str(),
    })
}

/// Delete the stale `managed_ref` from the remote, under a lease on
/// `expected`.
pub(crate) fn cleanup_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    managed_ref: &ManagedRef,
    expected: &GitObjectId,
) -> Result<HandoffCleanupDto, ShellError> {
    let cleaned =
        cleanup_stale(ports, workspace.path(), managed_ref, expected).map_err(handoff_error)?;
    Ok(HandoffCleanupDto {
        schema: "omnifrons.handoff-cleanup/1".to_string(),
        managed_ref: managed_ref.to_string(),
        result: match cleaned {
            StaleCleanup::Deleted => "deleted",
            StaleCleanup::NotAtExpected => "not-at-expected",
        },
    })
}

/// The refusal while a supervised process runs: a resume changes the
/// active workspace and starts the only run there.
fn resume_process_running() -> ShellError {
    ShellError::new(
        ShellErrorCode::RunActive,
        "a run is still active; stop it before resuming",
    )
}

/// Preview a resume of the claimed `managed_ref` with `target`: the
/// handoff validated again from its received ref, the target checked over
/// the claimed worktree, and the brief the target would receive.
pub(crate) fn resume_prepare_for(
    ports: &HandoffPorts<'_>,
    definition: &DefinitionPorts<'_>,
    repo: &WorkspaceRoot,
    managed_ref: &ManagedRef,
    target: &AdapterId,
    chosen_host: Option<&str>,
) -> Result<HandoffResumePrepareDto, ShellError> {
    let request = ResumeRequest {
        repo: repo.path(),
        managed_ref,
        target,
        chosen_host,
    };
    prepare_resume(ports, definition, &request)
        .map(|preview| HandoffResumePrepareDto::from_preview(&preview, target))
        .map_err(handoff_error)
}

/// Plan the resume, refusing while a process runs: the claimed handoff
/// validated again, the worktree re-checked, the prompt composed. Records
/// nothing, so a resume with no outcome yet can be retried.
pub(crate) fn resume_plan_for(
    activity: &(impl RunActivity + ?Sized),
    ports: &HandoffPorts<'_>,
    repo: &WorkspaceRoot,
    managed_ref: &ManagedRef,
    target: AdapterId,
    prompt: AgentPrompt,
) -> Result<ResumePlan, ShellError> {
    if activity.any_running() {
        return Err(resume_process_running());
    }
    plan_resume(
        ports,
        &PlanRequest {
            repo: repo.path(),
            managed_ref,
            target,
            prompt,
        },
    )
    .map_err(handoff_error)
}

/// Show what releasing the `uncertain` resume of `managed_ref` would clear
/// and the worktree as it is now, refusing while a process runs. Records
/// nothing.
pub(crate) fn resume_release_preview_for(
    activity: &(impl RunActivity + ?Sized),
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
) -> Result<HandoffResumeReleasePreviewDto, ShellError> {
    if activity.any_running() {
        return Err(release_process_running());
    }
    inspect_release(ports, managed_ref)
        .map(|view| HandoffResumeReleasePreviewDto::from_view(&view))
        .map_err(handoff_error)
}

/// Release the resume of `managed_ref` the user confirmed after the
/// preview that showed the worktree with digest `worktree_digest`. Refused
/// while a process runs, then unless `confirmed`, before the store is
/// read; refused again when the worktree no longer matches the preview.
pub(crate) fn resume_release_for(
    activity: &(impl RunActivity + ?Sized),
    ports: &HandoffPorts<'_>,
    managed_ref: &ManagedRef,
    worktree_digest: &str,
    confirmed: bool,
) -> Result<HandoffResumeReleaseDto, ShellError> {
    if activity.any_running() {
        return Err(release_process_running());
    }
    if !confirmed {
        return Err(ShellError::new(
            ShellErrorCode::HandoffReleaseUnconfirmed,
            "releasing a resume needs your explicit confirmation",
        ));
    }
    let state = Sha256Digest::from_hex(worktree_digest)
        .filter(|digest| digest.to_hex() == worktree_digest)
        .ok_or_else(|| invalid_request("the previewed worktree digest is not a SHA-256 digest"))?;
    release_resume(ports, managed_ref, &state)
        .map(|released| HandoffResumeReleaseDto::from_release(managed_ref.handoff(), released))
        .map_err(handoff_error)
}

/// Set the unreadable received row `handoff` aside (claimed, or previewed
/// and flagged by the remote list, which also needs this project's remote
/// to advertise it), judged again under the locks: its record and marker move to the store's `discarded` folder.
/// The worktree and the received ref are never touched.
pub(crate) fn discard_unreadable_for(
    ports: &HandoffPorts<'_>,
    workspace: &WorkspaceRoot,
    handoff: &HandoffId,
) -> Result<HandoffDiscardDto, ShellError> {
    discard_unreadable(ports, workspace.path(), handoff)
        .map(|()| HandoffDiscardDto {
            schema: HANDOFF_DISCARD_SCHEMA.to_string(),
            handoff_id: handoff.as_str().to_string(),
        })
        .map_err(handoff_error)
}

/// The refusal of a release while any process runs.
fn release_process_running() -> ShellError {
    ShellError::new(
        ShellErrorCode::RunActive,
        "a run is still active; stop it before releasing a resume",
    )
}

/// What the shell spawns a resume's target with, read from its plan.
#[derive(Debug, Clone)]
pub(crate) struct ResumeLaunch {
    /// The claimed worktree: the active workspace once activated.
    pub worktree: WorkspaceRoot,
    /// The adapter to spawn.
    pub target: AdapterId,
    /// The brief, then the user's prompt.
    pub prompt: AgentPrompt,
    /// The worktree moved or changed: held for review unless started anyway.
    pub uncertain: bool,
}

impl ResumeLaunch {
    pub(crate) fn from_plan(plan: &ResumePlan) -> Self {
        Self {
            worktree: plan.worktree().clone(),
            target: plan.target().clone(),
            prompt: plan.prompt().clone(),
            uncertain: matches!(plan.state(), ResumeState::Uncertain(_)),
        }
    }
}

/// What a concluded resume step answers: the active workspace after it
/// (`None` when nothing changed) and what became of the spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeConcluded {
    pub workspace: Option<WorkspaceDto>,
    pub result: HandoffResumeResultDto,
}

/// A step of a resume that touches the store or the gate, boxed so the
/// start's generics stay readable. It is `Send`, as the command's future is.
pub(crate) type StepFuture<T = ()> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, ShellError>> + Send>>;

/// The steps one start runs, in the order [`conclude_resume`] runs them.
pub(crate) struct ResumeSteps<Preflight, Begin, Activate, Spawn, Record, Clear> {
    /// The launch gate's non-mutating checks (the approval), before anything
    /// changes: a predictable refusal changes nothing.
    pub preflight: Preflight,
    /// Writes the `starting` marker ahead of the spawn.
    pub begin: Begin,
    /// Makes the claimed worktree the active workspace.
    pub activate: Activate,
    /// Spawns the target.
    pub spawn: Spawn,
    /// Records the spawn's outcome, told whether a process started.
    pub record: Record,
    /// Clears the marker when no process was made.
    pub clear: Clear,
}

/// Whether `code` is known to come before any process exists, traced
/// through `spawn_harness` and `spawn_adapter_harness` and their `From`
/// impls: the adapter and prompt checks (`unknown-adapter`,
/// `prompt-too-large`, `invalid-request`), the active workspace
/// (`workspace-unavailable`), the launch gate's denials (`unapproved`,
/// `revoked`, `shadowed-path`, `changed-since-approval`, and a failed probe's
/// `probe-failed`, `not-executable`, `too-large`) and its store
/// (`approval-store-unavailable`), the adapter's own launch plan
/// (`secret-shaped-env`, `prompt-not-typeable`, and the defensive
/// `invalid-request` and `workspace-unavailable`), the run subdirectory
/// (`outbox-unavailable`), the launch slot (`run-active`) and the launch
/// gate a close shuts (`app-closing`, refused before the ticket is taken).
///
/// It is the only list: every other code, an unknown or a future one
/// included, counts as "a process may exist". That includes the
/// supervisor's `spawn-failed`, whose no-pid path comes after the child
/// exists, `launch-timed-out`, `launch-panicked` and the subscription's
/// codes. The resume is then recorded `uncertain` and its marker stays.
const fn precedes_any_process(code: ShellErrorCode) -> bool {
    matches!(
        code,
        ShellErrorCode::UnknownAdapter
            | ShellErrorCode::PromptTooLarge
            | ShellErrorCode::InvalidRequest
            | ShellErrorCode::WorkspaceUnavailable
            | ShellErrorCode::Unapproved
            | ShellErrorCode::Revoked
            | ShellErrorCode::ShadowedPath
            | ShellErrorCode::ChangedSinceApproval
            | ShellErrorCode::ProbeFailed
            | ShellErrorCode::NotExecutable
            | ShellErrorCode::TooLarge
            | ShellErrorCode::ApprovalStoreUnavailable
            | ShellErrorCode::SecretShapedEnv
            | ShellErrorCode::PromptNotTypeable
            | ShellErrorCode::OutboxUnavailable
            | ShellErrorCode::RunActive
            | ShellErrorCode::AppClosing
    )
}

/// Check, mark, activate the claimed worktree, spawn the target there, and
/// record what became of the resume, within the launch slot `slot` holds.
///
/// The order is the resume's safety. An uncertain plan with
/// `start_anyway` false changes and spawns nothing and records nothing:
/// the user decides. Otherwise `preflight` runs the gate's non-mutating
/// checks first, so a predictable refusal changes nothing; `begin` writes
/// the `starting` marker ahead of the spawn, so an outcome lost after a
/// successful spawn still refuses a second resume; `activate` makes the
/// worktree the active workspace through the existing workspace change,
/// with its guards (a refusal clears the marker and is the step's error);
/// `spawn` is handed the target, the composed prompt and the launch's
/// origin, which carries `goal` and a share of `slot`, as a switch's
/// restart does ([`crate::ipc::switch::conclude_restart`]).
///
/// A spawn that fails with a code that [`precedes_any_process`] is not a
/// terminal outcome: `clear` puts the marker back to none, nothing is
/// recorded, and the refusal is reported as
/// [`HandoffResumeResultDto::NotStarted`] with the workspace, which stays
/// the worktree, so the user can try again. If `clear` fails the marker
/// stays, so the resume is not open: it is recorded `uncertain` like any
/// other failure, and never reported as one to retry. Every other failure,
/// and a success, go through `record`; an outcome that cannot be recorded
/// is reported `uncertain`, never `claimed`.
///
/// # Errors
///
/// `preflight`'s, `begin`'s and `activate`'s refusals, with nothing spawned.
pub(crate) async fn conclude_resume<Preflight, Begin, Activate, Spawn, SpawnFut, Record, Clear>(
    launch: ResumeLaunch,
    start_anyway: bool,
    slot: SwitchTicket,
    goal: AgentPrompt,
    steps: ResumeSteps<Preflight, Begin, Activate, Spawn, Record, Clear>,
) -> Result<ResumeConcluded, ShellError>
where
    Preflight: FnOnce() -> StepFuture,
    Begin: FnOnce() -> StepFuture,
    Activate: FnOnce(&WorkspaceRoot) -> Result<WorkspaceDto, ShellError>,
    Spawn: FnOnce(AdapterId, AgentPrompt, LaunchOrigin) -> SpawnFut,
    SpawnFut: std::future::Future<Output = Result<ProcessIdDto, ShellError>>,
    Record: FnOnce(bool) -> StepFuture<SwitchOutcome>,
    Clear: FnOnce() -> StepFuture,
{
    let slot = std::sync::Arc::new(slot);
    if launch.uncertain && !start_anyway {
        return Ok(ResumeConcluded {
            workspace: None,
            result: HandoffResumeResultDto::NeedsReview,
        });
    }
    let ResumeSteps {
        preflight,
        begin,
        activate,
        spawn,
        record,
        clear,
    } = steps;
    preflight().await?;
    begin().await?;
    let workspace = match activate(&launch.worktree) {
        Ok(workspace) => workspace,
        Err(error) => {
            clear_marker(clear).await;
            return Err(error);
        }
    };
    let origin = slot.origin(goal);
    let spawned = spawn(launch.target, launch.prompt, origin).await;
    let reopened = match &spawned {
        Err(error) if precedes_any_process(error.code) => clear_marker(clear).await,
        _ => false,
    };
    let result = match spawned {
        Err(error) if reopened => HandoffResumeResultDto::NotStarted { error },
        spawned => {
            let outcome = match record(spawned.is_ok()).await {
                Ok(outcome) => SwitchOutcomeTag::from(outcome),
                Err(error) => {
                    tracing::warn!(
                        code = ?error.code,
                        "a resume outcome could not be recorded; it is reported uncertain"
                    );
                    SwitchOutcomeTag::Uncertain
                }
            };
            match spawned {
                Ok(process) => HandoffResumeResultDto::Started { outcome, process },
                Err(error) => HandoffResumeResultDto::SpawnFailed { outcome, error },
            }
        }
    };
    Ok(ResumeConcluded {
        workspace: Some(workspace),
        result,
    })
}

/// Put the `starting` marker back to none; whether it was. A failure
/// leaves it, which the next resume reads as `uncertain`.
async fn clear_marker<Clear>(clear: Clear) -> bool
where
    Clear: FnOnce() -> StepFuture,
{
    match clear().await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                code = ?error.code,
                "the resume marker could not be cleared; the handoff reads uncertain"
            );
            false
        }
    }
}

/// The active workspace of `app`'s shell state.
fn workspace(app: &AppHandle) -> Result<WorkspaceRoot, ShellError> {
    workspace_in(&app.state::<AdapterState>())
}

/// Run `work` over the handoff's ports on the blocking pool, Git located
/// there on first use, as one step: no other handoff step runs meanwhile
/// ([`HandoffShellState::step`]).
///
/// # Errors
///
/// `git-unavailable`, `work`'s own errors, and `handoff-store-unavailable`
/// naming `what` when the task panicked: it may have stopped partway, and
/// a retry resumes every step it journaled.
async fn with_ports<T, Work>(
    app: AppHandle,
    what: &'static str,
    work: Work,
) -> Result<T, ShellError>
where
    Work: FnOnce(&HandoffPorts<'_>) -> Result<T, ShellError> + Send + 'static,
    T: Send + 'static,
{
    run_blocking(
        task_panicked(ShellErrorCode::HandoffStoreUnavailable, what),
        move || app.state::<HandoffShellState>().step(work),
    )
    .await?
}

/// Prepare a handoff of the active workspace (S2): the candidate built
/// from worktree bytes in a temporary index, every path classified, and
/// `prepared` recorded when a candidate was built. `adapter_id` is the
/// active adapter (the logical agent); `selected` the untracked and binary
/// paths the user opted in (S3).
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `unknown-adapter`, `invalid-request`, `run-active` (the slot is taken
/// or a process runs), `workspace-unavailable`, the outbox policy's error,
/// `git-unavailable`, [`handoff_error`]'s codes, and
/// `handoff-store-unavailable` when its task panicked.
#[tauri::command]
pub async fn handoff_prepare(
    app: AppHandle,
    adapter_id: String,
    selected: Vec<String>,
) -> Result<HandoffPrepareDto, ShellError> {
    use omnifrons_app::outbox_policy::OutboxPolicyStore as _;
    crate::ipc::vault::require_usable(&app).await?;
    let agent = parse_agent(&adapter_id)?;
    let selected = parse_selection(selected)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let workspace = workspace(&app)?;
    let policy = app.state::<OutboxState>().policy_store.load(&workspace)?;
    let outbox = policy.outbox().clone();
    let supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
    // The reading may run Engram: it is taken outside the launch slot and
    // the ports, after the cheap refusals, on the blocking pool. The slot is
    // taken again afterwards, and the reading is repeated once if a run came
    // and went meanwhile.
    let (slot, memory) = {
        let (observer, tracker, supervisor, workspace) = (
            app.clone(),
            tracker.clone(),
            supervisor.clone(),
            workspace.clone(),
        );
        run_blocking(
            task_panicked(
                ShellErrorCode::HandoffStoreUnavailable,
                "the handoff could not be prepared",
            ),
            move || {
                read_memory_and_take_slot(&supervisor, &tracker, &workspace, || {
                    let observer = observer.clone();
                    Box::new(move || observe_now(&observer))
                })
            },
        )
        .await??
    };
    with_ports(app, "the handoff could not be prepared", move |ports| {
        let input = PrepareInput {
            workspace,
            outbox,
            agent,
            selected,
            memory,
        };
        prepare_for(&supervisor, &tracker, &slot, ports, input)
    })
    .await
}

/// Approve the prepared handoff `handoff_id` (the plan id): the harness
/// run must still be proven stopped, then the candidate is rebuilt, and
/// refused while a block remains or on any drift from the preview. `task`
/// is the edited task that travels, or `null` for none.
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `invalid-request`, `run-active`, `workspace-unavailable`,
/// `git-unavailable`, [`handoff_error`]'s codes (`harness-not-stopped`,
/// `handoff-not-approvable`, `handoff-drift` and the four
/// `handoff-task-*` refusals among them),
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_approve(
    app: AppHandle,
    handoff_id: String,
    task: Option<String>,
) -> Result<HandoffApproveDto, ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
    let handoff = parse_handoff_id(&handoff_id)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let slot = begin_step(&tracker)?;
    let workspace = workspace(&app)?;
    let supervisor = app.state::<TokioProcessSupervisor>().inner().clone();
    with_ports(app, "the handoff could not be approved", move |ports| {
        approve_for(
            &supervisor,
            &tracker,
            &slot,
            ports,
            &workspace,
            &handoff,
            task.as_deref(),
        )
    })
    .await
}

/// Whether consent holds for the upstream remote's current Git
/// configuration (S6), and what to show when it does not.
///
/// # Errors
///
/// `workspace-unavailable`, `git-unavailable`, [`handoff_error`]'s codes
/// (`no-upstream`, `remote-refused`), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_consent_check(app: AppHandle) -> Result<HandoffConsentCheckDto, ShellError> {
    let workspace = workspace(&app)?;
    with_ports(app, "the consent could not be checked", move |ports| {
        consent_check_for(ports, &workspace)
    })
    .await
}

/// Grant consent for `remote`'s configuration as it was shown: `digest`
/// is the hex `handoff_consent_check` gave.
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// `consent-changed` when the configuration changed since it was shown,
/// [`handoff_error`]'s other codes, `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_consent_grant(
    app: AppHandle,
    remote: String,
    digest: String,
) -> Result<HandoffConsentGrantDto, ShellError> {
    let remote = parse_remote(remote)?;
    let shown = parse_digest(&digest)?;
    let workspace = workspace(&app)?;
    with_ports(app, "the consent could not be granted", move |ports| {
        consent_grant_for(ports, &workspace, &remote, &shown)
    })
    .await
}

/// Confirm publishing `handoff_id` to a remote that may be public
/// (HTP-001-R17). Only the store is written: no workspace is needed.
///
/// # Errors
///
/// `invalid-request`, `git-unavailable`, [`handoff_error`]'s codes,
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_confirm_public_remote(
    app: AppHandle,
    handoff_id: String,
) -> Result<HandoffConfirmDto, ShellError> {
    let handoff = parse_handoff_id(&handoff_id)?;
    with_ports(
        app,
        "the public remote could not be confirmed",
        move |ports| confirm_for(ports, &handoff),
    )
    .await
}

/// Publish the approved `handoff_id`, resuming from its journal: the
/// commit, the create-only local ref, the exact non-forced push, then
/// `published-unverified` (S5).
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// [`handoff_error`]'s codes (`consent-needed`, `public-remote-unconfirmed`,
/// `push-rejected`, `handoff-uncertain`...), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_publish(
    app: AppHandle,
    handoff_id: String,
) -> Result<HandoffPublishDto, ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
    let handoff = parse_handoff_id(&handoff_id)?;
    let workspace = workspace(&app)?;
    with_ports(app, "the handoff could not be published", move |ports| {
        publish_for(ports, &workspace, &handoff)
    })
    .await
}

/// Cancel `handoff_id` before it is claimed: the remote ref deleted under
/// a lease, then the local ref, then `aborted` (S8).
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// [`handoff_error`]'s codes, `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_cancel(
    app: AppHandle,
    handoff_id: String,
) -> Result<HandoffCancelDto, ShellError> {
    let handoff = parse_handoff_id(&handoff_id)?;
    let workspace = workspace(&app)?;
    with_ports(app, "the handoff could not be cancelled", move |ports| {
        cancel_for(ports, &workspace, &handoff)
    })
    .await
}

/// The handoffs this device prepared in the active workspace's project.
///
/// # Errors
///
/// `workspace-unavailable`, `git-unavailable`, [`handoff_error`]'s codes,
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_list_sent(app: AppHandle) -> Result<HandoffSentListDto, ShellError> {
    let workspace = workspace(&app)?;
    with_ports(app, "the sent handoffs could not be listed", move |ports| {
        list_sent_for(ports, &workspace)
    })
    .await
}

/// The handoffs this device claimed in the active workspace's project,
/// each with its resume state and whether its worktree is still there.
///
/// # Errors
///
/// `workspace-unavailable`, `git-unavailable`, [`handoff_error`]'s codes,
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_list_claimed(app: AppHandle) -> Result<HandoffClaimedListDto, ShellError> {
    let workspace = workspace(&app)?;
    with_ports(
        app,
        "the claimed handoffs could not be listed",
        move |ports| list_claimed_for(ports, &workspace),
    )
    .await
}

/// The upstream remote's handoff refs, the stale ones marked (S8).
///
/// # Errors
///
/// `workspace-unavailable`, `git-unavailable`, [`handoff_error`]'s codes
/// (`consent-needed` among them), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_list_remote(app: AppHandle) -> Result<HandoffRemoteListDto, ShellError> {
    let workspace = workspace(&app)?;
    with_ports(
        app,
        "the remote handoffs could not be listed",
        move |ports| list_remote_for(ports, &workspace),
    )
    .await
}

/// Fetch `managed_ref` into the private namespace, validate and preview
/// it (S7); the checkout is untouched.
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// [`handoff_error`]'s codes (`handoff-invalid`, `project-mismatch`,
/// `handoff-not-on-remote`...), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_receive_preview(
    app: AppHandle,
    managed_ref: String,
) -> Result<HandoffReceivePreviewDto, ShellError> {
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let workspace = workspace(&app)?;
    with_ports(app, "the handoff could not be previewed", move |ports| {
        receive_preview_for(ports, &workspace, &managed_ref)
    })
    .await
}

/// Claim the previewed `managed_ref` (S7, an explicit user action): a new
/// worktree detached at the handoff commit, at `worktree` or by default
/// `<repo>-handoffs/<handoff-id>` beside the repository, then the remote
/// ref deleted under a lease (S8).
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// [`handoff_error`]'s codes (`handoff-not-previewed`,
/// `worktree-path-refused`, `worktree-path-taken`, `handoff-uncertain`...),
/// `memory-import-pending` (this device's own memory is `stale`; nothing
/// was created or changed), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_claim(
    app: AppHandle,
    managed_ref: String,
    worktree: Option<String>,
) -> Result<HandoffClaimDto, ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let worktree = parse_worktree(worktree)?;
    let workspace = workspace(&app)?;
    let memory = observe_for_claim(&app).await;
    with_ports(app, "the handoff could not be claimed", move |ports| {
        claim_for(ports, &workspace, managed_ref.clone(), worktree, &memory)
    })
    .await
}

/// Delete a stale handoff ref (older than 7 days, S8) from the remote,
/// under a lease on `commit`, the one the listing showed.
///
/// # Errors
///
/// `invalid-request`, `workspace-unavailable`, `git-unavailable`,
/// [`handoff_error`]'s codes (`handoff-not-stale`...),
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_cleanup_stale(
    app: AppHandle,
    managed_ref: String,
    commit: String,
) -> Result<HandoffCleanupDto, ShellError> {
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let expected = parse_commit(&commit)?;
    let workspace = workspace(&app)?;
    with_ports(
        app,
        "the stale handoff could not be cleaned up",
        move |ports| cleanup_for(ports, &workspace, &managed_ref, &expected),
    )
    .await
}

/// Preview a resume of the claimed handoff `managed_ref` with
/// `target_adapter`: the handoff validated again from its received ref,
/// the target checked over the claimed worktree, and the startup brief,
/// which says the memory did not travel. Approving the resume makes the
/// claimed worktree the active workspace (`changesActiveWorkspace`).
/// Nothing is started, recorded or changed.
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `invalid-request`, `unknown-adapter`, `workspace-unavailable`,
/// `git-unavailable`, [`handoff_error`]'s codes (`handoff-not-claimed`,
/// `handoff-not-resumable`, `handoff-worktree-missing`,
/// `handoff-invalid` with `ref-moved`, `handoff-resume-concluded`...),
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_resume_prepare(
    app: AppHandle,
    managed_ref: String,
    target_adapter: String,
    chosen_host: Option<String>,
) -> Result<HandoffResumePrepareDto, ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let target = parse_target(&target_adapter)?;
    if chosen_host.as_deref().is_some_and(host_is_malformed) {
        return Err(invalid_request("the host holds a control character"));
    }
    let repo = workspace(&app)?;
    with_ports(app, "the resume could not be prepared", move |ports| {
        let tree = omnifrons_adapters::FsDefinitionTree::from_environment();
        let hasher = omnifrons_adapters::Sha2Hasher::new();
        let definition = DefinitionPorts {
            tree: &tree,
            hasher: &hasher,
        };
        resume_prepare_for(
            ports,
            &definition,
            &repo,
            &managed_ref,
            &target,
            chosen_host.as_deref(),
        )
    })
    .await
}

/// Resume the claimed handoff `managed_ref` with `target_adapter`: plan it
/// (validated again from the received ref, the worktree re-checked, the
/// prompt composed with the brief), then, unless the plan is uncertain and
/// `start_anyway` is false, make the claimed worktree the active workspace
/// through the existing workspace change and spawn the target there
/// through `harness_spawn`'s own launch path with `approval`, streaming
/// over `on_frame` like any run, and record the outcome. Held for review,
/// nothing changes and nothing is recorded.
///
/// First refused with `vault-blocked` while the Markdown vault is checking,
/// blocked or unavailable (S3), before anything is read or written.
///
/// # Errors
///
/// `invalid-request`, `unknown-adapter`, the prompt's own errors,
/// `workspace-unavailable`, `run-active` while the slot is taken or a
/// process runs (nothing activated or spawned), the launch gate's denials
/// before anything changes, [`handoff_error`]'s codes with nothing
/// spawned, and `handoff-store-unavailable` when the plan's task panicked.
/// A spawn that fails is not an error: the payload carries it, `uncertain`
/// when a process may have existed, or `not-started` (nothing recorded, the
/// resume open, the worktree still active) when none did.
#[tauri::command]
#[allow(clippy::too_many_lines)] // one resume: plan, preflight, begin, activate, spawn, record
pub async fn handoff_resume_start(
    app: AppHandle,
    managed_ref: String,
    target_adapter: String,
    prompt: String,
    approval: ApprovalIdDto,
    start_anyway: bool,
    on_frame: tauri::ipc::Channel<HarnessFrame>,
) -> Result<HandoffResumeStartDto, ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let target = parse_target(&target_adapter)?;
    let prompt = AgentPrompt::new(prompt)?;
    // The target's goal: the user's prompt, not the brief composed with it.
    let goal = prompt.clone();
    let tracker = app.state::<AdapterState>().runs.clone();
    let slot = begin_step(&tracker)?;
    let repo = workspace(&app)?;
    let plan_app = app.clone();
    let plan_ref = managed_ref.clone();
    let plan = crate::ipc::commands::with_supervisor(
        app.clone(),
        task_panicked(
            ShellErrorCode::HandoffStoreUnavailable,
            "the resume could not be planned",
        ),
        move |supervisor| {
            let supervisor: &TokioProcessSupervisor = supervisor;
            plan_app
                .state::<HandoffShellState>()
                .step(|ports| resume_plan_for(supervisor, ports, &repo, &plan_ref, target, prompt))
        },
    )
    .await??;
    let launch = ResumeLaunch::from_plan(&plan);
    let steps = ResumeSteps {
        preflight: || -> StepFuture {
            let app = app.clone();
            Box::pin(async move {
                let decision = with_gate(
                    app,
                    task_panicked(
                        ShellErrorCode::ApprovalStoreUnavailable,
                        "the approval could not be checked",
                    ),
                    move |gate| gate.decide(approval.into()),
                )
                .await?;
                match decision {
                    GateDecision::Allowed { .. } => Ok(()),
                    GateDecision::Denied(reason) => Err(ShellError::from(reason)),
                }
            })
        },
        begin: || -> StepFuture {
            let (plan, managed_ref) = (plan.clone(), managed_ref.clone());
            Box::pin(with_ports(
                app.clone(),
                "the resume could not be marked as starting",
                move |ports| begin_resume(ports, &managed_ref, &plan).map_err(handoff_error),
            ))
        },
        activate: |worktree: &WorkspaceRoot| {
            Ok(crate::ipc::commands::activate_workspace(
                &app.state::<AdapterState>(),
                &app.state::<OutboxState>(),
                &app.state::<crate::publication_state::PublicationState>(),
                &app.state::<std::sync::Arc<crate::wrong_root_state::WrongRootState>>(),
                worktree.clone(),
            ))
        },
        spawn: |adapter: AdapterId, prompt: AgentPrompt, origin| {
            let kind = HarnessKindDto::Adapter {
                adapter_id: adapter.as_str().to_string(),
                approval_id: approval,
                prompt: prompt.as_str().to_string(),
            };
            // `launch_harness` owns `origin` for the whole launch, so a
            // late launch keeps the slot. The workspace it reads is the
            // worktree just activated.
            crate::ipc::commands::spawn_harness(app.clone(), kind, on_frame, origin)
        },
        record: |started| -> StepFuture<SwitchOutcome> {
            let (plan, managed_ref) = (plan.clone(), managed_ref.clone());
            Box::pin(with_ports(
                app.clone(),
                "the resume outcome could not be recorded",
                move |ports| {
                    let end = if started {
                        ResumeEnd::Spawned(&plan)
                    } else {
                        ResumeEnd::SpawnFailed(&plan)
                    };
                    record_resume(ports, &managed_ref, end).map_err(handoff_error)
                },
            ))
        },
        clear: || -> StepFuture {
            let (plan, managed_ref) = (plan.clone(), managed_ref.clone());
            Box::pin(with_ports(
                app.clone(),
                "the resume marker could not be cleared",
                move |ports| abandon_resume(ports, &managed_ref, &plan).map_err(handoff_error),
            ))
        },
    };
    let concluded = conclude_resume(launch, start_anyway, slot, goal, steps).await?;
    Ok(HandoffResumeStartDto::from_plan(
        &plan,
        concluded.workspace,
        concluded.result,
    ))
}

/// Show what releasing the `uncertain` resume of `managed_ref` would clear
/// and the worktree's current commit and changes. Takes the launch slot
/// like the resume's start, so a release cannot race a start. Records
/// nothing.
///
/// # Errors
///
/// `invalid-request`, `run-active` while the slot is taken or a process
/// runs, `workspace-unavailable`, [`handoff_error`]'s codes
/// (`handoff-not-releasable`, `handoff-not-claimed`,
/// `handoff-worktree-missing`...), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_resume_release_preview(
    app: AppHandle,
    managed_ref: String,
) -> Result<HandoffResumeReleasePreviewDto, ShellError> {
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let _slot = begin_step(&tracker)?;
    workspace(&app)?;
    let step_app = app.clone();
    crate::ipc::commands::with_supervisor(
        app,
        task_panicked(
            ShellErrorCode::HandoffStoreUnavailable,
            "the release could not be previewed",
        ),
        move |supervisor| {
            let supervisor: &TokioProcessSupervisor = supervisor;
            step_app
                .state::<HandoffShellState>()
                .step(|ports| resume_release_preview_for(supervisor, ports, &managed_ref))
        },
    )
    .await?
}

/// Release the `uncertain` (or unfinished) resume of `managed_ref` after
/// the user confirmed it: the mark is cleared so the handoff can be
/// resumed again with its normal approval, and the release is recorded
/// with the mark it cleared. `worktree_digest` is the preview's; a
/// worktree whose commit or changes differ from it is refused.
///
/// # Errors
///
/// `invalid-request`, `run-active` while the slot is taken or a process
/// runs, `handoff-release-unconfirmed` unless `confirmed` is true,
/// `handoff-release-drifted`, [`handoff_error`]'s codes
/// (`handoff-not-releasable`...), `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_resume_release(
    app: AppHandle,
    managed_ref: String,
    worktree_digest: String,
    confirmed: bool,
) -> Result<HandoffResumeReleaseDto, ShellError> {
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let _slot = begin_step(&tracker)?;
    workspace(&app)?;
    let step_app = app.clone();
    crate::ipc::commands::with_supervisor(
        app,
        task_panicked(
            ShellErrorCode::HandoffStoreUnavailable,
            "the resume could not be released",
        ),
        move |supervisor| {
            let supervisor: &TokioProcessSupervisor = supervisor;
            step_app.state::<HandoffShellState>().step(|ports| {
                resume_release_for(supervisor, ports, &managed_ref, &worktree_digest, confirmed)
            })
        },
    )
    .await?
}

/// Set an unreadable received record aside (a claimed row, or a previewed
/// handoff the remote list flags) after the user confirmed it: its
/// record and terminal marker move to the app data's `discarded` folder,
/// where they can be recovered by hand. Takes the launch slot and the step
/// lock like a release, and judges the row again under them. Never touches
/// the worktree or the received ref, so `handoff_id` is not a managed ref.
///
/// # Errors
///
/// `invalid-request`, `run-active` while the slot is taken,
/// `workspace-unavailable`, `handoff-not-discardable` when the row is no
/// longer an unreadable received record (or a never-claimed one this
/// project's remote does not advertise), `git-unavailable`,
/// [`handoff_error`]'s remote codes (`consent-needed` among them),
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_discard_unreadable(
    app: AppHandle,
    handoff_id: String,
) -> Result<HandoffDiscardDto, ShellError> {
    let handoff = parse_handoff_id(&handoff_id)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let _slot = begin_step(&tracker)?;
    let workspace = workspace(&app)?;
    with_ports(app, "the handoff could not be discarded", move |ports| {
        discard_unreadable_for(ports, &workspace, &handoff)
    })
    .await
}

/// Cancel a resume before any spawn: records `aborted`. Nothing is
/// activated or started.
///
/// # Errors
///
/// `invalid-request`, `run-active` while the slot is taken,
/// [`handoff_error`]'s codes (`handoff-not-claimed`,
/// `handoff-resume-concluded` with the existing outcome, which stays),
/// `handoff-store-unavailable`.
#[tauri::command]
pub async fn handoff_resume_cancel(
    app: AppHandle,
    managed_ref: String,
) -> Result<HandoffResumeCancelDto, ShellError> {
    let managed_ref = parse_managed_ref(&managed_ref)?;
    let tracker = app.state::<AdapterState>().runs.clone();
    let _slot = begin_step(&tracker)?;
    let handoff = managed_ref.handoff().clone();
    with_ports(app, "the resume could not be cancelled", move |ports| {
        let outcome = record_resume(ports, &managed_ref, ResumeEnd::Cancelled(&handoff))
            .map_err(handoff_error)?;
        Ok(HandoffResumeCancelDto {
            schema: "omnifrons.handoff-resume-cancel/1".to_string(),
            handoff_id: handoff.as_str().to_string(),
            outcome: outcome.into(),
        })
    })
    .await
}

/// A built-in adapter from the wire, or `unknown-adapter`.
fn parse_target(token: &str) -> Result<AdapterId, ShellError> {
    AdapterId::parse(token).ok_or_else(|| {
        ShellError::new(
            ShellErrorCode::UnknownAdapter,
            "the requested adapter is not recognized",
        )
    })
}

/// Whether `host` holds a control character or a line or paragraph
/// separator, as `switch_prepare` refuses it.
fn host_is_malformed(host: &str) -> bool {
    host.chars()
        .any(|ch| ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}')
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use omnifrons_adapters::git_cli::{GitCliOptions, GitEnv};
    use omnifrons_adapters::{FsHandoffStore, GitCli, Sha2Hasher};
    use omnifrons_app::handoff::git_port::GitFailure;
    use omnifrons_app::handoff::{
        ConsentRequest, GitPortError, HandoffError, HandoffPorts, HandoffStoreError,
        InvalidHandoff, PrepareRequest, RemoteRejection, Terminal, UncertainReason, prepare,
    };
    use omnifrons_app::{ProcessId, ProcessTerminalState, WorkspaceRoot};
    use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
    use omnifrons_domain::executable::Sha256Digest;
    use omnifrons_domain::handoff::candidate::{ApprovalBinding, NotApprovable};
    use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, ManifestDigest};
    use omnifrons_domain::handoff::remote::RemoteUrlError;
    use omnifrons_domain::handoff::state::HandoffState;
    use omnifrons_domain::handoff::vector::{
        AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector, TaskError,
    };
    use omnifrons_domain::outbox::{OutboxPath, RunId};
    use omnifrons_domain::switch_checkpoint::Unproven;
    use serde_json::{Value, json};

    use super::{
        PrepareInput, approve_for, begin_step, consent_check_for, consent_grant_for, git_failed,
        handoff_error, harness_run, parse_agent, parse_commit, parse_digest, parse_handoff_id,
        parse_managed_ref, parse_remote, parse_selection, parse_worktree, prepare_for,
        prepare_refusals, slot_refused, workspace_in,
    };
    use crate::adapter_state::{AdapterState, RunTracker, SlotRefusal, TrackedRun};
    use crate::executable_state::SystemClock;
    use crate::ipc::dto::{HANDOFF_GIT_MESSAGE_MAX_CHARS, ShellError, ShellErrorCode};
    use crate::ipc::publication::RunActivity;

    fn json_of(value: &impl serde::Serialize) -> Value {
        serde_json::to_value(value).expect("serialization must succeed")
    }

    /// No supervised process is running.
    struct Idle;

    impl RunActivity for Idle {
        fn any_running(&self) -> bool {
            false
        }
    }

    /// A supervised process is running.
    struct Busy;

    impl RunActivity for Busy {
        fn any_running(&self) -> bool {
            true
        }
    }

    fn oid(fill: char) -> GitObjectId {
        GitObjectId::parse(&fill.to_string().repeat(40)).expect("object id")
    }

    fn handoff_id() -> HandoffId {
        HandoffId::new(1_790_000_000, [1, 2, 3, 4, 5, 6, 7, 8]).expect("handoff id")
    }

    fn digest(fill: u8) -> Sha256Digest {
        Sha256Digest([fill; 32])
    }

    /// Every coordinator error answers its own fixed code, and the detail
    /// carries its token, state, consent or counts; no message holds the
    /// error's own text.
    #[test]
    #[allow(clippy::too_many_lines)] // one table of cases
    fn every_handoff_error_answers_its_code_and_detail() {
        let request = ConsentRequest {
            remote: "origin".to_string(),
            url: "https://example.invalid/repo.git".to_string(),
            findings: vec![omnifrons_app::handoff::ConfigFindingView {
                scope: "local".to_string(),
                key: "credential.helper".to_string(),
                value: Some("store".to_string()),
                execution_capable: true,
            }],
            digest: digest(0xab),
        };
        let consent = json!({
            "consent": {
                "remote": "origin",
                "url": "https://example.invalid/repo.git",
                "findings": [{
                    "scope": "local",
                    "key": "credential.helper",
                    "value": "store",
                    "class": "execution-capable",
                }],
                "digest": "ab".repeat(32),
            }
        });
        let approved = ApprovalBinding::new(
            handoff_id(),
            oid('a'),
            oid('b'),
            ManifestDigest::from_sha256(digest(1)),
        );
        let rebuilt = ApprovalBinding::new(
            handoff_id(),
            oid('a'),
            oid('c'),
            ManifestDigest::from_sha256(digest(2)),
        );
        let drift = approved
            .check(&rebuilt)
            .expect_err("the tree and manifest differ");
        let cases: Vec<(HandoffError, &str, Value)> = vec![
            (
                HandoffError::HarnessActive(Unproven::DescendantsUnproven),
                "harness-not-stopped",
                json!({ "reason": "descendants-unproven" }),
            ),
            (
                HandoffError::NotRepositoryRoot,
                "not-repository-root",
                Value::Null,
            ),
            (
                HandoffError::ShallowRepository,
                "shallow-repository",
                Value::Null,
            ),
            (HandoffError::NoUpstream, "no-upstream", Value::Null),
            (
                HandoffError::RemoteRefused(RemoteUrlError::DisallowedScheme("file".into())),
                "remote-refused",
                json!({ "reason": "disallowed-scheme" }),
            ),
            (
                HandoffError::RemoteRefused(RemoteUrlError::CredentialInUrl),
                "remote-refused",
                json!({ "reason": "credential-in-url" }),
            ),
            (
                HandoffError::ConsentNeeded(Box::new(request.clone())),
                "consent-needed",
                consent.clone(),
            ),
            (
                HandoffError::ConsentChanged(Box::new(request)),
                "consent-changed",
                consent,
            ),
            (HandoffError::NotFound, "handoff-unknown", Value::Null),
            (
                HandoffError::Concluded(Terminal::Claimed),
                "handoff-concluded",
                json!({ "state": "claimed" }),
            ),
            (
                HandoffError::WrongState(HandoffState::PublishedUnverified),
                "handoff-wrong-state",
                json!({ "state": "published-unverified" }),
            ),
            (
                HandoffError::NotApprovable(NotApprovable::Blocked {
                    paths: 2,
                    repository: 1,
                }),
                "handoff-not-approvable",
                json!({ "reason": "blocked", "pathBlocks": 2, "repositoryBlocks": 1 }),
            ),
            (
                HandoffError::NotApprovable(NotApprovable::NoCandidate),
                "handoff-not-approvable",
                json!({ "reason": "no-candidate", "pathBlocks": 0, "repositoryBlocks": 0 }),
            ),
            (
                HandoffError::Drift(drift),
                "handoff-drift",
                json!({ "changed": ["tree", "manifest"] }),
            ),
            (
                HandoffError::NotApproved,
                "handoff-not-approved",
                Value::Null,
            ),
            (
                HandoffError::PublicRemoteNotConfirmed,
                "public-remote-unconfirmed",
                Value::Null,
            ),
            (
                HandoffError::PushRejected(RemoteRejection::Refused("hook declined".into())),
                "push-rejected",
                json!({ "reason": "refused", "remoteMessage": "hook declined" }),
            ),
            (
                HandoffError::PushRejected(RemoteRejection::StaleLease),
                "push-rejected",
                json!({ "reason": "stale-lease" }),
            ),
            (
                HandoffError::Uncertain(UncertainReason::ClaimRaced),
                "handoff-uncertain",
                json!({ "reason": "claim-raced" }),
            ),
            (
                HandoffError::WorktreeChanged,
                "worktree-changed",
                Value::Null,
            ),
            (
                HandoffError::NotOnRemote,
                "handoff-not-on-remote",
                Value::Null,
            ),
            (
                HandoffError::Invalid(InvalidHandoff::RefMoved),
                "handoff-invalid",
                json!({ "reason": "ref-moved" }),
            ),
            (
                HandoffError::Invalid(InvalidHandoff::Message(
                    omnifrons_app::handoff::message::MessageError::Malformed,
                )),
                "handoff-invalid",
                json!({ "reason": "malformed-message" }),
            ),
            (
                HandoffError::ProjectMismatch,
                "project-mismatch",
                Value::Null,
            ),
            (
                HandoffError::WorktreePathRefused,
                "worktree-path-refused",
                Value::Null,
            ),
            (
                HandoffError::WorktreePathTaken,
                "worktree-path-taken",
                Value::Null,
            ),
            (
                HandoffError::TaskRefused(TaskError::TooLong),
                "handoff-task-too-long",
                Value::Null,
            ),
            (
                HandoffError::TaskRefused(TaskError::ControlCharacter),
                "handoff-task-control-character",
                Value::Null,
            ),
            (
                HandoffError::TaskRefused(TaskError::SecretShaped),
                "handoff-task-secret-shaped",
                Value::Null,
            ),
            (
                HandoffError::TaskRefused(TaskError::AbsolutePath),
                "handoff-task-absolute-path",
                Value::Null,
            ),
            (
                HandoffError::Invalid(InvalidHandoff::Task(TaskError::SecretShaped)),
                "handoff-received-task-refused",
                json!({ "reason": "secret-shaped" }),
            ),
            (
                HandoffError::Invalid(InvalidHandoff::Task(TaskError::AbsolutePath)),
                "handoff-received-task-refused",
                json!({ "reason": "absolute-path" }),
            ),
            (
                HandoffError::NotPreviewed,
                "handoff-not-previewed",
                Value::Null,
            ),
            (HandoffError::NotStale, "handoff-not-stale", Value::Null),
            (
                HandoffError::RecordCorrupt,
                "handoff-record-corrupt",
                Value::Null,
            ),
            (
                HandoffError::Store(HandoffStoreError::Unavailable),
                "handoff-store-unavailable",
                Value::Null,
            ),
            (
                HandoffError::Git(GitPortError::new(
                    GitFailure::TimedOut,
                    "git push timed out",
                )),
                "git-failed",
                json!({ "kind": "timed-out", "gitMessage": "git push timed out" }),
            ),
        ];
        for (error, code, detail) in cases {
            let text = error.to_string();
            let wire = json_of(&handoff_error(error));
            assert_eq!(wire["code"], json!(code), "{text}");
            assert_eq!(
                wire.get("detail").cloned().unwrap_or(Value::Null),
                detail,
                "{text}"
            );
            let message = wire["message"].as_str().expect("message");
            assert!(!message.is_empty(), "{code}");
            for dynamic in [
                "origin",
                "example.invalid",
                "file",
                "hook declined",
                "git push",
            ] {
                assert!(!message.contains(dynamic), "{code}: {message}");
            }
        }
    }

    /// L12: a filter driver the adapter cannot turn off is S4's filter
    /// block, its own code, never a generic Git failure.
    #[test]
    fn an_unsupported_filter_driver_is_its_own_refusal() {
        let error = GitPortError::new(
            GitFailure::UnsupportedFilterDriver,
            "filter driver \"a=b\" cannot be turned off for this call, so it was refused",
        );
        let wire = json_of(&handoff_error(HandoffError::Git(error)));
        assert_eq!(wire["code"], json!("filter-driver-unsupported"));
        assert_eq!(wire["detail"]["kind"], json!("unsupported-filter-driver"));
        assert!(
            wire["message"]
                .as_str()
                .is_some_and(|message| message.contains("filter")),
            "{wire}"
        );
    }

    /// Git's scrubbed message is capped, and stays out of the fixed text.
    #[test]
    fn a_git_message_is_capped_and_kept_out_of_the_message() {
        let long = "x".repeat(HANDOFF_GIT_MESSAGE_MAX_CHARS + 50);
        let wire = json_of(&git_failed(&GitPortError::new(GitFailure::Failed, long)));
        assert_eq!(wire["code"], json!("git-failed"));
        assert_eq!(wire["message"], json!("a Git call failed"));
        let carried = wire["detail"]["gitMessage"].as_str().expect("git message");
        assert_eq!(carried.chars().count(), HANDOFF_GIT_MESSAGE_MAX_CHARS);
    }

    /// A slot held by a launch, a pick, a switch step or another handoff
    /// step refuses a handoff step `run-active`, in handoff words.
    #[test]
    fn a_taken_launch_slot_refuses_a_handoff_step_run_active() {
        for refusal in [
            SlotRefusal::SwitchInProgress,
            SlotRefusal::LaunchInFlight,
            SlotRefusal::WorkspaceChanging,
        ] {
            let error = slot_refused(refusal);
            assert_eq!(error.code, ShellErrorCode::RunActive);
            assert!(error.message.contains("hand off"), "{}", error.message);
        }
        let tracker = RunTracker::default();
        let held = begin_step(&tracker).expect("the first step takes the slot");
        let refused = begin_step(&tracker).expect_err("the slot is held");
        assert_eq!(refused.code, ShellErrorCode::RunActive);
        drop(held);
        assert!(begin_step(&tracker).is_ok(), "the slot is free again");
    }

    /// Without an active workspace every repository command is refused
    /// `workspace-unavailable`.
    #[test]
    fn no_active_workspace_answers_workspace_unavailable() {
        let state = AdapterState::new();
        let error = workspace_in(&state).expect_err("no workspace");
        assert_eq!(error.code, ShellErrorCode::WorkspaceUnavailable);
    }

    /// Wire inputs are validated before any work: a malformed one is
    /// `invalid-request`, an adapter outside the built-in set
    /// `unknown-adapter`.
    #[test]
    fn wire_inputs_are_validated() {
        let code = |result: Result<(), ShellError>| result.expect_err("refused").code;
        let invalid = ShellErrorCode::InvalidRequest;
        assert_eq!(
            parse_agent("claude-code").expect("agent").as_str(),
            "claude-code"
        );
        assert_eq!(
            code(parse_agent("nope").map(drop)),
            ShellErrorCode::UnknownAdapter
        );
        assert_eq!(code(parse_handoff_id("nope").map(drop)), invalid);
        assert!(parse_handoff_id(handoff_id().as_str()).is_ok());
        assert_eq!(
            code(parse_managed_ref("refs/heads/main").map(drop)),
            invalid
        );
        let managed = format!("refs/omnifrons/handoffs/claude-code/{}", handoff_id());
        assert!(parse_managed_ref(&managed).is_ok());
        assert_eq!(code(parse_commit("abc").map(drop)), invalid);
        assert_eq!(code(parse_digest("abc").map(drop)), invalid);
        assert!(parse_digest(&"0f".repeat(32)).is_ok());
        for remote in ["", "-origin", "or igin", "a\nb"] {
            assert_eq!(code(parse_remote(remote.to_string()).map(drop)), invalid);
        }
        assert_eq!(
            parse_remote("origin".to_string()).expect("remote"),
            "origin"
        );
        for selected in [vec!["../x"], vec!["/abs"], vec!["a.txt", "a.txt"]] {
            let selected = selected.into_iter().map(String::from).collect();
            assert_eq!(code(parse_selection(selected).map(drop)), invalid);
        }
        assert_eq!(
            parse_selection(vec!["b.txt".into(), "a.txt".into()])
                .expect("selection")
                .iter()
                .map(omnifrons_domain::handoff::manifest::RepoPath::as_str)
                .collect::<Vec<_>>(),
            ["b.txt", "a.txt"]
        );
        assert_eq!(parse_worktree(None).expect("default"), None);
        let absolute = std::env::temp_dir().join("handoff-worktree");
        let parent = std::env::temp_dir().join("x").join("..").join("y");
        for refused in ["relative/path".to_string(), parent.display().to_string()] {
            assert_eq!(code(parse_worktree(Some(refused)).map(drop)), invalid);
        }
        assert_eq!(
            parse_worktree(Some(absolute.display().to_string())).expect("absolute"),
            Some(absolute)
        );
    }

    fn tracked(workspace: &WorkspaceRoot, run: &str) -> TrackedRun {
        TrackedRun {
            process: ProcessId(4242),
            run_id: RunId::new(run).expect("run id"),
            adapter: AdapterId::parse("claude-code").expect("adapter"),
            prompt: AgentPrompt::new("fix the parser").expect("prompt"),
            workspace: workspace.clone(),
        }
    }

    /// The harness run is read from the tracker as the switch reads it:
    /// none, the live run with no terminal state, or the last finished run
    /// with the state its forwarder observed.
    #[test]
    fn the_harness_run_is_read_from_the_tracker() {
        let scratch = Scratch::new("harness-run");
        let workspace = scratch.workspace();
        let tracker = RunTracker::default();
        let none = harness_run(&tracker, &workspace);
        assert_eq!((none.run, none.terminal, none.adapter), (None, None, None));
        let run = tracked(&workspace, "run-1790000000-0-1");
        tracker.record_live(run.clone());
        let live = harness_run(&tracker, &workspace);
        assert_eq!((live.run, live.terminal), (Some(run.run_id.clone()), None));
        assert_eq!(
            live.adapter,
            Some(run.adapter.clone()),
            "the run's own adapter"
        );
        let exited = ProcessTerminalState::Exited { code: Some(0) };
        tracker.record_finished(&run.run_id, Some(exited));
        let finished = harness_run(&tracker, &workspace);
        assert_eq!(finished.adapter, Some(run.adapter.clone()));
        assert_eq!(
            (finished.run, finished.terminal),
            (Some(run.run_id), Some(exited))
        );
        assert!(harness_run(&tracker, &workspace).quiescence().is_ok());
    }

    /// The shell's cheap pre-check repeats the coordinator's harness
    /// refusal, so both must answer the same code for every run state the
    /// pre-check covers: a live run, a finished run whose end was not
    /// observed, and one whose descendants are unproven.
    #[test]
    fn the_shell_precheck_refuses_with_the_coordinators_code() {
        let scratch = Scratch::new("precheck-parity");
        scratch.init(&[("a.txt", "a\n")]);
        scratch.write("a.txt", "changed\n");
        let workspace = scratch.workspace();
        let real = scratch.ports();
        let unproven = [
            ("live", None, false),
            ("finished, end not observed", None, true),
            (
                "finished, orphan risk",
                Some(ProcessTerminalState::OrphanRiskUncertain),
                true,
            ),
        ];
        for (label, terminal, finished) in unproven {
            let tracker = RunTracker::default();
            let run = tracked(&workspace, "run-1790000000-0-3");
            tracker.record_live(run.clone());
            if finished {
                tracker.record_finished(&run.run_id, terminal);
            }
            let precheck = prepare_refusals(&Idle, &tracker, &workspace)
                .expect_err("the precheck refuses an unproven run");
            let coordinator = prepare(
                &real.ports(),
                PrepareRequest {
                    repo: workspace.path().to_path_buf(),
                    agent: parse_agent("claude-code").expect("agent"),
                    harness: harness_run(&tracker, &workspace),
                    outbox: OutboxPath::default_path(),
                    selected: Vec::new(),
                    memory: MemoryPlane::NotObserved,
                },
            )
            .map(|_| ())
            .expect_err("the coordinator refuses the same run");
            assert_eq!(
                precheck.code,
                handoff_error(coordinator).code,
                "{label}: the two refusals differ"
            );
            assert_eq!(precheck.code, ShellErrorCode::HarnessNotStopped, "{label}");
        }
        // And the proven cases pass both.
        let tracker = RunTracker::default();
        assert!(prepare_refusals(&Idle, &tracker, &workspace).is_ok());
    }

    /// A temporary root holding a repository, a sandboxed `HOME` and the
    /// app data directory, removed on drop. Neither the test-side `git`
    /// nor the adapter reads the user's global configuration.
    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "omnifrons-handoff-ipc-{}-{label}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            for dir in ["home", "xdg", "scratch", "data", "repo"] {
                std::fs::create_dir_all(root.join(dir)).expect("scratch dir");
            }
            Self { root }
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn workspace(&self) -> WorkspaceRoot {
            WorkspaceRoot::new(self.repo()).expect("workspace")
        }

        fn data(&self) -> PathBuf {
            self.root.join("data")
        }

        fn write(&self, path: &str, bytes: &str) {
            std::fs::write(self.repo().join(path), bytes).expect("write");
        }

        fn git(&self, args: &[&str]) {
            let output = Command::new("git")
                .current_dir(self.repo())
                .env("HOME", self.root.join("home"))
                .env("USERPROFILE", self.root.join("home"))
                .env("XDG_CONFIG_HOME", self.root.join("xdg"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .args(["-c", "init.defaultBranch=main", "-c", "user.name=Test"])
                .args(["-c", "user.email=test@example.invalid"])
                .args(["-c", "commit.gpgSign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .expect("spawn git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        /// A repository whose `main` has an upstream on an https remote,
        /// with `files` committed. Nothing reaches the remote.
        fn init(&self, files: &[(&str, &str)]) {
            self.git(&["init", "-q"]);
            self.git(&[
                "remote",
                "add",
                "origin",
                "https://example.invalid/repo.git",
            ]);
            self.git(&["config", "branch.main.remote", "origin"]);
            self.git(&["config", "branch.main.merge", "refs/heads/main"]);
            for (path, bytes) in files {
                self.write(path, bytes);
            }
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        }

        fn ports(&self) -> Real {
            let mut env = GitEnv::from_process();
            assert!(env.set("HOME", self.root.join("home")));
            assert!(env.set("USERPROFILE", self.root.join("home")));
            assert!(env.set("XDG_CONFIG_HOME", self.root.join("xdg")));
            env.remove("HOMEDRIVE");
            env.remove("HOMEPATH");
            // A runner's `/etc/gitconfig` (macOS's osxkeychain helper,
            // Windows's `core.autocrlf=true`) must not reach the sandbox.
            env.skip_system_config();
            let git = GitCli::locate(GitCliOptions {
                env,
                scratch_root: self.root.join("scratch"),
                ..GitCliOptions::default()
            })
            .expect("git on PATH");
            Real {
                git,
                store: FsHandoffStore::under(&self.data()),
                hasher: Sha2Hasher::new(),
                clock: SystemClock,
            }
        }

        fn store_dir(&self) -> PathBuf {
            self.data().join(FsHandoffStore::DIR_NAME)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The real ports, over a sandboxed Git and a store in the scratch.
    struct Real {
        git: GitCli,
        store: FsHandoffStore,
        hasher: Sha2Hasher,
        clock: SystemClock,
    }

    impl Real {
        fn ports(&self) -> HandoffPorts<'_> {
            HandoffPorts {
                git: &self.git,
                store: &self.store,
                hasher: &self.hasher,
                clock: &self.clock,
            }
        }
    }

    fn input(scratch: &Scratch, selected: &[&str]) -> PrepareInput {
        PrepareInput {
            workspace: scratch.workspace(),
            outbox: OutboxPath::default_path(),
            agent: parse_agent("claude-code").expect("agent"),
            selected: parse_selection(selected.iter().map(|path| (*path).to_string()).collect())
                .expect("selection"),
            memory: MemoryPlane::NotObserved,
        }
    }

    fn is_dir(path: &Path) -> bool {
        path.is_dir()
    }

    /// A prepare or approve while a supervised process runs is refused
    /// `run-active` before anything is read or recorded.
    #[test]
    fn a_running_process_refuses_prepare_and_approve_run_active() {
        let scratch = Scratch::new("busy");
        scratch.init(&[("a.txt", "a\n")]);
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let refused = prepare_for(&Busy, &tracker, &slot, &real.ports(), input(&scratch, &[]))
            .expect_err("a process runs");
        assert_eq!(refused.code, ShellErrorCode::RunActive);
        let refused = approve_for(
            &Busy,
            &tracker,
            &slot,
            &real.ports(),
            &scratch.workspace(),
            &handoff_id(),
            None,
        )
        .expect_err("a process runs");
        assert_eq!(refused.code, ShellErrorCode::RunActive);
        assert!(!is_dir(&scratch.store_dir()), "nothing was recorded");
    }

    /// A run of the workspace whose end is not observed yet is not proven
    /// stopped: `harness-not-stopped`, with the switch's token, nothing
    /// recorded.
    #[test]
    fn a_live_run_refuses_prepare_harness_not_stopped() {
        let scratch = Scratch::new("live");
        scratch.init(&[("a.txt", "a\n")]);
        let real = scratch.ports();
        let tracker = RunTracker::default();
        tracker.record_live(tracked(&scratch.workspace(), "run-1790000000-0-2"));
        let slot = begin_step(&tracker).expect("slot");
        let refused = prepare_for(&Idle, &tracker, &slot, &real.ports(), input(&scratch, &[]))
            .expect_err("the run has not ended");
        assert_eq!(
            json_of(&refused),
            json!({
                "code": "harness-not-stopped",
                "message": "the harness run is not proven stopped; stop it and let it end before handing off",
                "detail": { "reason": "run-not-terminal" },
            })
        );
        assert!(!is_dir(&scratch.store_dir()), "nothing was recorded");
    }

    /// A run that starts after prepare and ends without its descendants
    /// proven stopped refuses approve `harness-not-stopped`, as prepare
    /// would: the rebuilt candidate is never bound while a descendant may
    /// still write the workspace.
    #[test]
    fn a_run_that_ended_unproven_after_prepare_refuses_approve() {
        let scratch = Scratch::new("approve-unproven");
        scratch.init(&[("a.txt", "a\n")]);
        scratch.write("a.txt", "a changed\n");
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let prepared = prepare_for(&Idle, &tracker, &slot, &real.ports(), input(&scratch, &[]))
            .expect("prepared");
        let preview = json_of(&prepared)["preview"].clone();
        assert_eq!(preview["blocked"], json!(false));
        let id = parse_handoff_id(preview["handoffId"].as_str().expect("id")).expect("id");
        let run = tracked(&scratch.workspace(), "run-1790000000-0-3");
        tracker.record_live(run.clone());
        tracker.record_finished(&run.run_id, Some(ProcessTerminalState::OrphanRiskUncertain));
        let refused = approve_for(
            &Idle,
            &tracker,
            &slot,
            &real.ports(),
            &scratch.workspace(),
            &id,
            None,
        )
        .expect_err("the run's descendants are not proven stopped");
        assert_eq!(refused.code, ShellErrorCode::HarnessNotStopped);
        assert_eq!(
            json_of(&refused)["detail"],
            json!({ "reason": "descendants-unproven" })
        );
    }

    /// L12 end to end: the adapter's refusal of a filter driver it cannot
    /// turn off reaches `handoff_prepare` as `filter-driver-unsupported`.
    #[test]
    fn prepare_over_an_unsupported_filter_driver_is_the_filter_block() {
        let scratch = Scratch::new("filter");
        scratch.init(&[("a.txt", "a\n")]);
        scratch.git(&["config", "filter.a=b.clean", "cat"]);
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let refused = prepare_for(&Idle, &tracker, &slot, &real.ports(), input(&scratch, &[]))
            .expect_err("the filter driver is refused");
        assert_eq!(refused.code, ShellErrorCode::FilterDriverUnsupported);
        assert_eq!(
            json_of(&refused)["detail"]["kind"],
            json!("unsupported-filter-driver")
        );
    }

    /// `handoff_prepare` previews every class the worktree holds, and
    /// `handoff_approve` refuses while a block remains, then binds exactly
    /// what a block-free preview showed.
    #[test]
    fn prepare_previews_the_worktree_and_approve_binds_the_preview() {
        let scratch = Scratch::new("prepare");
        scratch.init(&[
            (".gitignore", "*.log\n"),
            ("a.txt", "a\n"),
            ("b.txt", "b\n"),
        ]);
        scratch.write("a.txt", "a changed\n");
        std::fs::remove_file(scratch.repo().join("b.txt")).expect("delete");
        scratch.write("c.txt", "selected\n");
        scratch.write("d.txt", "not selected\n");
        scratch.write("x.log", "ignored\n");
        scratch.write(".env", "TOKEN=1\n");
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");

        let blocked = prepare_for(
            &Idle,
            &tracker,
            &slot,
            &real.ports(),
            input(&scratch, &["c.txt", ".env"]),
        )
        .expect("prepared");
        let wire = json_of(&blocked);
        assert_eq!(wire["schema"], json!("omnifrons.handoff-prepare/1"));
        assert_eq!(wire["remote"], json!("origin"));
        assert_eq!(wire["recorded"], json!(true));
        assert_eq!(wire["task"], Value::Null, "no run, no prefill");
        let preview = &wire["preview"];
        let paths = |list: &str| -> Vec<Value> {
            preview[list]
                .as_array()
                .expect("list")
                .iter()
                .map(|entry| entry["path"].clone())
                .collect()
        };
        assert_eq!(paths("trackedChanges"), [json!("a.txt")]);
        assert_eq!(preview["trackedChanges"][0]["change"], json!("modified"));
        assert_eq!(preview["trackedChanges"][0]["mode"], json!("100644"));
        assert_eq!(paths("deletions"), [json!("b.txt")]);
        assert_eq!(preview["deletions"][0]["change"], json!("deleted"));
        assert_eq!(paths("selectedUntracked"), [json!("c.txt")]);
        assert_eq!(
            preview["selectedUntracked"][0]["origin"],
            json!("untracked")
        );
        assert_eq!(
            preview["exclusions"],
            json!([
                { "path": "d.txt", "class": "untracked-not-selected" },
                { "path": "x.log", "class": "ignored" },
            ])
        );
        assert_eq!(
            preview["pathBlocks"],
            json!([{
                "path": ".env",
                "reasons": [{ "reason": "suspected-secret", "rule": "dot-env" }],
            }])
        );
        assert_eq!(preview["repositoryBlocks"], json!([]));
        assert_eq!(preview["blocked"], json!(true));
        let id = parse_handoff_id(preview["handoffId"].as_str().expect("id")).expect("id");
        let ws = scratch.workspace();
        let refused = approve_for(&Idle, &tracker, &slot, &real.ports(), &ws, &id, None)
            .expect_err("a block remains");
        assert_eq!(
            json_of(&refused)["detail"],
            json!({ "reason": "blocked", "pathBlocks": 1, "repositoryBlocks": 0 })
        );

        let clean = prepare_for(
            &Idle,
            &tracker,
            &slot,
            &real.ports(),
            input(&scratch, &["c.txt"]),
        )
        .expect("prepared");
        let preview = json_of(&clean)["preview"].clone();
        assert_eq!(preview["blocked"], json!(false));
        let id = parse_handoff_id(preview["handoffId"].as_str().expect("id")).expect("id");
        let approved =
            approve_for(&Idle, &tracker, &slot, &real.ports(), &ws, &id, None).expect("approved");
        let approved = json_of(&approved);
        assert_eq!(approved["schema"], json!("omnifrons.handoff-approve/1"));
        for field in ["handoffId", "base", "tree", "manifestDigest"] {
            assert_eq!(approved[field], preview[field], "{field}");
        }
    }

    /// `handoff_prepare` prefills the task with the outgoing run's prompt,
    /// unchecked, and with null when there was no run or no prompt.
    #[test]
    fn prepare_prefills_the_task_with_the_outgoing_runs_prompt() {
        let scratch = Scratch::new("prefill");
        scratch.init(&[("a.txt", "a\n")]);
        scratch.write("a.txt", "changed\n");
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let prepare = |tracker: &RunTracker| {
            json_of(
                &prepare_for(&Idle, tracker, &slot, &real.ports(), input(&scratch, &[]))
                    .expect("prepared"),
            )
        };
        assert_eq!(prepare(&tracker)["task"], Value::Null, "no run");

        let mut run = tracked(&scratch.workspace(), "run-1790000000-0-1");
        run.prompt = AgentPrompt::new("fix the parser in /home/dcm/x").expect("prompt");
        tracker.record_live(run.clone());
        tracker.record_finished(
            &run.run_id,
            Some(ProcessTerminalState::Exited { code: Some(0) }),
        );
        let wire = prepare(&tracker);
        assert_eq!(
            wire["task"],
            json!("fix the parser in /home/dcm/x"),
            "the prompt as it was, unchecked"
        );
        assert_eq!(wire["schema"], json!("omnifrons.handoff-prepare/1"));
        assert_eq!(wire["recorded"], json!(true));

        let mut blank = tracked(&scratch.workspace(), "run-1790000000-0-2");
        blank.prompt = AgentPrompt::new("  \n ").expect("prompt");
        tracker.record_live(blank.clone());
        tracker.record_finished(&blank.run_id, Some(ProcessTerminalState::Killed));
        assert_eq!(prepare(&tracker)["task"], Value::Null, "a blank prompt");
    }

    /// `handoff_approve` takes the edited task: the R18 reasons refuse it
    /// with their own code and record nothing; an empty one means none.
    #[test]
    fn approve_takes_the_edited_task_and_refuses_each_reason() {
        use omnifrons_app::handoff::record::SentRecord;
        use omnifrons_app::handoff::{HandoffStore as _, Role};

        let scratch = Scratch::new("task");
        scratch.init(&[("a.txt", "a\n")]);
        scratch.write("a.txt", "changed\n");
        let real = scratch.ports();
        let tracker = RunTracker::default();
        let slot = begin_step(&tracker).expect("slot");
        let ws = scratch.workspace();
        let prepared = |tracker: &RunTracker| {
            let wire = json_of(
                &prepare_for(&Idle, tracker, &slot, &real.ports(), input(&scratch, &[]))
                    .expect("prepared"),
            );
            parse_handoff_id(wire["preview"]["handoffId"].as_str().expect("id")).expect("id")
        };
        let record = |id: &HandoffId| {
            let text = real.store.load(Role::Sender, id).expect("record");
            SentRecord::decode(&text).expect("decode")
        };
        let secret = format!("token {}", "ghp_".to_string() + &"a1B2c3D4".repeat(5));
        let id = prepared(&tracker);
        for (text, code) in [
            ("word ".repeat(500), "handoff-task-too-long"),
            ("bell \u{7}".to_string(), "handoff-task-control-character"),
            (secret, "handoff-task-secret-shaped"),
            ("edit /etc/hosts".to_string(), "handoff-task-absolute-path"),
        ] {
            let before = record(&id);
            let refused = approve_for(&Idle, &tracker, &slot, &real.ports(), &ws, &id, Some(&text))
                .expect_err(code);
            assert_eq!(json_of(&refused)["code"], json!(code));
            assert_eq!(record(&id), before, "{code}: nothing was recorded");
            assert!(!before.approved);
        }
        let approved = approve_for(
            &Idle,
            &tracker,
            &slot,
            &real.ports(),
            &ws,
            &id,
            Some("  fix src/lib.rs  "),
        )
        .expect("approved");
        assert_eq!(
            json_of(&approved)["schema"],
            json!("omnifrons.handoff-approve/1")
        );
        let stored = record(&id);
        assert!(stored.approved);
        assert_eq!(
            stored.task.as_ref().map(HandoffTask::as_str),
            Some("fix src/lib.rs")
        );
        assert_eq!(
            stored.runtime.map(|plane| plane.run),
            Some(RunOutcome::NoRun)
        );

        let id = prepared(&tracker);
        approve_for(&Idle, &tracker, &slot, &real.ports(), &ws, &id, Some(" \n"))
            .expect("an empty task means none");
        let stored = record(&id);
        assert!(stored.approved);
        assert_eq!(stored.task, None);
    }

    /// S6's consent round trip: the digest `handoff_consent_check` shows
    /// is the one `handoff_consent_grant` takes back; a configuration
    /// changed in between is refused with the configuration as it is now,
    /// and consent holds only for the configuration granted.
    #[test]
    fn the_consent_digest_round_trips_and_a_change_is_refused() {
        let scratch = Scratch::new("consent");
        scratch.init(&[("a.txt", "a\n")]);
        let real = scratch.ports();
        let workspace = scratch.workspace();

        let needed = json_of(&consent_check_for(&real.ports(), &workspace).expect("check"));
        assert_eq!(needed["schema"], json!("omnifrons.handoff-consent-check/1"));
        assert_eq!(needed["granted"], json!(false));
        assert_eq!(needed["remote"], json!("origin"));
        assert_eq!(
            needed["consent"]["url"],
            json!("https://example.invalid/repo.git")
        );
        let first = needed["consent"]["digest"]
            .as_str()
            .expect("digest")
            .to_string();
        // The sandbox reads no system configuration: a runner's
        // `credential.helper` (macOS's osxkeychain, Windows's manager)
        // would show here.
        let before = needed["consent"]["findings"].as_array().expect("findings");
        assert!(
            !before
                .iter()
                .any(|finding| finding["key"] == json!("credential.helper")),
            "{before:?}"
        );
        let shown = parse_digest(&first).expect("digest");
        let granted =
            consent_grant_for(&real.ports(), &workspace, "origin", &shown).expect("granted");
        assert_eq!(
            json_of(&granted),
            json!({ "schema": "omnifrons.handoff-consent-grant/1", "remote": "origin" })
        );
        let holds = json_of(&consent_check_for(&real.ports(), &workspace).expect("check"));
        assert_eq!(holds["granted"], json!(true));
        assert!(holds.get("consent").is_none(), "{holds}");

        scratch.git(&["config", "credential.helper", "store"]);
        let changed = json_of(&consent_check_for(&real.ports(), &workspace).expect("check"));
        assert_eq!(changed["granted"], json!(false));
        let second = changed["consent"]["digest"].as_str().expect("digest");
        assert_ne!(second, first);
        let findings = changed["consent"]["findings"].as_array().expect("findings");
        assert!(
            findings
                .iter()
                .any(|finding| finding["key"] == json!("credential.helper")
                    && finding["class"] == json!("execution-capable")),
            "{findings:?}"
        );
        let refused = consent_grant_for(&real.ports(), &workspace, "origin", &shown)
            .expect_err("the configuration changed");
        let refused = json_of(&refused);
        assert_eq!(refused["code"], json!("consent-changed"));
        assert_eq!(refused["detail"]["consent"]["digest"], json!(second));
        let still = json_of(&consent_check_for(&real.ports(), &workspace).expect("check"));
        assert_eq!(still["granted"], json!(false), "nothing was granted");
    }

    fn path(text: &str) -> omnifrons_domain::handoff::manifest::RepoPath {
        omnifrons_domain::handoff::manifest::RepoPath::new(text).expect("path")
    }

    fn manifest() -> omnifrons_domain::handoff::manifest::Manifest {
        use omnifrons_domain::handoff::manifest::{
            Change, Content, FileMode, Manifest, ManifestEntry, Origin,
        };
        let content = |mode, fill, size, binary| Content {
            mode,
            object: oid(fill),
            size,
            binary,
        };
        let entry = |text: &str, origin, change| {
            ManifestEntry::new(path(text), origin, change).expect("entry")
        };
        Manifest::new(
            oid('a'),
            oid('b'),
            vec![
                entry(
                    "added.txt",
                    Origin::Tracked,
                    Change::Added(content(FileMode::Regular, '1', 3, false)),
                ),
                entry(
                    "run.sh",
                    Origin::Tracked,
                    Change::Modified(content(FileMode::Executable, '2', 10, false)),
                ),
                entry(
                    "link",
                    Origin::Tracked,
                    Change::TypeChange(content(FileMode::Symlink, '3', 7, false)),
                ),
                entry("gone.txt", Origin::Tracked, Change::Deleted),
                entry(
                    "new.bin",
                    Origin::SelectedUntracked,
                    Change::Added(content(FileMode::Regular, '4', 5, true)),
                ),
                entry(
                    "sub",
                    Origin::Tracked,
                    Change::Modified(content(FileMode::Gitlink, '5', 0, false)),
                ),
            ],
        )
        .expect("manifest")
    }

    fn entries_json() -> Value {
        json!({
            "trackedChanges": [
                { "path": "added.txt", "origin": "tracked", "change": "added",
                  "mode": "100644", "object": "1".repeat(40), "size": 3, "binary": false },
                { "path": "link", "origin": "tracked", "change": "type-change",
                  "mode": "120000", "object": "3".repeat(40), "size": 7, "binary": false },
                { "path": "run.sh", "origin": "tracked", "change": "modified",
                  "mode": "100755", "object": "2".repeat(40), "size": 10, "binary": false },
                { "path": "sub", "origin": "tracked", "change": "modified",
                  "mode": "160000", "object": "5".repeat(40), "size": 0, "binary": false },
            ],
            "deletions": [
                { "path": "gone.txt", "origin": "tracked", "change": "deleted" },
            ],
            "selectedUntracked": [
                { "path": "new.bin", "origin": "untracked", "change": "added",
                  "mode": "100644", "object": "4".repeat(40), "size": 5, "binary": true },
            ],
        })
    }

    /// The preview DTO mirrors the domain preview completely: every change
    /// group, every exclusion class, every path block reason (the
    /// oversized sizes and the secret rule included) and every repository
    /// block, each as the domain's own token.
    #[test]
    #[allow(clippy::too_many_lines)] // one preview holding every class
    fn the_preview_carries_every_class_as_the_domains_token() {
        use omnifrons_domain::handoff::candidate::{
            DivergentState, Exclusion, ExclusionClass, PathBlock, PathBlockReason, Preview,
            PreviewParts, RepositoryBlock, SecretRule,
        };
        use omnifrons_domain::handoff::credential_scan::CredentialPathRule;

        use crate::ipc::dto::HandoffPreviewDto;

        let exclusion = |text: &str, class| Exclusion {
            path: path(text),
            class,
        };
        let block = |text: &str, reasons: Vec<PathBlockReason>| PathBlock {
            path: path(text),
            reasons,
        };
        let preview = Preview::new(PreviewParts {
            handoff: handoff_id(),
            candidate: Some((manifest(), ManifestDigest::from_sha256(digest(0xcd)))),
            exclusions: vec![
                exclusion("x.log", ExclusionClass::Ignored),
                exclusion("outbox/a.png", ExclusionClass::Outbox),
                exclusion(".omnifrons/state", ExclusionClass::ProductDirectory),
                exclusion("d.txt", ExclusionClass::UntrackedNotSelected),
                exclusion("pic.png", ExclusionClass::BinaryNotSelected),
                exclusion("fifo", ExclusionClass::SpecialFile),
            ],
            path_blocks: vec![
                block("b/a", vec![PathBlockReason::NestedRepository]),
                block(
                    "b/b",
                    vec![
                        PathBlockReason::DirtySubmodule,
                        PathBlockReason::UnreachableSubmodulePointer,
                    ],
                ),
                block("b/c", vec![PathBlockReason::SymlinkEscapesRoot]),
                block(
                    "b/d",
                    vec![PathBlockReason::LfsPointer, PathBlockReason::Filter],
                ),
                block(
                    "b/e",
                    vec![PathBlockReason::Oversized {
                        size: 6_000_000,
                        limit: 5_242_880,
                    }],
                ),
                block(
                    "b/f",
                    vec![
                        PathBlockReason::SuspectedSecret(SecretRule::CredentialPath(
                            CredentialPathRule::SshPrivateKey,
                        )),
                        PathBlockReason::SuspectedSecret(SecretRule::SecretShapedContent),
                    ],
                ),
                block("b/g", vec![PathBlockReason::ContentNotScanned]),
                block("b/h", vec![PathBlockReason::SymlinkTargetNotIncluded]),
            ],
            repository_blocks: vec![
                RepositoryBlock::NoHead,
                RepositoryBlock::NoUpstream,
                RepositoryBlock::Divergent(DivergentState::CherryPick),
                RepositoryBlock::UnrepresentablePaths { count: 2 },
            ],
        })
        .expect("preview");
        let mut expected = json!({
            "handoffId": handoff_id().as_str(),
            "base": "a".repeat(40),
            "tree": "b".repeat(40),
            "manifestDigest": "cd".repeat(32),
            "exclusions": [
                { "path": ".omnifrons/state", "class": "product-directory" },
                { "path": "d.txt", "class": "untracked-not-selected" },
                { "path": "fifo", "class": "special-file" },
                { "path": "outbox/a.png", "class": "outbox" },
                { "path": "pic.png", "class": "binary-not-selected" },
                { "path": "x.log", "class": "ignored" },
            ],
            "pathBlocks": [
                { "path": "b/a", "reasons": [{ "reason": "nested-repository" }] },
                { "path": "b/b", "reasons": [
                    { "reason": "dirty-submodule" },
                    { "reason": "unreachable-submodule-pointer" },
                ] },
                { "path": "b/c", "reasons": [{ "reason": "symlink-escapes-root" }] },
                { "path": "b/d", "reasons": [{ "reason": "lfs" }, { "reason": "filter" }] },
                { "path": "b/e", "reasons": [
                    { "reason": "oversized", "size": 6_000_000, "limit": 5_242_880 },
                ] },
                { "path": "b/f", "reasons": [
                    { "reason": "suspected-secret", "rule": "ssh-private-key" },
                    { "reason": "suspected-secret", "rule": "secret-shaped-content" },
                ] },
                { "path": "b/g", "reasons": [{ "reason": "content-not-scanned" }] },
                { "path": "b/h", "reasons": [{ "reason": "symlink-target-not-included" }] },
            ],
            "repositoryBlocks": [
                { "block": "no-head" },
                { "block": "no-upstream" },
                { "block": "divergent-state", "state": "cherry-pick" },
                { "block": "unrepresentable-paths", "count": 2 },
            ],
            "blocked": true,
        });
        for (key, value) in entries_json().as_object().expect("entries") {
            expected[key] = value.clone();
        }
        assert_eq!(
            json_of(&HandoffPreviewDto::from_preview(&preview)),
            expected
        );

        let none = Preview::new(PreviewParts {
            handoff: handoff_id(),
            candidate: None,
            exclusions: Vec::new(),
            path_blocks: Vec::new(),
            repository_blocks: vec![RepositoryBlock::NoHead],
        })
        .expect("preview");
        let wire = json_of(&HandoffPreviewDto::from_preview(&none));
        for absent in ["base", "tree", "manifestDigest"] {
            assert!(wire.get(absent).is_none(), "{absent}: {wire}");
        }
        assert_eq!(wire["trackedChanges"], json!([]));
    }

    /// The claimed listing's vector flag is a tri-state on the wire: yes,
    /// no (a 1.0 handoff), unknown.
    #[test]
    fn the_claimed_listing_carries_the_vector_flag_as_yes_no_or_unknown() {
        use omnifrons_app::handoff::{ClaimedItem, ClaimedSummary};
        use omnifrons_domain::handoff::ids::LogicalAgentId;

        use crate::ipc::dto::HandoffClaimedListDto;

        let flags: Vec<Value> = [Some(true), Some(false), None]
            .into_iter()
            .map(|carries_vector| {
                let item = ClaimedItem::Ready(ClaimedSummary {
                    handoff: handoff_id(),
                    agent: LogicalAgentId::new("claude-code").expect("agent"),
                    worktree: std::path::PathBuf::from("/work/claimed"),
                    worktree_present: true,
                    resume: None,
                    released: None,
                    carries_vector,
                    created_unix_seconds: 1_790_000_000,
                });
                json_of(&HandoffClaimedListDto::from_claimed(&[item]))["handoffs"][0]
                    ["carriesVector"]
                    .clone()
            })
            .collect();
        assert_eq!(flags, [json!(true), json!(false), Value::Null]);
    }

    /// The claimed listing maps each record's resume mark to its token,
    /// `null` when never resumed, and flags a worktree that is gone.
    #[test]
    #[allow(clippy::too_many_lines)] // one listing walked through every resume state
    fn the_claimed_listing_carries_the_resume_mark_and_the_worktree_presence() {
        use omnifrons_app::handoff::record::{ReleasedMark, ResumeMark, ResumeRelease};
        use omnifrons_app::handoff::{
            ClaimedItem, ClaimedSummary, UnreadableClaim, UnreadableReason,
        };
        use omnifrons_app::switch::SwitchOutcome;
        use omnifrons_domain::handoff::ids::LogicalAgentId;

        use crate::ipc::dto::HandoffClaimedListDto;

        let agent = LogicalAgentId::new("claude-code").expect("agent");
        let summary = |resume: Option<ResumeMark>, present: bool| ClaimedSummary {
            handoff: handoff_id(),
            agent: agent.clone(),
            worktree: std::path::PathBuf::from("/work/claimed"),
            worktree_present: present,
            resume,
            released: None,
            carries_vector: Some(true),
            created_unix_seconds: 1_790_000_000,
        };
        let entry = |resume, present| ClaimedItem::Ready(summary(resume, present));
        let ref_name = format!("refs/omnifrons/handoffs/claude-code/{}", handoff_id());
        let claimed = [
            entry(None, true),
            entry(Some(ResumeMark::Starting), true),
            entry(Some(ResumeMark::Outcome(SwitchOutcome::Claimed)), true),
            entry(Some(ResumeMark::Outcome(SwitchOutcome::Uncertain)), false),
            entry(Some(ResumeMark::Outcome(SwitchOutcome::Aborted)), true),
        ];
        let wire = json_of(&HandoffClaimedListDto::from_claimed(&claimed));
        assert_eq!(wire["schema"], json!("omnifrons.handoff-claimed/1"));
        assert_eq!(
            wire["handoffs"][0],
            json!({
                "kind": "claimed",
                "handoffId": handoff_id().as_str(),
                "agent": "claude-code",
                "managedRef": ref_name,
                "worktreeDisplayPath": "/work/claimed",
                "worktreePresent": true,
                "resume": null,
                "releases": 0,
                "previousResume": null,
                "carriesVector": true,
                "createdUnixSeconds": 1_790_000_000,
            })
        );
        let marks: Vec<&Value> = wire["handoffs"]
            .as_array()
            .expect("handoffs")
            .iter()
            .map(|entry| &entry["resume"])
            .collect();
        assert_eq!(
            marks,
            [
                &Value::Null,
                &json!("starting"),
                &json!("claimed"),
                &json!("uncertain"),
                &json!("aborted"),
            ]
        );
        assert_eq!(wire["handoffs"][3]["worktreePresent"], json!(false));
        let released_summary = ClaimedSummary {
            released: Some(ResumeRelease {
                previous: ReleasedMark::Uncertain,
                count: 2,
            }),
            ..summary(None, true)
        };
        let released = [ClaimedItem::Ready(released_summary.clone())];
        let wire_after = json_of(&HandoffClaimedListDto::from_claimed(&released));
        assert_eq!(wire_after["handoffs"][0]["resume"], json!("released"));
        assert_eq!(wire_after["handoffs"][0]["releases"], json!(2));
        assert_eq!(
            wire_after["handoffs"][0]["previousResume"],
            json!("uncertain")
        );
        // A start after a release shows its own mark; the history stays.
        let again = [ClaimedItem::Ready(ClaimedSummary {
            resume: Some(ResumeMark::Starting),
            ..released_summary
        })];
        let wire_after = json_of(&HandoffClaimedListDto::from_claimed(&again));
        assert_eq!(wire_after["handoffs"][0]["resume"], json!("starting"));
        assert_eq!(wire_after["handoffs"][0]["releases"], json!(2));
        // A record that cannot be used is a row of its own, with its reason.
        let unreadable = [
            ClaimedItem::Unreadable(UnreadableClaim {
                handoff: handoff_id(),
                reason: UnreadableReason::RecordUnreadable,
            }),
            ClaimedItem::Unreadable(UnreadableClaim {
                handoff: handoff_id(),
                reason: UnreadableReason::WorktreeNotRecorded,
            }),
            ClaimedItem::Unreadable(UnreadableClaim {
                handoff: handoff_id(),
                reason: UnreadableReason::StoreUnavailable,
            }),
        ];
        let wire_after = json_of(&HandoffClaimedListDto::from_claimed(&unreadable));
        assert_eq!(
            wire_after["handoffs"],
            json!([
                { "kind": "unreadable", "handoffId": handoff_id().as_str(), "reason": "record-unreadable" },
                { "kind": "unreadable", "handoffId": handoff_id().as_str(), "reason": "worktree-not-recorded" },
                { "kind": "unreadable", "handoffId": handoff_id().as_str(), "reason": "store-unavailable" },
            ])
        );
    }

    /// A claim that did not finish is a row of its own on the wire: always
    /// `uncertain`, with its reason and what the record says, never `claimed`.
    #[test]
    fn an_interrupted_claim_is_an_uncertain_row_with_its_reason() {
        use omnifrons_app::handoff::record::UncertainReason;
        use omnifrons_app::handoff::{ClaimedItem, InterruptedClaim};
        use omnifrons_domain::handoff::ids::LogicalAgentId;
        use omnifrons_domain::handoff::state::HandoffState;

        use crate::ipc::dto::HandoffClaimedListDto;

        let row = |recorded| {
            ClaimedItem::Interrupted(InterruptedClaim {
                handoff: handoff_id(),
                agent: LogicalAgentId::new("claude-code").expect("agent"),
                worktree: std::path::PathBuf::from("/work/claimed"),
                worktree_present: true,
                recorded,
                reason: UncertainReason::ClaimRaced,
                created_unix_seconds: 1_790_000_000,
            })
        };
        let wire = json_of(&HandoffClaimedListDto::from_claimed(&[
            row(HandoffState::PublishedUnverified),
            row(HandoffState::Uncertain),
        ]));
        let ref_name = format!("refs/omnifrons/handoffs/claude-code/{}", handoff_id());
        let expected = |recorded: &str| {
            json!({
                "kind": "interrupted",
                "handoffId": handoff_id().as_str(),
                "agent": "claude-code",
                "managedRef": ref_name,
                "worktreeDisplayPath": "/work/claimed",
                "worktreePresent": true,
                "state": "uncertain",
                "reason": "claim-raced",
                "recordedState": recorded,
                "createdUnixSeconds": 1_790_000_000,
            })
        };
        assert_eq!(
            wire["handoffs"],
            json!([expected("published-unverified"), expected("uncertain")])
        );
    }

    /// A handoff whose received record this version cannot use is still a
    /// row of the remote listing: no `received` state, its `unreadable`
    /// reason, and nothing that carries a path.
    #[test]
    fn an_unreadable_remote_row_carries_its_reason_and_no_received_state() {
        use omnifrons_app::handoff::{RemoteHandoff, RemoteListing, UnreadableReason};
        use omnifrons_domain::handoff::ids::{LogicalAgentId, ManagedRef};

        use crate::ipc::dto::HandoffRemoteListDto;

        let managed = ManagedRef::new(
            LogicalAgentId::new("claude-code").expect("agent"),
            handoff_id(),
        );
        let row = |unreadable| RemoteHandoff {
            managed_ref: managed.clone(),
            commit: oid('c'),
            created_unix_seconds: 1_790_000_000,
            stale: false,
            received: None,
            unreadable,
        };
        let listing = RemoteListing {
            remote: "origin".to_string(),
            handoffs: vec![
                row(Some(UnreadableReason::RecordUnreadable)),
                row(Some(UnreadableReason::StoreUnavailable)),
                row(None),
            ],
            unrecognized: 0,
        };
        let wire = |reason: Option<&str>| {
            let mut object = json!({
                "managedRef": managed.to_string(),
                "agent": "claude-code",
                "handoffId": handoff_id().as_str(),
                "commit": "c".repeat(40),
                "createdUnixSeconds": 1_790_000_000,
                "stale": false,
            });
            if let Some(reason) = reason {
                object["unreadable"] = json!(reason);
            }
            object
        };
        assert_eq!(
            json_of(&HandoffRemoteListDto::from_listing(&listing)),
            json!({
                "schema": "omnifrons.handoff-remote/1",
                "remote": "origin",
                "handoffs": [
                    wire(Some("record-unreadable")),
                    wire(Some("store-unavailable")),
                    wire(None),
                ],
                "unrecognized": 0,
            })
        );
    }

    /// The receiver's preview and the listings carry every field the
    /// renderer shows, with the HTP-001-R1 state tokens.
    #[test]
    #[allow(clippy::too_many_lines)] // one literal per payload
    fn the_receive_preview_and_listings_carry_every_field() {
        use omnifrons_app::handoff::{
            Cancelled, Published, ReceivePreview, RefCleanup, RemoteHandoff, RemoteListing,
            SentItem, SentSummary, UnreadableReason, UnreadableSent,
        };
        use omnifrons_domain::handoff::ids::{LogicalAgentId, ManagedRef, ProjectIdentity};

        use crate::ipc::dto::{
            HandoffCancelDto, HandoffPublishDto, HandoffReceivePreviewDto, HandoffRemoteListDto,
            HandoffSentListDto,
        };

        let agent = LogicalAgentId::new("claude-code").expect("agent");
        let managed = ManagedRef::new(agent.clone(), handoff_id());
        let ref_name = format!("refs/omnifrons/handoffs/claude-code/{}", handoff_id());
        let preview = ReceivePreview {
            handoff: handoff_id(),
            agent: agent.clone(),
            predecessor: None,
            project: ProjectIdentity::from_roots([oid('9'), oid('8')]).expect("project"),
            remote: "origin".to_string(),
            remote_url: "ssh://example.invalid/repo.git".to_string(),
            base: oid('a'),
            commit: oid('c'),
            manifest: manifest(),
            manifest_digest: ManifestDigest::from_sha256(digest(0xcd)),
            vector: None,
            state: HandoffState::PublishedUnverified,
        };
        let mut expected = json!({
            "schema": "omnifrons.handoff-receive-preview/1",
            "handoffId": handoff_id().as_str(),
            "agent": "claude-code",
            "managedRef": ref_name,
            "project": format!("{},{}", "8".repeat(40), "9".repeat(40)),
            "remote": "origin",
            "remoteUrl": "ssh://example.invalid/repo.git",
            "base": "a".repeat(40),
            "commit": "c".repeat(40),
            "manifestDigest": "cd".repeat(32),
            "vector": null,
            "state": "published-unverified",
        });
        for (key, value) in entries_json().as_object().expect("entries") {
            expected[key] = value.clone();
        }
        assert_eq!(
            json_of(&HandoffReceivePreviewDto::from_preview(&preview)),
            expected
        );
        // A 1.1 handoff carries its vector: the task, the source adapter
        // with its run outcome, and the memory plane.
        let with_vector = ReceivePreview {
            vector: Some(StateVector {
                task: Some(HandoffTask::new("fix the parser in src/lib.rs").expect("task")),
                runtime: RuntimePlane {
                    adapter: AdapterToken::new("claude-code").expect("adapter"),
                    run: RunOutcome::Exited { code: Some(0) },
                },
                memory: MemoryPlane::NotObserved,
            }),
            ..preview.clone()
        };
        expected["vector"] = json!({
            "task": "fix the parser in src/lib.rs",
            "adapter": "claude-code",
            "run": "exited:0",
            "memoryState": "uncertain",
            "memoryReason": "no-sync-profile",
        });
        assert_eq!(
            json_of(&HandoffReceivePreviewDto::from_preview(&with_vector)),
            expected
        );
        let without_task = ReceivePreview {
            vector: Some(StateVector {
                task: None,
                runtime: RuntimePlane {
                    adapter: AdapterToken::new("agent-x").expect("adapter"),
                    run: RunOutcome::NoRun,
                },
                memory: MemoryPlane::NotObserved,
            }),
            ..preview.clone()
        };
        let wire = json_of(&HandoffReceivePreviewDto::from_preview(&without_task));
        assert_eq!(wire["vector"]["task"], Value::Null);
        assert_eq!(wire["vector"]["adapter"], json!("agent-x"));
        assert_eq!(wire["vector"]["run"], json!("none"));

        let listing = RemoteListing {
            remote: "origin".to_string(),
            handoffs: vec![RemoteHandoff {
                managed_ref: managed.clone(),
                commit: oid('c'),
                created_unix_seconds: 1_790_000_000,
                stale: true,
                received: Some(HandoffState::Claimed),
                unreadable: None,
            }],
            unrecognized: 1,
        };
        assert_eq!(
            json_of(&HandoffRemoteListDto::from_listing(&listing)),
            json!({
                "schema": "omnifrons.handoff-remote/1",
                "remote": "origin",
                "handoffs": [{
                    "managedRef": ref_name,
                    "agent": "claude-code",
                    "handoffId": handoff_id().as_str(),
                    "commit": "c".repeat(40),
                    "createdUnixSeconds": 1_790_000_000,
                    "stale": true,
                    "received": "claimed",
                }],
                "unrecognized": 1,
            })
        );

        let sent = [
            SentItem::Ready(SentSummary {
                handoff: handoff_id(),
                agent: agent.clone(),
                state: HandoffState::Uncertain,
                reason: Some(UncertainReason::RemoteRefElsewhere),
                commit: Some(oid('c')),
                created_unix_seconds: 1_790_000_000,
            }),
            SentItem::Unreadable(UnreadableSent {
                handoff: handoff_id(),
                reason: UnreadableReason::RecordUnreadable,
            }),
            SentItem::Unreadable(UnreadableSent {
                handoff: handoff_id(),
                reason: UnreadableReason::StoreUnavailable,
            }),
        ];
        assert_eq!(
            json_of(&HandoffSentListDto::from_sent(&sent)),
            json!({
                "schema": "omnifrons.handoff-sent/1",
                "handoffs": [
                    {
                        "kind": "sent",
                        "handoffId": handoff_id().as_str(),
                        "agent": "claude-code",
                        "managedRef": ref_name,
                        "state": "uncertain",
                        "reason": "remote-ref-elsewhere",
                        "commit": "c".repeat(40),
                        "createdUnixSeconds": 1_790_000_000,
                    },
                    {
                        "kind": "unreadable",
                        "handoffId": handoff_id().as_str(),
                        "reason": "record-unreadable",
                    },
                    {
                        "kind": "unreadable",
                        "handoffId": handoff_id().as_str(),
                        "reason": "store-unavailable",
                    },
                ],
            })
        );

        let published = Published {
            handoff: handoff_id(),
            managed_ref: managed,
            commit: oid('c'),
            state: HandoffState::PublishedUnverified,
        };
        assert_eq!(
            json_of(&HandoffPublishDto::from_published(&published)),
            json!({
                "schema": "omnifrons.handoff-publish/1",
                "handoffId": handoff_id().as_str(),
                "managedRef": ref_name,
                "commit": "c".repeat(40),
                "state": "published-unverified",
            })
        );

        let cancelled = Cancelled {
            local_ref: RefCleanup::Deleted,
            remote_ref: RefCleanup::NotAtExpected,
        };
        assert_eq!(
            json_of(&HandoffCancelDto::from_cancelled(&handoff_id(), &cancelled)),
            json!({
                "schema": "omnifrons.handoff-cancel/1",
                "handoffId": handoff_id().as_str(),
                "localRef": "deleted",
                "remoteRef": "not-at-expected",
                "state": "aborted",
            })
        );
    }

    // -- Resume after a claim (handoff-resume S3, S2) --

    mod resume {
        use std::cell::RefCell;

        use omnifrons_adapters::FsHandoffStore;
        use omnifrons_app::WorkspaceRoot;
        use omnifrons_app::handoff::{
            HandoffError, HandoffStore as _, ResumeRefusal, Role, Terminal,
        };
        use omnifrons_app::switch::SwitchOutcome;
        use omnifrons_domain::adapter::{AdapterId, AgentPrompt};

        use super::{handoff_error, json_of};
        use crate::adapter_state::RunTracker;
        use crate::ipc::dto::{
            HANDOFF_DISCARD_SCHEMA, HandoffDiscardDto, HandoffResumeResultDto, ProcessIdDto,
            ShellError, ShellErrorCode, SwitchOutcomeTag, WorkAreaStateTag, WorkspaceDto,
        };
        use crate::ipc::handoff::{
            ResumeLaunch, ResumeSteps, StepFuture, begin_step, conclude_resume,
        };

        fn launch(uncertain: bool) -> ResumeLaunch {
            ResumeLaunch {
                worktree: WorkspaceRoot::new(std::env::temp_dir()).expect("workspace"),
                target: AdapterId::claude_code(),
                prompt: AgentPrompt::new("BRIEF\nkeep going").expect("prompt"),
                uncertain,
            }
        }

        fn goal() -> AgentPrompt {
            AgentPrompt::new("keep going").expect("prompt")
        }

        /// What each step of one start answers.
        struct Script {
            preflight: Result<(), ShellError>,
            begin: Result<(), ShellError>,
            activation: Result<(), ShellError>,
            spawned: Result<ProcessIdDto, ShellError>,
            recorded: Result<SwitchOutcome, ShellError>,
            cleared: Result<(), ShellError>,
        }

        impl Default for Script {
            fn default() -> Self {
                Self {
                    preflight: Ok(()),
                    begin: Ok(()),
                    activation: Ok(()),
                    spawned: Ok(ProcessIdDto(7)),
                    recorded: Ok(SwitchOutcome::Claimed),
                    cleared: Ok(()),
                }
            }
        }

        /// What one start did, in order, over fakes: whether the slot was
        /// free once it ended.
        struct Started {
            result: Result<super::super::ResumeConcluded, ShellError>,
            events: Vec<String>,
            slot_free_after: bool,
        }

        fn start(uncertain: bool, start_anyway: bool, script: Script) -> Started {
            let events = RefCell::new(Vec::new());
            let log = |event: String| events.borrow_mut().push(event);
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            let result = tauri::async_runtime::block_on(conclude_resume(
                launch(uncertain),
                start_anyway,
                slot,
                goal(),
                ResumeSteps {
                    preflight: || -> StepFuture {
                        log("preflight".to_string());
                        Box::pin(std::future::ready(script.preflight))
                    },
                    begin: || -> StepFuture {
                        log("begin".to_string());
                        Box::pin(std::future::ready(script.begin))
                    },
                    activate: |worktree: &WorkspaceRoot| {
                        log("activate".to_string());
                        script
                            .activation
                            .map(|()| WorkspaceDto::new(worktree, WorkAreaStateTag::Valid))
                    },
                    spawn: |adapter: AdapterId, prompt: AgentPrompt, origin| {
                        assert!(
                            tracker.begin_launch(&origin).is_ok(),
                            "the step's own launch"
                        );
                        log(format!("spawn {} {:?}", adapter.as_str(), prompt.as_str()));
                        std::future::ready(script.spawned)
                    },
                    record: |started| -> StepFuture<SwitchOutcome> {
                        log(format!("record {started}"));
                        Box::pin(std::future::ready(script.recorded))
                    },
                    clear: || -> StepFuture {
                        log("clear".to_string());
                        Box::pin(std::future::ready(script.cleared))
                    },
                },
            ));
            Started {
                result,
                events: events.into_inner(),
                slot_free_after: tracker.begin_switch().is_ok(),
            }
        }

        fn store_unavailable() -> ShellError {
            ShellError::new(ShellErrorCode::HandoffStoreUnavailable, "unavailable")
        }

        #[test]
        fn an_approved_ready_resume_checks_marks_activates_spawns_then_records_claimed() {
            let run = start(false, false, Script::default());
            let concluded = run.result.expect("started");
            assert_eq!(
                run.events,
                [
                    "preflight".to_string(),
                    "begin".to_string(),
                    "activate".to_string(),
                    "spawn claude-code \"BRIEF\\nkeep going\"".to_string(),
                    "record true".to_string(),
                ]
            );
            assert_eq!(
                concluded.result,
                HandoffResumeResultDto::Started {
                    outcome: SwitchOutcomeTag::Claimed,
                    process: ProcessIdDto(7),
                }
            );
            assert_eq!(
                concluded
                    .workspace
                    .expect("the new active workspace")
                    .display_path,
                WorkspaceRoot::new(std::env::temp_dir())
                    .expect("workspace")
                    .path()
                    .to_string_lossy()
            );
            assert!(run.slot_free_after);
        }

        #[test]
        fn an_uncertain_resume_without_start_anyway_is_held_before_any_step_runs() {
            let run = start(true, false, Script::default());
            let concluded = run.result.expect("held for review");
            assert!(run.events.is_empty(), "{:?}", run.events);
            assert_eq!(concluded.result, HandoffResumeResultDto::NeedsReview);
            assert_eq!(concluded.workspace, None);
            assert!(run.slot_free_after);
        }

        #[test]
        fn an_uncertain_resume_started_anyway_spawns_and_is_recorded_uncertain() {
            let run = start(
                true,
                true,
                Script {
                    spawned: Ok(ProcessIdDto(9)),
                    recorded: Ok(SwitchOutcome::Uncertain),
                    ..Script::default()
                },
            );
            assert_eq!(run.events.len(), 5, "{:?}", run.events);
            assert_eq!(
                run.result.expect("started").result,
                HandoffResumeResultDto::Started {
                    outcome: SwitchOutcomeTag::Uncertain,
                    process: ProcessIdDto(9),
                }
            );
        }

        #[test]
        fn a_refused_preflight_changes_nothing_and_marks_nothing() {
            let refusal = ShellError::new(ShellErrorCode::Unapproved, "no approval is on record");
            let run = start(
                false,
                false,
                Script {
                    preflight: Err(refusal.clone()),
                    ..Script::default()
                },
            );
            assert_eq!(run.events, ["preflight".to_string()]);
            assert_eq!(run.result.expect_err("refused"), refusal);
            assert!(run.slot_free_after);
        }

        #[test]
        fn a_marker_that_cannot_be_written_stops_before_the_workspace_changes() {
            let run = start(
                false,
                false,
                Script {
                    begin: Err(store_unavailable()),
                    ..Script::default()
                },
            );
            assert_eq!(run.events, ["preflight".to_string(), "begin".to_string()]);
            assert_eq!(run.result.expect_err("refused"), store_unavailable());
        }

        #[test]
        fn a_refused_activation_clears_the_marker_spawns_nothing_and_reaches_the_user() {
            let refusal = ShellError::new(ShellErrorCode::RunActive, "a run is active");
            let run = start(
                false,
                false,
                Script {
                    activation: Err(refusal.clone()),
                    ..Script::default()
                },
            );
            assert_eq!(
                run.events,
                ["preflight", "begin", "activate", "clear"].map(String::from)
            );
            assert_eq!(run.result.expect_err("refused"), refusal);
            assert!(run.slot_free_after);
        }

        #[test]
        fn a_failure_before_any_process_clears_the_marker_records_no_outcome_and_stays_open() {
            let refusal = ShellError::new(ShellErrorCode::Unapproved, "no approval is on record");
            let run = start(
                false,
                false,
                Script {
                    spawned: Err(refusal.clone()),
                    ..Script::default()
                },
            );
            let events: Vec<&str> = run.events.iter().map(String::as_str).collect();
            assert_eq!(&events[..3], ["preflight", "begin", "activate"]);
            assert_eq!(events.last(), Some(&"clear"));
            assert!(
                !events.iter().any(|event| event.starts_with("record")),
                "{events:?}"
            );
            let concluded = run.result.expect("reported, not an error");
            assert_eq!(
                concluded.result,
                HandoffResumeResultDto::NotStarted { error: refusal }
            );
            assert!(
                concluded.workspace.is_some(),
                "the worktree stays active, so the panel follows it"
            );
        }

        #[test]
        fn a_clear_that_fails_is_recorded_uncertain_and_never_says_try_again() {
            let refusal = ShellError::new(ShellErrorCode::Unapproved, "no approval is on record");
            let run = start(
                false,
                false,
                Script {
                    spawned: Err(refusal.clone()),
                    cleared: Err(store_unavailable()),
                    recorded: Ok(SwitchOutcome::Uncertain),
                    ..Script::default()
                },
            );
            let events: Vec<&str> = run.events.iter().map(String::as_str).collect();
            assert_eq!(&events[events.len() - 2..], ["clear", "record false"]);
            assert_eq!(
                run.result.expect("reported").result,
                HandoffResumeResultDto::SpawnFailed {
                    outcome: SwitchOutcomeTag::Uncertain,
                    error: refusal.clone(),
                }
            );
            // Even when recording fails too, the panel is told uncertain.
            let lost = start(
                false,
                false,
                Script {
                    spawned: Err(refusal.clone()),
                    cleared: Err(store_unavailable()),
                    recorded: Err(store_unavailable()),
                    ..Script::default()
                },
            );
            assert_eq!(
                lost.result.expect("reported").result,
                HandoffResumeResultDto::SpawnFailed {
                    outcome: SwitchOutcomeTag::Uncertain,
                    error: refusal,
                }
            );
        }

        #[test]
        fn every_code_known_to_precede_any_process_reopens_the_resume() {
            for code in [
                ShellErrorCode::AppClosing,
                ShellErrorCode::Unapproved,
                ShellErrorCode::Revoked,
                ShellErrorCode::ShadowedPath,
                ShellErrorCode::ChangedSinceApproval,
                ShellErrorCode::ProbeFailed,
                ShellErrorCode::NotExecutable,
                ShellErrorCode::TooLarge,
                ShellErrorCode::UnknownAdapter,
                ShellErrorCode::WorkspaceUnavailable,
                ShellErrorCode::OutboxUnavailable,
                ShellErrorCode::RunActive,
                ShellErrorCode::SecretShapedEnv,
                ShellErrorCode::PromptNotTypeable,
                ShellErrorCode::PromptTooLarge,
                ShellErrorCode::InvalidRequest,
                ShellErrorCode::ApprovalStoreUnavailable,
            ] {
                let error = ShellError::new(code, "before any process");
                let run = start(
                    false,
                    false,
                    Script {
                        spawned: Err(error.clone()),
                        ..Script::default()
                    },
                );
                let events: Vec<&str> = run.events.iter().map(String::as_str).collect();
                assert_eq!(events.last(), Some(&"clear"), "{code:?}");
                assert_eq!(
                    run.result.expect("reported").result,
                    HandoffResumeResultDto::NotStarted { error },
                    "{code:?}"
                );
            }
        }

        #[test]
        fn any_other_code_may_follow_a_process_so_it_is_recorded_uncertain_and_keeps_the_marker() {
            // The supervisor's own `spawn-failed` comes after the child
            // exists on its no-pid path, so it is not a pre-process code;
            // nor is any code this list does not name, a future one included.
            for code in [
                ShellErrorCode::SpawnFailed,
                ShellErrorCode::LaunchTimedOut,
                ShellErrorCode::LaunchPanicked,
                ShellErrorCode::UnknownProcess,
                ShellErrorCode::AlreadySubscribed,
                ShellErrorCode::TooManyProcesses,
                ShellErrorCode::PtyUnsupported,
                ShellErrorCode::HandoffStoreUnavailable,
            ] {
                let error = ShellError::new(code, "after the spawn");
                let run = start(
                    false,
                    false,
                    Script {
                        spawned: Err(error.clone()),
                        recorded: Ok(SwitchOutcome::Uncertain),
                        ..Script::default()
                    },
                );
                assert_eq!(
                    run.events.last().map(String::as_str),
                    Some("record false"),
                    "{code:?}"
                );
                assert!(!run.events.iter().any(|event| event == "clear"), "{code:?}");
                assert_eq!(
                    run.result.expect("concluded").result,
                    HandoffResumeResultDto::SpawnFailed {
                        outcome: SwitchOutcomeTag::Uncertain,
                        error,
                    },
                    "{code:?}"
                );
            }
        }

        #[test]
        fn an_outcome_that_cannot_be_recorded_is_reported_uncertain_never_claimed() {
            let run = start(
                false,
                false,
                Script {
                    recorded: Err(store_unavailable()),
                    ..Script::default()
                },
            );
            assert_eq!(
                run.result.expect("concluded").result,
                HandoffResumeResultDto::Started {
                    outcome: SwitchOutcomeTag::Uncertain,
                    process: ProcessIdDto(7),
                }
            );
        }

        #[test]
        fn a_running_process_refuses_the_plan_before_anything_is_read() {
            let scratch = super::Scratch::new("resume-busy");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let managed = omnifrons_domain::handoff::ids::ManagedRef::new(
                omnifrons_domain::handoff::ids::LogicalAgentId::new("claude-code").expect("agent"),
                super::handoff_id(),
            );
            let refused = super::super::resume_plan_for(
                &super::Busy,
                &real.ports(),
                &scratch.workspace(),
                &managed,
                AdapterId::claude_code(),
                goal(),
            )
            .expect_err("a process runs");
            assert_eq!(json_of(&refused)["code"], "run-active");
            // Idle, the plan reaches the store and finds no such handoff.
            let unknown = super::super::resume_plan_for(
                &super::Idle,
                &real.ports(),
                &scratch.workspace(),
                &managed,
                AdapterId::claude_code(),
                goal(),
            )
            .expect_err("no such handoff");
            assert_eq!(json_of(&unknown)["code"], "handoff-unknown");
        }

        #[test]
        fn the_resume_payloads_carry_every_field() {
            use crate::ipc::dto::{HandoffResumeCancelDto, HandoffResumePrepareDto};
            use omnifrons_app::handoff::ResumePreview;
            use omnifrons_app::switch_check::SwitchCheck;
            use omnifrons_domain::handoff::vector::{
                AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector,
            };
            use omnifrons_domain::switch_brief::WorktreeCondition;
            use omnifrons_domain::switch_check::{SwitchVerdict, UncertainReason};

            let preview = ResumePreview {
                handoff: super::handoff_id(),
                worktree: std::path::PathBuf::from("/work/receiver-handoffs/x"),
                vector: StateVector {
                    task: Some(HandoffTask::new("fix the parser").expect("task")),
                    runtime: RuntimePlane {
                        adapter: AdapterToken::new("claude-code").expect("adapter"),
                        run: RunOutcome::Exited { code: Some(0) },
                    },
                    memory: MemoryPlane::NotObserved,
                },
                condition: WorktreeCondition::Changed,
                switch_check: SwitchCheck {
                    host: None,
                    verdict: SwitchVerdict::Uncertain {
                        reason: UncertainReason::UnknownHost {
                            name: "x".to_string(),
                        },
                    },
                    reference: None,
                },
                brief: "BRIEF".to_string(),
            };
            let wire = json_of(&HandoffResumePrepareDto::from_preview(
                &preview,
                &AdapterId::claude_code(),
            ));
            assert_eq!(wire["schema"], "omnifrons.handoff-resume-prepare/1");
            assert_eq!(wire["handoffId"], super::handoff_id().as_str());
            assert_eq!(wire["worktreeDisplayPath"], "/work/receiver-handoffs/x");
            assert_eq!(wire["changesActiveWorkspace"], true);
            assert_eq!(wire["targetAdapter"], "claude-code");
            assert_eq!(wire["condition"], "changed");
            assert_eq!(wire["reasons"], serde_json::json!(["workspace-changed"]));
            assert_eq!(wire["vector"]["memoryState"], "uncertain");
            assert_eq!(wire["vector"]["memoryReason"], "no-sync-profile");
            assert_eq!(wire["brief"], "BRIEF");
            assert!(wire["switchCheck"].is_object());

            let cancel = HandoffResumeCancelDto {
                schema: "omnifrons.handoff-resume-cancel/1".to_string(),
                handoff_id: super::handoff_id().as_str().to_string(),
                outcome: SwitchOutcomeTag::Aborted,
            };
            assert_eq!(json_of(&cancel)["outcome"], "aborted");
        }

        #[test]
        fn the_release_payloads_carry_every_field() {
            use crate::ipc::dto::{HandoffResumeReleaseDto, HandoffResumeReleasePreviewDto};
            use omnifrons_app::handoff::ReleaseView;
            use omnifrons_app::handoff::record::{ReleasedMark, ResumeRelease};

            let view = ReleaseView {
                handoff: super::handoff_id(),
                worktree: std::path::PathBuf::from("/work/receiver-handoffs/x"),
                head: super::oid('c'),
                changed: true,
                state: super::digest(0xab),
                mark: ReleasedMark::Starting,
                releases: 1,
            };
            assert_eq!(
                json_of(&HandoffResumeReleasePreviewDto::from_view(&view)),
                serde_json::json!({
                    "schema": "omnifrons.handoff-resume-release-preview/1",
                    "handoffId": super::handoff_id().as_str(),
                    "worktreeDisplayPath": "/work/receiver-handoffs/x",
                    "head": "c".repeat(40),
                    "changed": true,
                    "worktreeDigest": "ab".repeat(32),
                    "previous": "starting",
                    "releases": 1,
                })
            );
            let released = ResumeRelease {
                previous: ReleasedMark::Uncertain,
                count: 2,
            };
            assert_eq!(
                json_of(&HandoffResumeReleaseDto::from_release(
                    &super::handoff_id(),
                    released
                )),
                serde_json::json!({
                    "schema": "omnifrons.handoff-resume-release/1",
                    "handoffId": super::handoff_id().as_str(),
                    "previous": "uncertain",
                    "releases": 2,
                })
            );
        }

        #[test]
        fn a_release_is_refused_while_a_process_runs_unconfirmed_or_with_a_bad_head() {
            let scratch = super::Scratch::new("resume-release");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let managed = omnifrons_domain::handoff::ids::ManagedRef::new(
                omnifrons_domain::handoff::ids::LogicalAgentId::new("claude-code").expect("agent"),
                super::handoff_id(),
            );
            let state = "ab".repeat(32);
            let code = |result: Result<_, crate::ipc::dto::ShellError>| {
                json_of(&result.map(|_: serde_json::Value| ()).expect_err("refused"))["code"]
                    .clone()
            };
            // A running process refuses both, before anything is read.
            assert_eq!(
                code(
                    super::super::resume_release_preview_for(&super::Busy, &real.ports(), &managed)
                        .map(|dto| json_of(&dto))
                ),
                "run-active"
            );
            assert_eq!(
                code(
                    super::super::resume_release_for(
                        &super::Busy,
                        &real.ports(),
                        &managed,
                        &state,
                        true
                    )
                    .map(|dto| json_of(&dto))
                ),
                "run-active"
            );
            // Idle, an unconfirmed release is refused before the store is read.
            assert_eq!(
                code(
                    super::super::resume_release_for(
                        &super::Idle,
                        &real.ports(),
                        &managed,
                        &state,
                        false
                    )
                    .map(|dto| json_of(&dto))
                ),
                "handoff-release-unconfirmed"
            );
            assert_eq!(
                code(
                    super::super::resume_release_for(
                        &super::Idle,
                        &real.ports(),
                        &managed,
                        "not-a-digest",
                        true
                    )
                    .map(|dto| json_of(&dto))
                ),
                "invalid-request"
            );
            // Confirmed and idle, it reaches the store and finds no such handoff.
            assert_eq!(
                code(
                    super::super::resume_release_for(
                        &super::Idle,
                        &real.ports(),
                        &managed,
                        &state,
                        true
                    )
                    .map(|dto| json_of(&dto))
                ),
                "handoff-unknown"
            );
            assert_eq!(
                code(
                    super::super::resume_release_preview_for(&super::Idle, &real.ports(), &managed)
                        .map(|dto| json_of(&dto))
                ),
                "handoff-unknown"
            );
        }

        #[test]
        fn discarding_a_row_that_is_not_unreadable_answers_not_discardable() {
            let scratch = super::Scratch::new("discard-unknown");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let refused = super::super::discard_unreadable_for(
                &real.ports(),
                &scratch.workspace(),
                &super::handoff_id(),
            )
            .expect_err("nothing stored under that id");
            let wire = json_of(&refused);
            assert_eq!(wire["code"], "handoff-not-discardable");
            assert!(refused.detail.is_none());
        }

        #[test]
        fn discarding_an_unreadable_row_moves_it_and_answers_the_schema_and_id() {
            let scratch = super::Scratch::new("discard-moves");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let id = super::handoff_id();
            real.store
                .save(Role::Receiver, &id, "not a record")
                .expect("save");
            real.store
                .record_terminal(Role::Receiver, &id, Terminal::Claimed)
                .expect("claim");

            let answer =
                super::super::discard_unreadable_for(&real.ports(), &scratch.workspace(), &id)
                    .expect("an unreadable claimed row is set aside");

            assert_eq!(
                json_of(&answer),
                serde_json::json!({
                    "schema": HANDOFF_DISCARD_SCHEMA,
                    "handoffId": id.as_str(),
                })
            );
            assert_eq!(real.store.list(Role::Receiver), Ok(Vec::new()));
            let discarded = scratch
                .store_dir()
                .join("received")
                .join(FsHandoffStore::DISCARDED_DIR);
            let mut moved: Vec<String> = std::fs::read_dir(&discarded)
                .expect("the discarded folder")
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            moved.sort();
            assert_eq!(
                moved,
                vec![format!("{id}.0.record"), format!("{id}.0.terminal")]
            );
        }

        #[test]
        fn discarding_an_unreadable_record_of_a_handoff_never_claimed_asks_the_remote_first() {
            let scratch = super::Scratch::new("discard-unclaimed");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let id = super::handoff_id();
            // Previewed, never claimed: a record and no terminal marker. The
            // discard confirms the id on this project's remote, so it takes
            // the remote consent like the listing, before any call.
            real.store
                .save(Role::Receiver, &id, "not a record")
                .expect("save");

            let refused =
                super::super::discard_unreadable_for(&real.ports(), &scratch.workspace(), &id)
                    .expect_err("the remote is not consented to yet");

            assert_eq!(json_of(&refused)["code"], "consent-needed");
            assert_eq!(real.store.list(Role::Receiver), Ok(vec![id]));
        }

        #[test]
        fn the_discard_answer_is_the_fixed_wire_shape() {
            assert_eq!(
                json_of(&HandoffDiscardDto {
                    schema: HANDOFF_DISCARD_SCHEMA.to_string(),
                    handoff_id: super::handoff_id().as_str().to_string(),
                }),
                serde_json::json!({
                    "schema": HANDOFF_DISCARD_SCHEMA,
                    "handoffId": super::handoff_id().as_str(),
                })
            );
        }

        #[test]
        fn every_resume_refusal_answers_its_fixed_code() {
            for (refusal, code) in [
                (ResumeRefusal::NotClaimed, "handoff-not-claimed"),
                (ResumeRefusal::NoVector, "handoff-not-resumable"),
                (ResumeRefusal::WorktreeMissing, "handoff-worktree-missing"),
                (
                    ResumeRefusal::WorktreeUnreadable,
                    "handoff-worktree-missing",
                ),
                (ResumeRefusal::NotDiscardable, "handoff-not-discardable"),
                (ResumeRefusal::NotReleasable, "handoff-not-releasable"),
                (ResumeRefusal::ReleaseDrifted, "handoff-release-drifted"),
                (ResumeRefusal::ReleaseTooLarge, "handoff-release-too-large"),
                (ResumeRefusal::PromptTooLarge, "prompt-too-large"),
                (ResumeRefusal::PromptContainsNul, "invalid-request"),
            ] {
                let error = handoff_error(HandoffError::Resume(refusal));
                assert_eq!(json_of(&error)["code"], code);
                assert!(error.detail.is_none());
            }
            let concluded = handoff_error(HandoffError::Resume(ResumeRefusal::Concluded(
                SwitchOutcome::Claimed,
            )));
            let wire = json_of(&concluded);
            assert_eq!(wire["code"], "handoff-resume-concluded");
            assert_eq!(wire["detail"], serde_json::json!({ "outcome": "claimed" }));
        }
    }

    /// RSP-001 delivery 1 (S4e, S4f): the handoff carries what this device
    /// observed of its memory, and a claim waits while that memory is stale.
    mod memory_wiring {
        use std::ffi::OsString;
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;

        use omnifrons_adapters::{EngramCli, FsHandoffStore};
        use omnifrons_app::handoff::record::{ReceivedRecord, SenderWatermark, SentRecord};
        use omnifrons_app::handoff::store::ConsentKey;
        use omnifrons_app::handoff::{
            HandoffPorts, HandoffStore, HandoffStoreError, Role, Terminal,
        };
        use omnifrons_domain::executable::Sha256Digest;
        use omnifrons_domain::handoff::ids::{
            HandoffId, LogicalAgentId, ManagedRef, ManifestDigest, ProjectIdentity,
        };
        use omnifrons_domain::handoff::state::HandoffState;
        use omnifrons_domain::handoff::vector::MemoryPlane;
        use omnifrons_domain::memory_sync::{
            ChunkId, ContinuityReason, ContinuityState, MemoryContinuity,
        };

        use super::{
            Busy, Idle, ProcessTerminalState, Scratch, begin_step, digest, handoff_id, input,
            json_of, oid, parse_handoff_id, tracked,
        };
        use crate::adapter_state::RunTracker;
        use crate::executable_state::{CandidateId, ExecutableState};
        use crate::ipc::dto::{HandoffVectorDto, ShellErrorCode};
        use crate::ipc::handoff::{
            MemoryReader, claim_for, handoff_memory_plane, plane_after_task_failure, prepare_for,
            read_guarded, read_memory_and_take_slot, read_memory_for_prepare, receiver_memory,
            unreadable_plane,
        };
        use crate::ipc::memory::{approve_memory, configure_memory, observe_reading};
        use crate::ipc::provider::probe_candidate;
        use crate::memory_state::MemorySetup;
        use serde_json::Value;

        const NOW: u64 = 1_800_000_000;

        /// The path of the `fake-engram` binary of the test-fakes package.
        /// A binary of another package has no `CARGO_BIN_EXE_` variable
        /// here, so the build is asked for it once and its artifact path is
        /// read from the build's own JSON messages (the shell does not
        /// depend on the test-fakes package).
        fn fake_engram() -> PathBuf {
            static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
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
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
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

        fn observed(state: ContinuityState, reason: ContinuityReason) -> MemoryPlane {
            MemoryPlane::Observed(
                MemoryContinuity::without_watermark(state, reason).expect("not current"),
            )
        }

        /// One scratch device with memory sync: its setup, its approval
        /// store, a copy of the fake as `engram` and Engram's isolated data
        /// directory, where the fake keeps its mode and its call log.
        struct Device {
            root: PathBuf,
            setup: MemorySetup,
            executables: ExecutableState,
        }

        impl Device {
            fn new(label: &str) -> Self {
                static COUNTER: AtomicU64 = AtomicU64::new(0);
                let root = std::env::temp_dir().join(format!(
                    "omnifrons-handoff-memory-{}-{label}-{}",
                    std::process::id(),
                    COUNTER.fetch_add(1, Ordering::Relaxed)
                ));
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
                    executables: ExecutableState::open(root.join("approvals"))
                        .expect("approval store"),
                    root,
                }
            }

            fn modes(&self, modes: &[&str]) {
                let fake = self.root.join("data").join("fake");
                std::fs::create_dir_all(&fake).expect("fake dir");
                std::fs::write(fake.join("mode"), modes.join("\n")).expect("modes");
            }

            /// How many times the fake ran.
            fn runs(&self) -> usize {
                std::fs::read_to_string(self.root.join("data/fake/calls.jsonl"))
                    .map_or(0, |log| log.lines().count())
            }

            fn factory(&self) -> impl Fn(PathBuf, Sha256Digest) -> EngramCli {
                let root = self.root.clone();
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

            fn configure(&self) {
                let repo = self.root.join("repo");
                configure_memory(
                    &self.setup,
                    &self.executables,
                    &self.factory(),
                    repo.to_str().expect("utf-8"),
                    "omnifrons",
                    NOW,
                )
                .expect("configured");
            }

            fn approve(&self) {
                let binary: &Path = &self
                    .root
                    .join(format!("engram{}", std::env::consts::EXE_SUFFIX));
                let probed = probe_candidate(&self.executables, binary).expect("probed");
                approve_memory(
                    &self.setup,
                    &self.executables,
                    &self.factory(),
                    CandidateId::from_raw(probed.candidate_id.0),
                    NOW,
                )
                .expect("approved");
            }

            /// What a handoff of this device would carry now.
            fn plane(&self) -> MemoryPlane {
                handoff_memory_plane(&self.setup, &self.executables, &self.factory(), None, NOW)
            }
        }

        impl Drop for Device {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }

        #[test]
        fn an_unconfigured_device_observes_nothing_and_runs_nothing() {
            let device = Device::new("unconfigured");
            assert_eq!(device.plane(), MemoryPlane::NotObserved);
            assert_eq!(device.runs(), 0);
        }

        #[test]
        fn a_configured_device_carries_its_fresh_reading() {
            let device = Device::new("stale");
            device.configure();
            device.approve();
            device.modes(&["counts=4,6,2"]);
            assert_eq!(
                device.plane(),
                observed(ContinuityState::Stale, ContinuityReason::PendingImport)
            );
            // Fresh every time: a later change is seen, never a stored one.
            device.modes(&["counts=3,3,0"]);
            assert_eq!(
                device.plane(),
                observed(ContinuityState::Uncertain, ContinuityReason::ExportUnproven)
            );
        }

        #[test]
        fn a_configured_device_whose_reading_failed_carries_observed_uncertain() {
            let device = Device::new("failed");
            device.configure();
            device.approve();
            device.modes(&["status-garbage"]);
            assert_eq!(
                device.plane(),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
        }

        #[test]
        fn a_configured_device_without_an_approved_binary_carries_observed_uncertain() {
            let device = Device::new("unapproved");
            device.configure();
            assert_eq!(
                device.plane(),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::BinaryUnapproved
                )
            );
            assert_eq!(device.runs(), 0, "nothing ran");
        }

        #[test]
        fn prepare_records_the_plane_it_is_given_and_an_unconfigured_one_stays_unrecorded() {
            let scratch = Scratch::new("memory-plane");
            scratch.init(&[("a.txt", "a\n")]);
            scratch.write("a.txt", "changed\n");
            let real = scratch.ports();
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            for plane in [
                observed(ContinuityState::Stale, ContinuityReason::PendingImport),
                MemoryPlane::NotObserved,
            ] {
                let mut request = input(&scratch, &[]);
                request.memory = plane.clone();
                let wire = json_of(
                    &prepare_for(&Idle, &tracker, &slot, &real.ports(), request).expect("prepared"),
                );
                let id = parse_handoff_id(wire["preview"]["handoffId"].as_str().expect("id"))
                    .expect("id");
                let text = real.store.load(Role::Sender, &id).expect("record");
                assert_eq!(SentRecord::decode(&text).expect("decode").memory, plane);
            }
        }

        fn claim_with(scratch: &Scratch, memory: &MemoryPlane) -> Result<(), ShellErrorCode> {
            let real = scratch.ports();
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            claim_for(
                &real.ports(),
                &scratch.workspace(),
                managed,
                None,
                &memory.clone().into(),
            )
            .map(|_| ())
            .map_err(|error| error.code)
        }

        /// A handoff this device never previewed is not this gate's to
        /// refuse: the coordinator answers `handoff-not-previewed`, and
        /// nothing is created.
        #[test]
        fn a_stale_receiver_that_never_previewed_the_handoff_gets_handoff_not_previewed() {
            let scratch = Scratch::new("claim-stale");
            scratch.init(&[("a.txt", "a\n")]);
            let stale = observed(ContinuityState::Stale, ContinuityReason::PendingImport);
            assert_eq!(
                claim_with(&scratch, &stale),
                Err(ShellErrorCode::HandoffNotPreviewed)
            );
            assert!(!scratch.store_dir().exists(), "the store was never touched");
            assert!(
                !scratch.root.join("repo-handoffs").exists(),
                "no worktree was created"
            );
        }

        /// A store that cannot say whether the handoff ended is a store
        /// failure, under its own code, not an import-pending refusal.
        #[test]
        fn a_stale_receiver_whose_store_cannot_be_read_gets_the_store_error() {
            let scratch = Scratch::new("claim-store-error");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_record(&scratch);
            let record = files_under(&scratch.store_dir())
                .into_iter()
                .map(|(path, _)| path)
                .find(|path| path.extension().is_some_and(|e| e == "record"))
                .expect("the record file");
            std::fs::write(record.with_extension("terminal"), b"no-such-state")
                .expect("a marker naming no state");
            let stale = observed(ContinuityState::Stale, ContinuityReason::PendingImport);
            assert_eq!(
                claim_with(&scratch, &stale),
                Err(ShellErrorCode::HandoffStoreUnavailable)
            );
        }

        #[test]
        fn an_unconfigured_receiver_claims_as_before() {
            let scratch = Scratch::new("claim-unconfigured");
            scratch.init(&[("a.txt", "a\n")]);
            assert_eq!(
                claim_with(&scratch, &MemoryPlane::NotObserved),
                Err(ShellErrorCode::HandoffNotPreviewed)
            );
        }

        #[test]
        fn a_configured_receiver_that_is_not_stale_claims() {
            let scratch = Scratch::new("claim-not-stale");
            scratch.init(&[("a.txt", "a\n")]);
            let watermark = ChunkId::parse("0a1b2c3d").expect("chunk id");
            for plane in [
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable,
                ),
                observed(ContinuityState::Uncertain, ContinuityReason::ExportUnproven),
                observed(
                    ContinuityState::Conflicted,
                    ContinuityReason::ManifestConflict,
                ),
                MemoryPlane::Observed(MemoryContinuity::current(watermark)),
            ] {
                assert_eq!(
                    claim_with(&scratch, &plane),
                    Err(ShellErrorCode::HandoffNotPreviewed),
                    "{plane:?} is past the gate"
                );
            }
        }

        #[test]
        fn a_handoff_already_claimed_is_acknowledged_even_while_stale() {
            let scratch = Scratch::new("claim-again");
            scratch.init(&[("a.txt", "a\n")]);
            let real = scratch.ports();
            let worktree = scratch.root.join("claimed-worktree");
            let record = ReceivedRecord {
                handoff: handoff_id(),
                agent: LogicalAgentId::new("claude-code").expect("agent"),
                project: ProjectIdentity::from_roots([oid('9')]).expect("project"),
                state: HandoffState::PublishedUnverified,
                reason: None,
                remote: "origin".to_string(),
                base: oid('a'),
                commit: oid('c'),
                manifest: ManifestDigest::from_sha256(digest(0xcd)),
                worktree: Some(worktree.clone()),
                remote_deleted: true,
                resume: None,
                released: None,
                sender_watermark: SenderWatermark::Absent,
            };
            real.store
                .save(
                    Role::Receiver,
                    &handoff_id(),
                    &record.encode().expect("encode"),
                )
                .expect("record");
            real.store
                .record_terminal(Role::Receiver, &handoff_id(), Terminal::Claimed)
                .expect("terminal");
            let stale = observed(ContinuityState::Stale, ContinuityReason::PendingImport);
            let managed = ManagedRef::new(record.agent.clone(), handoff_id());
            let claimed = claim_for(
                &real.ports(),
                &scratch.workspace(),
                managed,
                None,
                &stale.into(),
            )
            .expect("an earlier claim is acknowledged, not gated");
            assert_eq!(claimed.state, "claimed");
            assert_eq!(claimed.worktree_display_path, worktree.to_string_lossy());
        }

        #[test]
        fn the_vector_carries_the_observed_plane_beside_the_legacy_records() {
            use omnifrons_domain::handoff::vector::{
                AdapterToken, RunOutcome, RuntimePlane, StateVector,
            };
            let vector = |memory| StateVector {
                task: None,
                runtime: RuntimePlane {
                    adapter: AdapterToken::new("claude-code").expect("adapter"),
                    run: RunOutcome::NoRun,
                },
                memory,
            };
            let legacy = |wire: &serde_json::Value| {
                (wire["memoryState"].clone(), wire["memoryReason"].clone())
            };
            let stale = json_of(&HandoffVectorDto::from_vector(&vector(observed(
                ContinuityState::Stale,
                ContinuityReason::PendingImport,
            ))));
            assert_eq!(stale["memoryObservedState"], "stale");
            assert_eq!(stale["memoryObservedReason"], "pending-import");
            assert!(stale.get("memoryWatermark").is_none(), "{stale}");
            assert_eq!(
                legacy(&stale),
                (
                    serde_json::json!("uncertain"),
                    serde_json::json!("no-sync-profile")
                ),
                "the legacy records stay"
            );
            let current = json_of(&HandoffVectorDto::from_vector(&vector(
                MemoryPlane::Observed(MemoryContinuity::current(
                    ChunkId::parse("0a1b2c3d").expect("chunk id"),
                )),
            )));
            assert_eq!(current["memoryObservedState"], "current");
            assert_eq!(current["memoryObservedReason"], "watermark-published");
            assert_eq!(current["memoryWatermark"], "0a1b2c3d");
            // Not observed: the wire form is exactly today's.
            let plain = json_of(&HandoffVectorDto::from_vector(&vector(
                MemoryPlane::NotObserved,
            )));
            assert_eq!(
                plain,
                serde_json::json!({
                    "task": null,
                    "adapter": "claude-code",
                    "run": "none",
                    "memoryState": "uncertain",
                    "memoryReason": "no-sync-profile",
                })
            );
        }

        /// A configured device never reads as not observed: the conflicted
        /// manifest and the unsupported version travel as observed planes.
        #[test]
        fn a_configured_device_carries_a_conflicted_or_unsupported_reading_as_observed() {
            let device = Device::new("branches");
            device.configure();
            device.approve();
            device.modes(&["version=3.8.0"]);
            assert_eq!(
                device.plane(),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::EngramVersionUnsupported
                )
            );
            device.modes(&[]);
            std::fs::create_dir_all(device.root.join("repo/.engram")).expect(".engram");
            std::fs::write(
                device.root.join("repo/.engram/manifest.json"),
                "{\n<<<<<<< HEAD\n=======\n>>>>>>> other\n}",
            )
            .expect("manifest");
            assert_eq!(
                device.plane(),
                observed(
                    ContinuityState::Conflicted,
                    ContinuityReason::ManifestConflict
                )
            );
        }

        /// The memory reading may hash and run Engram, so a prepare that is
        /// refused for a running process or an unproven harness run reads
        /// nothing: the fake's call log stays empty.
        #[test]
        fn a_refused_prepare_runs_no_engram() {
            let device = Device::new("prepare-refused");
            device.configure();
            device.approve();
            let before = device.runs();
            let scratch = Scratch::new("prepare-refused-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            let device = std::sync::Arc::new(device);
            let observing = || -> MemoryReader {
                let observer = std::sync::Arc::clone(&device);
                Box::new(move || observer.plane())
            };
            let tracker = RunTracker::default();
            let workspace = scratch.workspace();
            let refused = read_memory_for_prepare(&Busy, &tracker, &workspace, observing())
                .expect_err("a process runs");
            assert_eq!(refused.code, ShellErrorCode::RunActive);
            tracker.record_live(tracked(&workspace, "run-1790000000-0-2"));
            let refused = read_memory_for_prepare(&Idle, &tracker, &workspace, observing())
                .expect_err("the run has not ended");
            assert_eq!(refused.code, ShellErrorCode::HarnessNotStopped);
            assert_eq!(device.runs(), before, "no Engram call was made");
            // A taken slot refuses too, and reads nothing.
            let free = RunTracker::default();
            let _held = begin_step(&free).expect("slot");
            let refused = read_memory_for_prepare(&Idle, &free, &workspace, observing())
                .expect_err("the slot is taken");
            assert_eq!(refused.code, ShellErrorCode::RunActive);
            assert_eq!(device.runs(), before, "no Engram call was made");
            // An accepted prepare does read.
            let free = RunTracker::default();
            let plane = read_memory_for_prepare(&Idle, &free, &workspace, observing())
                .expect("accepted")
                .0;
            assert!(matches!(plane, MemoryPlane::Observed(_)), "{plane:?}");
            assert!(device.runs() > before, "the accepted prepare ran Engram");
        }

        /// The reading may take as long as Engram's deadline: the launch
        /// slot is free while it runs, so no other handoff step is refused
        /// for it. Observed from inside the reader.
        #[test]
        fn the_launch_slot_is_free_while_the_memory_is_read() {
            let scratch = Scratch::new("slot-free");
            scratch.init(&[("a.txt", "a\n")]);
            let tracker = RunTracker::default();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
            let inside = std::sync::Arc::clone(&seen);
            let probe = tracker.clone();
            let reader: MemoryReader = Box::new(move || {
                // A step taken now would be refused if the slot were held.
                let taken = begin_step(&probe).map(|_| ());
                *inside.lock().expect("seen") = Some(taken.map_err(|error| error.code));
                MemoryPlane::NotObserved
            });
            read_memory_for_prepare(&Idle, &tracker, &scratch.workspace(), reader)
                .expect("accepted");
            assert_eq!(*seen.lock().expect("seen"), Some(Ok(())));
            assert!(begin_step(&tracker).is_ok(), "released after the reading");
        }

        /// A reader for `read_memory_and_take_slot`: it returns the plane
        /// `planes[n]` on its n-th call, and a run starts and ends inside
        /// the first `racing` readings, as another launch could while the
        /// slot is free.
        fn racing_readers(
            tracker: &RunTracker,
            workspace: &omnifrons_app::WorkspaceRoot,
            racing: usize,
        ) -> (
            std::sync::Arc<std::sync::atomic::AtomicUsize>,
            impl FnMut() -> MemoryReader,
        ) {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = std::sync::Arc::clone(&calls);
            let (tracker, workspace) = (tracker.clone(), workspace.clone());
            let make = move || -> MemoryReader {
                let n = counted.fetch_add(1, Ordering::SeqCst);
                let (tracker, workspace) = (tracker.clone(), workspace.clone());
                Box::new(move || {
                    if n < racing {
                        let run = tracked(&workspace, &format!("run-1790000000-0-{}", n + 10));
                        tracker.record_live(run.clone());
                        tracker.record_finished(
                            &run.run_id,
                            Some(ProcessTerminalState::Exited { code: Some(0) }),
                        );
                    }
                    // Reading n describes the memory as of the n-th state.
                    observed(
                        if n == 0 {
                            ContinuityState::Stale
                        } else {
                            ContinuityState::Uncertain
                        },
                        if n == 0 {
                            ContinuityReason::PendingImport
                        } else {
                            ContinuityReason::StatusUnreadable
                        },
                    )
                })
            };
            (calls, make)
        }

        /// A run that starts and ends while the memory is read (the slot is
        /// free) makes the prepare read again: the plane it records is
        /// never the one taken before that run.
        #[test]
        fn a_run_inside_the_reading_window_makes_the_prepare_read_again() {
            let scratch = Scratch::new("window-reread");
            scratch.init(&[("a.txt", "a\n")]);
            let tracker = RunTracker::default();
            let workspace = scratch.workspace();
            let (calls, make) = racing_readers(&tracker, &workspace, 1);
            let (_slot, plane) = read_memory_and_take_slot(&Idle, &tracker, &workspace, make)
                .expect("the second reading is undisturbed");
            assert_eq!(calls.load(Ordering::SeqCst), 2, "read again, once");
            assert_eq!(
                plane,
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                ),
                "the pre-run plane is not the one kept"
            );
        }

        /// Without a run in the window there is one reading, and the slot is
        /// the caller's.
        #[test]
        fn no_run_in_the_window_reads_once() {
            let scratch = Scratch::new("window-quiet");
            scratch.init(&[("a.txt", "a\n")]);
            let tracker = RunTracker::default();
            let workspace = scratch.workspace();
            let (calls, make) = racing_readers(&tracker, &workspace, 0);
            let (_slot, plane) =
                read_memory_and_take_slot(&Idle, &tracker, &workspace, make).expect("quiet");
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                plane,
                observed(ContinuityState::Stale, ContinuityReason::PendingImport)
            );
            assert!(begin_step(&tracker).is_err(), "the slot is held");
        }

        /// A run in the second window as well refuses with the code a busy
        /// slot gets, after exactly two readings (no loop).
        #[test]
        fn a_second_run_in_the_window_refuses_after_one_reread() {
            let scratch = Scratch::new("window-twice");
            scratch.init(&[("a.txt", "a\n")]);
            let tracker = RunTracker::default();
            let workspace = scratch.workspace();
            let (calls, make) = racing_readers(&tracker, &workspace, 2);
            let refused = read_memory_and_take_slot(&Idle, &tracker, &workspace, make)
                .map(|_| ())
                .expect_err("the memory changed again");
            assert_eq!(refused.code, ShellErrorCode::RunActive);
            assert_eq!(calls.load(Ordering::SeqCst), 2, "never a third reading");
            assert!(begin_step(&tracker).is_ok(), "no slot was kept");
        }

        /// A blocking task that fails to report (the join error) maps to an
        /// observed `uncertain` plane for a configured device, and to
        /// nothing observed for an unconfigured one, without running
        /// Engram.
        #[test]
        fn a_failed_observation_task_follows_the_configuredness() {
            let device = Device::new("task-failure");
            assert_eq!(
                plane_after_task_failure(&device.setup, &device.executables),
                MemoryPlane::NotObserved
            );
            device.configure();
            let runs = device.runs();
            assert_eq!(
                plane_after_task_failure(&device.setup, &device.executables),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
            assert_eq!(device.runs(), runs, "Engram was not run");
            // An unreadable configuration file is a configured device too.
            let broken = Device::new("task-failure-broken");
            std::fs::write(
                broken.root.join(crate::memory_state::MEMORY_CONFIG_FILE),
                "{ not json",
            )
            .expect("corrupt file");
            assert_eq!(
                plane_after_task_failure(&broken.setup, &broken.executables),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
        }

        /// A panic in the observation of a configured device is an observed
        /// `uncertain` plane and the prepare still proceeds with it; never
        /// "not observed" and never a failed prepare.
        #[test]
        fn a_panicking_observation_is_an_observed_uncertain_plane_and_prepare_proceeds() {
            let scratch = Scratch::new("panicking-reader");
            scratch.init(&[("a.txt", "a\n")]);
            scratch.write("a.txt", "changed\n");
            let tracker = RunTracker::default();
            let reader: MemoryReader = Box::new(|| panic!("the observer panicked"));
            let (plane, _) = read_memory_for_prepare(&Idle, &tracker, &scratch.workspace(), reader)
                .expect("the reading never fails the prepare");
            assert_eq!(
                plane,
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
            let real = scratch.ports();
            let slot = begin_step(&tracker).expect("slot");
            let mut request = input(&scratch, &[]);
            request.memory = plane.clone();
            let wire = json_of(
                &prepare_for(&Idle, &tracker, &slot, &real.ports(), request).expect("prepared"),
            );
            let id =
                parse_handoff_id(wire["preview"]["handoffId"].as_str().expect("id")).expect("id");
            let text = real.store.load(Role::Sender, &id).expect("record");
            assert_eq!(SentRecord::decode(&text).expect("decode").memory, plane);
        }

        /// The guard is the same for a panicking observation on the claim
        /// path: the reading `handoff_claim` takes is guarded too.
        #[test]
        fn a_guarded_reading_turns_a_panic_into_observed_uncertain() {
            let plane = read_guarded(Box::new(|| panic!("boom")));
            assert_eq!(plane, unreadable_plane());
            assert_eq!(
                plane,
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
            assert_eq!(
                read_guarded(Box::new(|| MemoryPlane::NotObserved)),
                MemoryPlane::NotObserved
            );
        }

        /// A device with no memory configuration, whether the file is
        /// absent or even its directory is, is never an error path: the
        /// reading is `NotConfigured` and the plane `NotObserved`
        /// (envelope 1.1), with nothing run.
        #[test]
        fn an_unconfigured_device_never_takes_an_error_path() {
            let device = Device::new("never-errors");
            let reading =
                observe_reading(&device.setup, &device.executables, &device.factory(), NOW)
                    .expect("an absent configuration is a reading, not an error");
            assert_eq!(reading.1.reason(), ContinuityReason::NotConfigured);
            assert_eq!(device.plane(), MemoryPlane::NotObserved);
            let absent = MemorySetup::under(&device.root.join("no-such-dir/deeper"));
            let reading = observe_reading(&absent, &device.executables, &device.factory(), NOW)
                .expect("a missing directory is a reading, not an error");
            assert_eq!(reading.1.reason(), ContinuityReason::NotConfigured);
            assert_eq!(
                handoff_memory_plane(&absent, &device.executables, &device.factory(), None, NOW),
                MemoryPlane::NotObserved
            );
            assert_eq!(device.runs(), 0, "nothing ran");
        }

        /// Every file under `dir` with its bytes, sorted by path.
        fn files_under(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
            let mut found = Vec::new();
            let mut pending = vec![dir.to_path_buf()];
            while let Some(next) = pending.pop() {
                for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        pending.push(path);
                    } else {
                        let bytes = std::fs::read(&path).unwrap_or_default();
                        found.push((path, bytes));
                    }
                }
            }
            found.sort();
            found
        }

        fn git_output(scratch: &Scratch, args: &[&str]) -> String {
            let output = std::process::Command::new("git")
                .current_dir(scratch.repo())
                .args(args)
                .env("HOME", scratch.root.join("home"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .expect("git runs");
            String::from_utf8_lossy(&output.stdout).into_owned()
        }

        /// A receiver record in `PublishedUnverified` that nobody has
        /// claimed, whose preview saw no watermark.
        fn save_previewed_record(scratch: &Scratch) {
            save_previewed_with(scratch, SenderWatermark::Absent);
        }

        /// The same record, holding what the preview kept of the sender's
        /// watermark.
        fn save_previewed_with(scratch: &Scratch, sender_watermark: SenderWatermark) {
            let record = ReceivedRecord {
                handoff: handoff_id(),
                agent: LogicalAgentId::new("claude-code").expect("agent"),
                project: ProjectIdentity::from_roots([oid('9')]).expect("project"),
                state: HandoffState::PublishedUnverified,
                reason: None,
                remote: "origin".to_string(),
                base: oid('a'),
                commit: oid('c'),
                manifest: ManifestDigest::from_sha256(digest(0xcd)),
                worktree: None,
                remote_deleted: false,
                resume: None,
                released: None,
                sender_watermark,
            };
            scratch
                .ports()
                .store
                .save(
                    Role::Receiver,
                    &handoff_id(),
                    &record.encode().expect("encode"),
                )
                .expect("record");
        }

        /// The command's own composition: a real observation of a device
        /// with pending imports gates a previewed claim, and the refusal
        /// leaves the store, the refs, the worktrees and the terminal as
        /// they were.
        #[test]
        fn a_stale_device_refuses_a_previewed_claim_and_creates_nothing() {
            let device = Device::new("claim-gate-stale");
            device.configure();
            device.approve();
            device.modes(&["counts=4,6,2"]);
            let plane = device.plane();
            assert_eq!(
                plane,
                observed(ContinuityState::Stale, ContinuityReason::PendingImport)
            );
            let scratch = Scratch::new("claim-gate-previewed");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_record(&scratch);
            let store = files_under(&scratch.store_dir());
            let refs = git_output(&scratch, &["for-each-ref"]);
            let worktrees = git_output(&scratch, &["worktree", "list", "--porcelain"]);
            let siblings = std::fs::read_dir(&scratch.root).expect("root").count();
            assert_eq!(
                claim_with(&scratch, &plane),
                Err(ShellErrorCode::MemoryImportPending)
            );
            assert_eq!(files_under(&scratch.store_dir()), store, "store unchanged");
            assert_eq!(git_output(&scratch, &["for-each-ref"]), refs, "no ref");
            assert_eq!(
                git_output(&scratch, &["worktree", "list", "--porcelain"]),
                worktrees,
                "no worktree registered"
            );
            assert_eq!(
                std::fs::read_dir(&scratch.root).expect("root").count(),
                siblings,
                "no worktree directory"
            );
            assert!(matches!(
                scratch
                    .ports()
                    .store
                    .terminal(Role::Receiver, &handoff_id()),
                Ok(None)
            ));
            // Control: the same previewed handoff, not observed, passes the gate.
            assert_ne!(
                claim_with(&scratch, &MemoryPlane::NotObserved),
                Err(ShellErrorCode::MemoryImportPending)
            );
        }

        /// Nothing pending (zero to import) is not `stale`: the gate stays open.
        #[test]
        fn a_device_with_nothing_pending_does_not_gate_a_previewed_claim() {
            let device = Device::new("claim-gate-zero");
            device.configure();
            device.approve();
            device.modes(&["counts=3,3,0"]);
            let plane = device.plane();
            assert_ne!(
                plane.observed().map(MemoryContinuity::state),
                Some(ContinuityState::Stale)
            );
            let scratch = Scratch::new("claim-gate-zero-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_record(&scratch);
            assert_ne!(
                claim_with(&scratch, &plane),
                Err(ShellErrorCode::MemoryImportPending)
            );
        }

        /// A device whose memory configuration file exists but cannot be
        /// read is configured: its memory cannot be observed, which is an
        /// observation, not an unconfigured device (verifier advisory 1).
        #[test]
        fn a_device_whose_memory_configuration_cannot_be_read_carries_observed_uncertain() {
            let device = Device::new("corrupt-config");
            device.configure();
            device.approve();
            std::fs::write(device.root.join("memory.json"), b"{not json").expect("corrupt");
            assert_eq!(
                device.plane(),
                observed(
                    ContinuityState::Uncertain,
                    ContinuityReason::StatusUnreadable
                )
            );
        }

        // ---- RSP-001-R9, delivery 2: the receiver's watermark check -------

        /// The chunk the sender's `current` plane names.
        const WATERMARK: &str = "a1b2c3d4";

        fn watermark() -> ChunkId {
            ChunkId::parse(WATERMARK).expect("chunk id")
        }

        /// A configured, approved device whose local manifest holds
        /// `chunks`, with `counts` as Engram's status.
        fn receiver(label: &str, counts: &str, chunks: &[&str]) -> Device {
            let device = Device::new(label);
            device.configure();
            device.approve();
            device.modes(&[counts]);
            let ids: Vec<String> = chunks
                .iter()
                .map(|id| format!("{{\"id\":\"{id}\"}}"))
                .collect();
            std::fs::create_dir_all(device.root.join("repo/.engram")).expect(".engram");
            std::fs::write(
                device.root.join("repo/.engram/manifest.json"),
                format!("{{\"version\":1,\"chunks\":[{}]}}", ids.join(",")),
            )
            .expect("manifest");
            device
        }

        fn claim_receiving(
            scratch: &Scratch,
            device: &Device,
            sender: Option<ChunkId>,
        ) -> Result<(), ShellErrorCode> {
            save_previewed_with(
                scratch,
                sender.map_or(SenderWatermark::Absent, SenderWatermark::Published),
            );
            claim_recorded(scratch, device)
        }

        /// Claim with whatever record the scratch holds, as the command
        /// does: the device's own fresh reading, and the record's key.
        fn claim_recorded(scratch: &Scratch, device: &Device) -> Result<(), ShellErrorCode> {
            let memory = receiver_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                None,
                NOW,
            );
            let real = scratch.ports();
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            claim_for(&real.ports(), &scratch.workspace(), managed, None, &memory)
                .map(|_| ())
                .map_err(|error| error.code)
        }

        /// A store that counts the terminal reads it is asked for.
        struct CountingStore<'a> {
            inner: &'a FsHandoffStore,
            terminals: std::cell::Cell<u32>,
            /// The next this many record reads fail, as a transiently
            /// unavailable store.
            fail_loads: std::cell::Cell<u32>,
        }

        impl HandoffStore for CountingStore<'_> {
            fn save(
                &self,
                role: Role,
                id: &HandoffId,
                record: &str,
            ) -> Result<(), HandoffStoreError> {
                self.inner.save(role, id, record)
            }

            fn load(&self, role: Role, id: &HandoffId) -> Result<String, HandoffStoreError> {
                if self.fail_loads.get() > 0 {
                    self.fail_loads.set(self.fail_loads.get() - 1);
                    return Err(HandoffStoreError::Unavailable);
                }
                self.inner.load(role, id)
            }

            fn list(&self, role: Role) -> Result<Vec<HandoffId>, HandoffStoreError> {
                self.inner.list(role)
            }

            fn terminal(
                &self,
                role: Role,
                id: &HandoffId,
            ) -> Result<Option<Terminal>, HandoffStoreError> {
                self.terminals.set(self.terminals.get() + 1);
                self.inner.terminal(role, id)
            }

            fn record_terminal(
                &self,
                role: Role,
                id: &HandoffId,
                terminal: Terminal,
            ) -> Result<(), HandoffStoreError> {
                self.inner.record_terminal(role, id, terminal)
            }

            fn discard(&self, role: Role, id: &HandoffId) -> Result<(), HandoffStoreError> {
                self.inner.discard(role, id)
            }

            fn consent(&self, key: &ConsentKey) -> Result<Option<Sha256Digest>, HandoffStoreError> {
                self.inner.consent(key)
            }

            fn save_consent(
                &self,
                key: &ConsentKey,
                digest: &Sha256Digest,
            ) -> Result<(), HandoffStoreError> {
                self.inner.save_consent(key, digest)
            }
        }

        /// What the coordinator answers for the scratch's made-up previewed
        /// record once a gate lets the claim through: the scratch's remote
        /// has no consent yet. The positive tests below pin it, so "past the
        /// gate" means the coordinator really ran.
        const PAST_THE_GATE: Result<(), ShellErrorCode> = Err(ShellErrorCode::ConsentNeeded);

        /// A configured receiver that does not hold the chunk the sender
        /// published is refused, and the refusal creates nothing and
        /// leaves the received record byte for byte as it was.
        #[test]
        fn a_configured_receiver_missing_the_watermark_is_refused_and_creates_nothing() {
            let device = receiver("w-missing", "counts=3,3,0", &["deadbeef"]);
            let scratch = Scratch::new("w-missing-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let store = files_under(&scratch.store_dir());
            let refs = git_output(&scratch, &["for-each-ref"]);
            let siblings = std::fs::read_dir(&scratch.root).expect("root").count();
            assert_eq!(
                claim_recorded(&scratch, &device),
                Err(ShellErrorCode::MemoryImportPending)
            );
            assert_eq!(
                files_under(&scratch.store_dir()),
                store,
                "the received record and the store are byte-identical"
            );
            assert_eq!(git_output(&scratch, &["for-each-ref"]), refs, "no ref");
            assert_eq!(
                std::fs::read_dir(&scratch.root).expect("root").count(),
                siblings,
                "no worktree directory"
            );
            assert!(matches!(
                scratch
                    .ports()
                    .store
                    .terminal(Role::Receiver, &handoff_id()),
                Ok(None)
            ));
        }

        /// The same handoff, with the chunk in the local manifest and
        /// nothing pending, is past the gate: the coordinator answers.
        #[test]
        fn a_receiver_holding_the_watermark_with_nothing_pending_claims() {
            let device = receiver("w-held", "counts=3,3,0", &["deadbeef", WATERMARK]);
            let scratch = Scratch::new("w-held-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            assert_eq!(
                claim_receiving(&scratch, &device, Some(watermark())),
                PAST_THE_GATE
            );
        }

        /// A chunk held but an import still pending is not enough.
        #[test]
        fn a_receiver_holding_the_watermark_with_an_import_pending_is_refused() {
            let device = receiver("w-pending", "counts=3,3,1", &[WATERMARK]);
            let scratch = Scratch::new("w-pending-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            assert_eq!(
                claim_receiving(&scratch, &device, Some(watermark())),
                Err(ShellErrorCode::MemoryImportPending)
            );
        }

        /// A reading that cannot say whether anything is pending proves
        /// nothing, so it does not pass the watermark check.
        #[test]
        fn a_receiver_that_cannot_read_its_pending_count_is_refused() {
            let device = receiver("w-unreadable", "status-garbage", &[WATERMARK]);
            let scratch = Scratch::new("w-unreadable-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            assert_eq!(
                claim_receiving(&scratch, &device, Some(watermark())),
                Err(ShellErrorCode::MemoryImportPending)
            );
        }

        /// Delivery 1's rule stays: a vector without a watermark passes a
        /// device that is not stale, whatever its manifest holds.
        #[test]
        fn a_vector_without_a_watermark_keeps_delivery_ones_rule() {
            let device = receiver("w-none", "counts=3,3,0", &[]);
            let scratch = Scratch::new("w-none-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            assert_eq!(claim_receiving(&scratch, &device, None), PAST_THE_GATE);
        }

        /// A record from before the preview kept the watermark cannot say
        /// whether one was there: the claim asks for a new preview (a
        /// conservative refusal, not delivery 1's pass), and changes
        /// nothing.
        #[test]
        fn a_record_without_the_recorded_watermark_asks_for_a_new_preview() {
            let device = receiver("w-unrecorded", "counts=3,3,0", &[WATERMARK]);
            let scratch = Scratch::new("w-unrecorded-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Unrecorded);
            let store = files_under(&scratch.store_dir());
            assert_eq!(
                claim_recorded(&scratch, &device),
                Err(ShellErrorCode::HandoffNotPreviewed)
            );
            assert_eq!(files_under(&scratch.store_dir()), store, "nothing written");
        }

        /// The lookup is the stored record, with no remote call: the claim
        /// never fetches. A record naming a commit the receiver does not
        /// hold, on a repository whose remote is unreachable, still
        /// reaches the same gate answer.
        #[test]
        fn the_watermark_lookup_reads_the_stored_record_and_fetches_nothing() {
            let device = receiver("w-local", "counts=3,3,0", &["deadbeef"]);
            let scratch = Scratch::new("w-local-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let refs = git_output(&scratch, &["for-each-ref"]);
            assert_eq!(
                claim_recorded(&scratch, &device),
                Err(ShellErrorCode::MemoryImportPending)
            );
            assert_eq!(
                git_output(&scratch, &["for-each-ref"]),
                refs,
                "no received ref was fetched"
            );
            assert!(
                !scratch.root.join("repo/.git/FETCH_HEAD").exists(),
                "nothing was fetched"
            );
        }

        /// An unconfigured receiver is unchanged: the record is not even
        /// read (it is unreadable here), and Engram never runs.
        #[test]
        fn an_unconfigured_receiver_never_reads_the_senders_watermark() {
            let device = Device::new("w-unconfigured");
            let scratch = Scratch::new("w-unconfigured-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Unrecorded);
            assert_eq!(claim_recorded(&scratch, &device), PAST_THE_GATE);
            assert_eq!(device.runs(), 0, "nothing ran");
        }

        /// A stale receiver is refused by delivery 1's rule before the
        /// watermark is considered, even when the record holds one.
        #[test]
        fn a_stale_receiver_is_refused_before_the_watermark_is_considered() {
            let device = receiver("w-stale", "counts=4,6,2", &[WATERMARK]);
            let scratch = Scratch::new("w-stale-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let memory = receiver_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                None,
                NOW,
            );
            let real = scratch.ports();
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            let refused = claim_for(&real.ports(), &scratch.workspace(), managed, None, &memory)
                .expect_err("stale");
            assert_eq!(refused.code, ShellErrorCode::MemoryImportPending);
            assert_eq!(refused.message, "import memory first");
        }

        /// A claim on a configured receiver that is not stale, counted in
        /// terminal reads, with the record holding `sender`.
        fn terminal_reads(
            label: &str,
            chunks: &[&str],
            sender: SenderWatermark,
        ) -> (u32, Result<(), ShellErrorCode>) {
            let device = receiver(label, "counts=3,3,0", chunks);
            let scratch = Scratch::new(label);
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, sender);
            let memory = receiver_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                None,
                NOW,
            );
            let real = scratch.ports();
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            let counted = CountingStore {
                inner: &real.store,
                terminals: std::cell::Cell::new(0),
                fail_loads: std::cell::Cell::new(0),
            };
            let ports = HandoffPorts {
                store: &counted,
                ..real.ports()
            };
            let result = claim_for(&ports, &scratch.workspace(), managed, None, &memory)
                .map(|_| ())
                .map_err(|error| error.code);
            (counted.terminals.get(), result)
        }

        /// The gate reads the terminal only when it could refuse: a vector
        /// without a watermark goes straight to the coordinator, whose own
        /// read is the only one (so a store error there surfaces through
        /// the coordinator, as at the baseline); a watermark makes the gate
        /// read it first.
        #[test]
        fn the_terminal_is_read_only_when_a_gate_could_refuse() {
            assert_eq!(
                terminal_reads("t-absent", &[], SenderWatermark::Absent),
                (1, PAST_THE_GATE),
                "the coordinator's read only"
            );
            assert_eq!(
                terminal_reads(
                    "t-held",
                    &[WATERMARK],
                    SenderWatermark::Published(watermark())
                ),
                (2, PAST_THE_GATE),
                "the gate's read, then the coordinator's"
            );
            assert_eq!(
                terminal_reads("t-missing", &[], SenderWatermark::Published(watermark())),
                (1, Err(ShellErrorCode::MemoryImportPending)),
                "the gate's read, then the refusal"
            );
        }

        /// The gate's own read of the received record failing is a refusal
        /// with the store code, never a pass (R3-001): the coordinator's own
        /// read would succeed, so only the gate's failure refuses.
        #[test]
        fn a_configured_receiver_whose_record_read_fails_is_refused() {
            let device = receiver("w-load", "counts=3,3,0", &[WATERMARK]);
            let scratch = Scratch::new("w-load-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let memory = receiver_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                None,
                NOW,
            );
            let real = scratch.ports();
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            let failing = CountingStore {
                inner: &real.store,
                terminals: std::cell::Cell::new(0),
                fail_loads: std::cell::Cell::new(1),
            };
            let ports = HandoffPorts {
                store: &failing,
                ..real.ports()
            };
            let refused = claim_for(&ports, &scratch.workspace(), managed, None, &memory)
                .expect_err("refused");
            assert_eq!(refused.code, ShellErrorCode::HandoffStoreUnavailable);
            assert_eq!(failing.terminals.get(), 0, "the claim went no further");
        }

        /// A received record that reads but cannot be decoded (its
        /// `sender-watermark` names no chunk) is a store failure at the
        /// gate, never a pass: the gate cannot tell what the preview
        /// recorded.
        #[test]
        fn a_configured_receiver_whose_record_cannot_be_decoded_is_refused() {
            let device = receiver("w-malformed", "counts=3,3,0", &[WATERMARK]);
            let scratch = Scratch::new("w-malformed-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let record = files_under(&scratch.store_dir())
                .into_iter()
                .map(|(path, _)| path)
                .find(|path| path.extension().is_some_and(|e| e == "record"))
                .expect("the record file");
            let text = std::fs::read_to_string(&record).expect("the record");
            let recorded = format!("sender-watermark=8:{WATERMARK}\n");
            assert_eq!(text.matches(&recorded).count(), 1, "{text}");
            std::fs::write(
                &record,
                text.replace(&recorded, "sender-watermark=8:zzzzzzzz\n"),
            )
            .expect("an undecodable watermark");
            let memory = receiver_memory(
                &device.setup,
                &device.executables,
                &device.factory(),
                None,
                NOW,
            );
            let real = scratch.ports();
            let counting = CountingStore {
                inner: &real.store,
                terminals: std::cell::Cell::new(0),
                fail_loads: std::cell::Cell::new(0),
            };
            let ports = HandoffPorts {
                store: &counting,
                ..real.ports()
            };
            let managed = ManagedRef::new(
                LogicalAgentId::new("claude-code").expect("agent"),
                handoff_id(),
            );
            let refused = claim_for(&ports, &scratch.workspace(), managed, None, &memory)
                .expect_err("refused");
            assert_eq!(refused.code, ShellErrorCode::HandoffStoreUnavailable);
            assert_eq!(counting.terminals.get(), 0, "the claim went no further");
        }

        /// A watermark makes the gate read the terminal, and a store that
        /// cannot say whether the handoff ended is a store failure there,
        /// not an import-pending refusal.
        #[test]
        fn a_receiver_with_a_watermark_whose_store_cannot_be_read_gets_the_store_error() {
            let device = receiver("w-store", "counts=3,3,0", &[WATERMARK]);
            let scratch = Scratch::new("w-store-scratch");
            scratch.init(&[("a.txt", "a\n")]);
            save_previewed_with(&scratch, SenderWatermark::Published(watermark()));
            let record = files_under(&scratch.store_dir())
                .into_iter()
                .map(|(path, _)| path)
                .find(|path| path.extension().is_some_and(|e| e == "record"))
                .expect("the record file");
            std::fs::write(record.with_extension("terminal"), b"no-such-state")
                .expect("a marker naming no state");
            assert_eq!(
                claim_recorded(&scratch, &device),
                Err(ShellErrorCode::HandoffStoreUnavailable)
            );
        }

        /// The sender is proposed, never blocked: a `publication-pending`
        /// plane prepares as usual and sets the proposal flag; any other
        /// plane leaves the wire form as it was.
        #[test]
        fn a_publication_pending_plane_proposes_publishing_and_never_blocks() {
            let scratch = Scratch::new("propose");
            scratch.init(&[("a.txt", "a\n")]);
            scratch.write("a.txt", "changed\n");
            let real = scratch.ports();
            let tracker = RunTracker::default();
            let slot = begin_step(&tracker).expect("slot");
            for (plane, proposed) in [
                (
                    observed(
                        ContinuityState::PublicationPending,
                        ContinuityReason::ExportNotPublished,
                    ),
                    true,
                ),
                (
                    MemoryPlane::Observed(MemoryContinuity::current(watermark())),
                    false,
                ),
                (MemoryPlane::NotObserved, false),
            ] {
                let mut request = input(&scratch, &[]);
                request.memory = plane.clone();
                let wire = json_of(
                    &prepare_for(&Idle, &tracker, &slot, &real.ports(), request).expect("prepared"),
                );
                assert_eq!(wire["recorded"], true, "{plane:?} is prepared");
                if proposed {
                    assert_eq!(wire["publishMemoryFirst"], true);
                } else {
                    assert!(wire.get("publishMemoryFirst").is_none(), "{wire}");
                }
            }
        }
    }
}
