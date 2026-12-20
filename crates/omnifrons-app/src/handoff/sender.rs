//! The sender's coordinators: prepare, approve, consent, the public-remote
//! confirmation, publish, cancel, and the list of sent handoffs.

use std::path::{Path, PathBuf};

use omnifrons_domain::adapter::AdapterId;
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::candidate::{ApprovalBinding, CandidatePolicy};
use omnifrons_domain::handoff::envelope::EnvelopeFields;
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, LogicalAgentId, ManagedRef};
use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::{
    AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector, TaskError,
};
use omnifrons_domain::outbox::{OutboxPath, RunId};
use omnifrons_domain::scope::ProcessTerminalState;
use omnifrons_domain::switch_checkpoint::Unproven;

use super::git_port::{PushResult, RefCreated, RefDeleted, RemoteDeleted, RemoteRejection};
use super::record::{SentRecord, UncertainReason};
use super::resume::UnreadableReason;
use super::store::{Role, Terminal};
use super::{
    ConsentCheck, HandoffError, HandoffPorts, HandoffStoreError, Preview, candidate,
    checked_remote, consent_key, consent_request, message, new_handoff_id, project_of, repository,
    require_consent,
};

/// The harness run as the shell observed it after stopping it: the same
/// facts the switch's `OutgoingRun` carries, adapter included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRun {
    /// The run, or `None` when no run was live.
    pub run: Option<RunId>,
    /// Its terminal state, or `None` when it was not seen to end.
    pub terminal: Option<ProcessTerminalState>,
    /// The adapter that ran it: the runtime plane names this adapter, not
    /// the one the panel has selected since, which may differ. `None` when
    /// there is no run, or the caller could not name it; the plane then
    /// falls back to the handoff's logical agent.
    pub adapter: Option<AdapterId>,
}

impl HarnessRun {
    /// Stop-first quiescence, as the switch checkpoint proves it: no run,
    /// or a run that exited or was killed with every descendant stopped.
    ///
    /// # Errors
    /// [`Unproven::RunNotTerminal`] or [`Unproven::DescendantsUnproven`].
    pub const fn quiescence(&self) -> Result<(), Unproven> {
        match (&self.run, self.terminal) {
            (None, _) => Ok(()),
            (Some(_), None) => Err(Unproven::RunNotTerminal),
            (Some(_), Some(ProcessTerminalState::OrphanRiskUncertain)) => {
                Err(Unproven::DescendantsUnproven)
            }
            (Some(_), Some(ProcessTerminalState::Exited { .. } | ProcessTerminalState::Killed)) => {
                Ok(())
            }
        }
    }
}

impl HarnessRun {
    /// How the run ended, as the runtime plane carries it: only a proven
    /// end (or no run) has an outcome.
    ///
    /// # Errors
    /// What [`Self::quiescence`] refuses.
    pub fn outcome(&self) -> Result<RunOutcome, Unproven> {
        self.quiescence()?;
        Ok(match self.terminal {
            Some(ProcessTerminalState::Exited { code }) if self.run.is_some() => {
                RunOutcome::Exited { code }
            }
            Some(ProcessTerminalState::Killed) if self.run.is_some() => RunOutcome::Killed,
            _ => RunOutcome::NoRun,
        })
    }
}

/// The runtime plane after `run` ended `outcome`: the adapter that ran
/// it, so a run of another adapter than the panel's current one is never
/// attributed to that one; with no run, or none the caller could name,
/// the logical `agent`. `None` when the adapter is not an adapter token.
fn runtime_plane(
    run: &HarnessRun,
    agent: &LogicalAgentId,
    outcome: RunOutcome,
) -> Option<RuntimePlane> {
    let named = run
        .run
        .as_ref()
        .and_then(|_| run.adapter.as_ref().map(AdapterId::as_str));
    AdapterToken::new(named.unwrap_or_else(|| agent.as_str())).map(|adapter| RuntimePlane {
        adapter,
        run: outcome,
    })
}

/// What [`prepare`] needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRequest {
    /// The repository's worktree root.
    pub repo: PathBuf,
    /// The logical agent handing off (the agent definition's id).
    pub agent: LogicalAgentId,
    /// The harness run, stopped first.
    pub harness: HarnessRun,
    /// The project's declared outbox.
    pub outbox: OutboxPath,
    /// The untracked and binary paths the user opted in (S3).
    pub selected: Vec<RepoPath>,
    /// The memory plane the source device observed at preparation
    /// (RSP-001 S4f): [`MemoryPlane::NotObserved`] on a device with no
    /// memory sync configured, which keeps the envelope at 1.1. It travels
    /// with the handoff as recorded here, so a publish that resumes later
    /// writes the same plane.
    pub memory: MemoryPlane,
}

/// A prepared handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The preview the user approves; its handoff id names the record.
    pub preview: Preview,
    /// The remote it would publish to, the branch's upstream.
    pub remote: Option<String>,
    /// Whether a record was stored: only a built candidate is.
    pub recorded: bool,
}

/// A published handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    /// The handoff.
    pub handoff: HandoffId,
    /// The managed ref it is published on.
    pub managed_ref: ManagedRef,
    /// The handoff commit.
    pub commit: GitObjectId,
    /// `published-unverified`.
    pub state: HandoffState,
}

/// What a cancel did with one ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefCleanup {
    /// The ref was deleted.
    Deleted,
    /// Nothing to delete: never created, or already gone.
    Absent,
    /// The ref is absent or points elsewhere; it was left alone.
    NotAtExpected,
}

/// A cancelled handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cancelled {
    /// The local managed ref.
    pub local_ref: RefCleanup,
    /// The remote managed ref.
    pub remote_ref: RefCleanup,
}

/// One handoff this device prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentSummary {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent.
    pub agent: LogicalAgentId,
    /// Its state, terminal ones included.
    pub state: HandoffState,
    /// Why it is `uncertain`.
    pub reason: Option<UncertainReason>,
    /// The handoff commit, once created.
    pub commit: Option<GitObjectId>,
    /// When it was prepared, from its id.
    pub created_unix_seconds: u64,
}

/// Prepare a handoff once the harness is stopped: build the candidate,
/// classify and scan every path, and record `prepared` with the approval
/// binding. The user's index, `HEAD` and branch are never touched.
///
/// # Errors
/// [`HandoffError::HarnessActive`] while the run is not proven stopped;
/// [`HandoffError::NotRepositoryRoot`], [`HandoffError::ShallowRepository`],
/// [`HandoffError::WorktreeChanged`], or a Git or store failure. Blocks
/// are not errors: the preview lists them.
pub fn prepare(
    ports: &HandoffPorts<'_>,
    request: PrepareRequest,
) -> Result<Prepared, HandoffError> {
    let outcome = request
        .harness
        .outcome()
        .map_err(HandoffError::HarnessActive)?;
    let runtime = runtime_plane(&request.harness, &request.agent, outcome);
    let handoff = new_handoff_id(ports)?;
    let policy = CandidatePolicy::new(request.outbox.clone());
    let built = candidate::build(ports, &request.repo, &handoff, &policy, &request.selected)?;
    let remote = built.facts.upstream_remote.clone();
    let (Some(binding), Some(manifest), Some(project)) = (
        built.preview.binding(),
        built.preview.manifest().cloned(),
        project_of(&built.facts.root_commits),
    ) else {
        return Ok(Prepared {
            preview: built.preview,
            remote,
            recorded: false,
        });
    };
    let record = SentRecord {
        handoff: handoff.clone(),
        agent: request.agent,
        project,
        state: HandoffState::INITIAL,
        reason: None,
        binding,
        outbox: request.outbox,
        remote: remote.clone(),
        selected: request.selected,
        approved: false,
        public_confirmed: false,
        commit: None,
        ref_created: false,
        pushed: false,
        manifest,
        runtime,
        task: None,
        memory: request.memory,
    };
    save(ports, &record)?;
    Ok(Prepared {
        preview: built.preview,
        remote,
        recorded: true,
    })
}

/// Approve a prepared handoff with no task, keeping the runtime plane
/// prepare recorded: rebuild its candidate and bind it. See
/// [`approve_with_task`].
///
/// # Errors
/// As [`approve_with_task`], except [`HandoffError::TaskRefused`] and
/// [`HandoffError::HarnessActive`].
pub fn approve(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
) -> Result<ApprovalBinding, HandoffError> {
    approve_checked(ports, repo, handoff, None, None)
}

/// Approve a prepared handoff: check the edited `task` and the `run` seen
/// now, rebuild its candidate and bind it. A `task` that is empty or only
/// whitespace, or `None`, means no task. The runtime plane becomes the
/// run seen at approval, so a run that ended after prepare is the one the
/// vector names, and a record prepared before the runtime plane existed
/// still carries its task. Both are checked before anything else
/// changes, so a refusal leaves the record as it was.
///
/// # Errors
/// [`HandoffError::TaskRefused`] for a task that is too long, holds a
/// control character, a secret-shaped value or an absolute path (R18),
/// [`HandoffError::HarnessActive`] when `run` is not proven ended,
/// [`HandoffError::NotApprovable`] while a block remains,
/// [`HandoffError::Drift`] when the rebuilt candidate differs from the
/// preview, [`HandoffError::WrongState`] past `prepared`,
/// [`HandoffError::Concluded`] once ended, [`HandoffError::NotFound`].
pub fn approve_with_task(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
    task: Option<&str>,
    run: &HarnessRun,
) -> Result<ApprovalBinding, HandoffError> {
    approve_checked(ports, repo, handoff, task, Some(run))
}

/// [`approve_with_task`]; with no `run`, the recorded runtime plane stays.
fn approve_checked(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
    task: Option<&str>,
    run: Option<&HarnessRun>,
) -> Result<ApprovalBinding, HandoffError> {
    let mut record = load_open(ports, handoff)?;
    if record.state != HandoffState::Prepared {
        return Err(HandoffError::WrongState(record.state));
    }
    let observed = run
        .map(|run| run.outcome().map(|outcome| (run, outcome)))
        .transpose()
        .map_err(HandoffError::HarnessActive)?;
    let task = match task.map(HandoffTask::new) {
        None | Some(Err(TaskError::Empty)) => None,
        Some(Ok(task)) => Some(task),
        Some(Err(reason)) => return Err(HandoffError::TaskRefused(reason)),
    };
    let policy = CandidatePolicy::new(record.outbox.clone());
    let built = candidate::build(ports, repo, handoff, &policy, &record.selected)?;
    let binding = built
        .preview
        .approve()
        .map_err(HandoffError::NotApprovable)?;
    record
        .binding
        .check(&binding)
        .map_err(HandoffError::Drift)?;
    record.approved = true;
    record.task = task;
    if let Some((run, outcome)) = observed {
        record.runtime = runtime_plane(run, &record.agent, outcome);
    }
    save(ports, &record)?;
    Ok(binding)
}

/// Whether consent holds for the current branch's upstream remote, and
/// what to show when it does not (S6).
///
/// # Errors
/// [`HandoffError::NoUpstream`], [`HandoffError::RemoteRefused`], or a
/// Git or store failure.
pub fn check_consent(ports: &HandoffPorts<'_>, repo: &Path) -> Result<ConsentCheck, HandoffError> {
    let facts = repository(ports, repo)?;
    let remote = facts.upstream_remote.ok_or(HandoffError::NoUpstream)?;
    let urls = checked_remote(ports, repo, &remote)?;
    match require_consent(ports, repo, &facts.root_commits, &remote, &urls) {
        Ok(()) => Ok(ConsentCheck::Granted { remote }),
        Err(HandoffError::ConsentNeeded(request)) => Ok(ConsentCheck::Needed(*request)),
        Err(error) => Err(error),
    }
}

/// Grant consent for `remote`'s configuration as it was shown: `shown`
/// is the [`super::ConsentRequest::digest`] the user saw.
///
/// # Errors
/// [`HandoffError::ConsentChanged`] when the configuration changed since,
/// [`HandoffError::RemoteRefused`], or a Git or store failure.
pub fn grant_consent(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    remote: &str,
    shown: &Sha256Digest,
) -> Result<(), HandoffError> {
    let facts = repository(ports, repo)?;
    let urls = checked_remote(ports, repo, remote)?;
    let request = consent_request(ports, repo, remote, &urls)?;
    if &request.digest != shown {
        return Err(HandoffError::ConsentChanged(Box::new(request)));
    }
    let key = consent_key(ports, &facts.root_commits, remote);
    ports.store.save_consent(&key, &request.digest)?;
    Ok(())
}

/// Confirm publishing `handoff` to a remote that may be public
/// (HTP-001-R17). Every remote counts as possibly public until a private
/// mark exists (feature-document assumption).
///
/// # Errors
/// [`HandoffError::WrongState`] once published, [`HandoffError::Concluded`],
/// [`HandoffError::NotFound`], or a store failure.
pub fn confirm_public_remote(
    ports: &HandoffPorts<'_>,
    handoff: &HandoffId,
) -> Result<(), HandoffError> {
    let mut record = load_open(ports, handoff)?;
    if !matches!(
        record.state,
        HandoffState::Prepared | HandoffState::PublicationPending
    ) {
        return Err(HandoffError::WrongState(record.state));
    }
    record.public_confirmed = true;
    save(ports, &record)
}

/// Publish an approved handoff, resuming from its journal: create the
/// handoff commit (the approved tree on the base, its message the
/// envelope and the manifest), create the local managed ref create-only,
/// push the exact refspec without force and create-only (a remote ref
/// that already exists is never moved), and only then record
/// `published-unverified`. Each step is saved before the next runs, so an
/// interruption anywhere is resumed by calling this again.
///
/// # Errors
/// [`HandoffError::NotApproved`], [`HandoffError::ConsentNeeded`],
/// [`HandoffError::PublicRemoteNotConfirmed`], [`HandoffError::RemoteRefused`]
/// and [`HandoffError::NoUpstream`] before any change;
/// [`HandoffError::PushRejected`] or a Git or store failure, which leave
/// the handoff `publication-pending` with its local ref and manifest for a
/// retry (R12); [`HandoffError::Uncertain`] when a ref holds another commit
/// or the journaled commit is not the approved one; never
/// `published-unverified` without the push (R15).
pub fn publish(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
) -> Result<Published, HandoffError> {
    let mut record = load_open(ports, handoff)?;
    let managed = ManagedRef::new(record.agent.clone(), handoff.clone());
    match (record.state, &record.commit) {
        (HandoffState::PublishedUnverified, Some(commit)) => {
            return Ok(published(&record, managed, commit.clone()));
        }
        (HandoffState::Prepared | HandoffState::PublicationPending, _) => {}
        (state, _) => return Err(HandoffError::WrongState(state)),
    }
    if !record.approved {
        return Err(HandoffError::NotApproved);
    }
    let remote = record.remote.clone().ok_or(HandoffError::NoUpstream)?;
    let facts = repository(ports, repo)?;
    let urls = checked_remote(ports, repo, &remote)?;
    require_consent(ports, repo, &facts.root_commits, &remote, &urls)?;
    if !record.public_confirmed {
        return Err(HandoffError::PublicRemoteNotConfirmed);
    }
    if record.state == HandoffState::Prepared {
        record.state = transition(record.state, HandoffState::PublicationPending)?;
        save(ports, &record)?;
    }
    let commit = if let Some(commit) = record.commit.clone() {
        commit
    } else {
        let fields = EnvelopeFields {
            handoff: handoff.clone(),
            agent: record.agent.clone(),
            project: record.project.clone(),
            predecessor: None,
            base: record.binding.base().clone(),
            commit: record.binding.base().clone(),
            manifest: *record.binding.manifest(),
            vector: record.runtime.clone().map(|runtime| StateVector {
                task: record.task.clone(),
                runtime,
                memory: record.memory.clone(),
            }),
        };
        let text =
            message::encode(fields, &record.manifest).map_err(|_| HandoffError::RecordCorrupt)?;
        let commit =
            ports
                .git
                .create_commit(repo, record.binding.tree(), record.binding.base(), &text)?;
        record.commit = Some(commit.clone());
        save(ports, &record)?;
        commit
    };
    let facts = ports.git.commit(repo, &commit)?;
    if &facts.tree != record.binding.tree() || facts.parents != [record.binding.base().clone()] {
        return uncertain(ports, record, UncertainReason::CommitMismatch);
    }
    if !record.ref_created {
        match ports.git.create_ref(repo, &managed.to_string(), &commit)? {
            RefCreated::Created => {}
            RefCreated::Exists(Some(current)) if current == commit => {}
            RefCreated::Exists(_) => {
                return uncertain(ports, record, UncertainReason::LocalRefElsewhere);
            }
        }
        record.ref_created = true;
        save(ports, &record)?;
    }
    if !record.pushed {
        match ports
            .git
            .push(repo, &remote, &commit, &managed.to_string())?
        {
            PushResult::Pushed => {}
            // The push is create-only: the ref already exists at another
            // commit (or one it would fast-forward), and is left alone.
            PushResult::Rejected(RemoteRejection::NonFastForward | RemoteRejection::StaleLease) => {
                return uncertain(ports, record, UncertainReason::RemoteRefElsewhere);
            }
            PushResult::Rejected(rejection) => return Err(HandoffError::PushRejected(rejection)),
        }
        record.pushed = true;
        save(ports, &record)?;
    }
    record.state = transition(record.state, HandoffState::PublishedUnverified)?;
    save(ports, &record)?;
    Ok(published(&record, managed, commit))
}

fn published(record: &SentRecord, managed_ref: ManagedRef, commit: GitObjectId) -> Published {
    Published {
        handoff: record.handoff.clone(),
        managed_ref,
        commit,
        state: record.state,
    }
}

/// Cancel a handoff before it is claimed: delete the remote ref under a
/// lease when a commit exists that a push may have carried, then the
/// local ref, then record `aborted`. A ref that is absent or elsewhere is
/// left alone. A cancel of an aborted handoff is acknowledged.
///
/// # Errors
/// [`HandoffError::Concluded`] for a claimed one, a consent or Git
/// failure (nothing recorded: retry), [`HandoffError::PushRejected`] when
/// the remote refuses the delete for a reason other than a stale lease
/// (nothing recorded: retry), [`HandoffError::NotFound`].
pub fn cancel(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
) -> Result<Cancelled, HandoffError> {
    let record = load(ports, handoff)?;
    match ports.store.terminal(Role::Sender, handoff)? {
        Some(Terminal::Aborted) => {
            return Ok(Cancelled {
                local_ref: RefCleanup::Absent,
                remote_ref: RefCleanup::Absent,
            });
        }
        Some(terminal) => return Err(HandoffError::Concluded(terminal)),
        None => {}
    }
    transition(record.state, HandoffState::Aborted)?;
    let managed = ManagedRef::new(record.agent.clone(), handoff.clone()).to_string();
    let (mut local_ref, mut remote_ref) = (RefCleanup::Absent, RefCleanup::Absent);
    if let Some(commit) = record.commit.as_ref().filter(|_| record.ref_created) {
        let remote = record.remote.clone().ok_or(HandoffError::NoUpstream)?;
        let facts = repository(ports, repo)?;
        let urls = checked_remote(ports, repo, &remote)?;
        require_consent(ports, repo, &facts.root_commits, &remote, &urls)?;
        remote_ref = match ports
            .git
            .delete_remote_ref(repo, &remote, &managed, commit)?
        {
            RemoteDeleted::Deleted => RefCleanup::Deleted,
            RemoteDeleted::Rejected(RemoteRejection::StaleLease) => RefCleanup::NotAtExpected,
            RemoteDeleted::Rejected(rejection) => {
                return Err(HandoffError::PushRejected(rejection));
            }
        };
    }
    if let Some(commit) = &record.commit {
        local_ref = match ports.git.delete_ref(repo, &managed, commit)? {
            RefDeleted::Deleted => RefCleanup::Deleted,
            RefDeleted::NotAtExpected(None) => RefCleanup::Absent,
            RefDeleted::NotAtExpected(Some(_)) => RefCleanup::NotAtExpected,
        };
    }
    ports
        .store
        .record_terminal(Role::Sender, handoff, Terminal::Aborted)?;
    Ok(Cancelled {
        local_ref,
        remote_ref,
    })
}

/// A prepared handoff whose record cannot be used: it is shown with its
/// id, and offers no action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableSent {
    /// The handoff, from the record's file name.
    pub handoff: HandoffId,
    /// Why it cannot be used.
    pub reason: UnreadableReason,
}

/// One row of [`list_sent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SentItem {
    /// A handoff of this project.
    Ready(SentSummary),
    /// A record that cannot be read or decoded, or whose terminal state
    /// cannot be read.
    Unreadable(UnreadableSent),
}

/// Every handoff this device prepared in `repo`'s project, ascending. A
/// record that cannot be loaded or decoded, or whose terminal state cannot
/// be read, is a row of its own ([`SentItem::Unreadable`]) and the others
/// are still listed: with [`UnreadableReason::StoreUnavailable`] when the
/// store failed to answer, and [`UnreadableReason::RecordUnreadable`] when
/// what it holds is not valid. Another project's record is skipped from
/// what its text says of its project, readable or not beyond that.
///
/// # Errors
/// [`HandoffError::NotRepositoryRoot`], or a Git failure or a store that
/// cannot list.
pub fn list_sent(ports: &HandoffPorts<'_>, repo: &Path) -> Result<Vec<SentItem>, HandoffError> {
    let facts = repository(ports, repo)?;
    let Some(project) = project_of(&facts.root_commits) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for handoff in ports.store.list(Role::Sender)? {
        let unreadable = |handoff: HandoffId, reason: UnreadableReason| {
            SentItem::Unreadable(UnreadableSent { handoff, reason })
        };
        // A store read failure may pass; content this version cannot use
        // will not.
        let read_failure = |error: HandoffStoreError| {
            if error == HandoffStoreError::Unavailable {
                UnreadableReason::StoreUnavailable
            } else {
                UnreadableReason::RecordUnreadable
            }
        };
        // A record that is gone (or whose marker is gone) was removed
        // between the listing and this read: it is no longer a row, not a
        // failure.
        let text = match ports.store.load(Role::Sender, &handoff) {
            Ok(text) => text,
            Err(HandoffStoreError::NotFound) => continue,
            Err(error) => {
                out.push(unreadable(handoff, read_failure(error)));
                continue;
            }
        };
        // A record that does not decode but still names another project
        // is that project's, not a row here.
        if SentRecord::peek_project(&text).is_some_and(|other| other != project) {
            continue;
        }
        let Ok(record) = SentRecord::decode(&text) else {
            out.push(unreadable(handoff, UnreadableReason::RecordUnreadable));
            continue;
        };
        // `peek_project` reads the same field as `decode` today, so this
        // never skips; it is kept so a decodable record of another project
        // can never become a row here should the two parsers diverge.
        if record.project != project {
            continue;
        }
        let terminal = match ports.store.terminal(Role::Sender, &handoff) {
            Ok(terminal) => terminal,
            Err(HandoffStoreError::NotFound) => continue,
            Err(error) => {
                out.push(unreadable(handoff, read_failure(error)));
                continue;
            }
        };
        out.push(SentItem::Ready(SentSummary {
            created_unix_seconds: handoff.unix_seconds(),
            handoff,
            agent: record.agent,
            state: terminal.map_or(record.state, Terminal::state),
            reason: record.reason,
            commit: record.commit,
        }));
    }
    Ok(out)
}

/// The sender record of `handoff`.
fn load(ports: &HandoffPorts<'_>, handoff: &HandoffId) -> Result<SentRecord, HandoffError> {
    let text = ports.store.load(Role::Sender, handoff)?;
    Ok(SentRecord::decode(&text)?)
}

/// The sender record of `handoff`, refused once it ended.
fn load_open(ports: &HandoffPorts<'_>, handoff: &HandoffId) -> Result<SentRecord, HandoffError> {
    let record = load(ports, handoff)?;
    if let Some(terminal) = ports.store.terminal(Role::Sender, handoff)? {
        return Err(HandoffError::Concluded(terminal));
    }
    Ok(record)
}

fn save(ports: &HandoffPorts<'_>, record: &SentRecord) -> Result<(), HandoffError> {
    Ok(ports
        .store
        .save(Role::Sender, &record.handoff, &record.encode())?)
}

/// `from -> to`, as the lifecycle allows it.
fn transition(from: HandoffState, to: HandoffState) -> Result<HandoffState, HandoffError> {
    from.transition(to)
        .map_err(|_| HandoffError::WrongState(from))
}

/// Record `uncertain` for `reason` and refuse with it.
fn uncertain<T>(
    ports: &HandoffPorts<'_>,
    mut record: SentRecord,
    reason: UncertainReason,
) -> Result<T, HandoffError> {
    record.state = transition(record.state, HandoffState::Uncertain)?;
    record.reason = Some(reason);
    save(ports, &record)?;
    Err(HandoffError::Uncertain(reason))
}
