//! The receiver's coordinators: list the remote's handoffs, preview one
//! (fetch into a private namespace and validate, HTP-001-R4), claim it
//! into a new detached worktree (S7), and clean up stale refs (S8).

use std::path::{Path, PathBuf};

use omnifrons_domain::handoff::candidate::DEFAULT_MAX_FILE_BYTES;
use omnifrons_domain::handoff::envelope::EnvelopeError;
use omnifrons_domain::handoff::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManagedRef, ManifestDigest, ProjectIdentity,
};
use omnifrons_domain::handoff::manifest::{Manifest, Origin, ValidationBudget};
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::StateVector;

use super::candidate::{is_binary, manifest_entries};
use super::git_port::{FetchResult, RefDeleted, RefMoved, RemoteDeleted, RemoteRejection};
use super::message::{self, Decoded, MessageError};
use super::record::{ReceivedRecord, SenderWatermark, UncertainReason};
use super::resume::UnreadableReason;
use super::store::{Role, Terminal};
use super::{
    CLEANUP_AFTER, CheckedUrls, HandoffError, HandoffPorts, InvalidHandoff, RECEIVED_PREFIX,
    checked_remote, default_worktree, project_of, repository, require_consent,
};

/// A handoff ref the remote advertises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHandoff {
    /// The managed ref.
    pub managed_ref: ManagedRef,
    /// The commit it points at.
    pub commit: GitObjectId,
    /// When it was prepared, from its id.
    pub created_unix_seconds: u64,
    /// Older than [`super::CLEANUP_AFTER`] and still unclaimed: offered
    /// for cleanup (S8).
    pub stale: bool,
    /// This device's state for it, when previewed here.
    pub received: Option<HandoffState>,
    /// Why this device's record of it cannot be used, when it holds one
    /// that cannot be loaded, decoded or classified (the row is still
    /// listed, with `received` empty); it can be set aside with
    /// [`super::discard_unreadable`].
    pub unreadable: Option<UnreadableReason>,
}

/// The remote's handoff refs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteListing {
    /// The remote listed.
    pub remote: String,
    /// Every managed handoff ref, ascending by name.
    pub handoffs: Vec<RemoteHandoff>,
    /// Refs under the namespace that are not a managed ref.
    pub unrecognized: usize,
}

/// A validated handoff, before any change to the checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivePreview {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent that handed off.
    pub agent: LogicalAgentId,
    /// The predecessor the envelope names.
    pub predecessor: Option<HandoffId>,
    /// The project; the local repository's own (S9).
    pub project: ProjectIdentity,
    /// The remote it came from (forks share roots, S9).
    pub remote: String,
    /// The remote's URL, any credential redacted.
    pub remote_url: String,
    /// The base commit.
    pub base: GitObjectId,
    /// The handoff commit.
    pub commit: GitObjectId,
    /// The validated manifest: every change and its origin.
    pub manifest: Manifest,
    /// Its digest.
    pub manifest_digest: ManifestDigest,
    /// The state vector's planes beyond the workspace, task checked again
    /// at this preview; `None` for a 1.0 handoff, which carries no task
    /// and cannot be resumed.
    pub vector: Option<StateVector>,
    /// This device's state: `published-unverified` on first contact
    /// (HTP-001-R10), or how an earlier claim ended.
    pub state: HandoffState,
}

/// What [`claim`] needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRequest {
    /// The receiving repository's worktree root.
    pub repo: PathBuf,
    /// The previewed handoff's ref.
    pub managed_ref: ManagedRef,
    /// Where to create the worktree: an absolute UTF-8 path outside the
    /// repository and inside none of its other worktrees (the main
    /// checkout when `repo` is a linked one), also once its existing
    /// ancestors are resolved (a link into one is refused); `None` for
    /// [`super::default_worktree`], held to the same check.
    pub worktree: Option<PathBuf>,
}

/// A claimed handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// The new worktree, detached at the handoff commit.
    pub worktree: PathBuf,
    /// `claimed`.
    pub state: HandoffState,
}

/// What a stale-ref cleanup did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaleCleanup {
    /// The remote ref was deleted.
    Deleted,
    /// The ref was gone or elsewhere; nothing was deleted.
    NotAtExpected,
}

/// The upstream remote's handoff refs, the stale ones marked (S8). Every
/// ref on the branch's upstream is listed; its project is checked when it
/// is previewed (S9), and [`RemoteHandoff::received`] says how that went.
///
/// # Errors
/// [`HandoffError::NoUpstream`], [`HandoffError::RemoteRefused`],
/// [`HandoffError::ConsentNeeded`], or a Git or store failure.
pub fn list_remote(ports: &HandoffPorts<'_>, repo: &Path) -> Result<RemoteListing, HandoffError> {
    let (remote, _) = upstream(ports, repo)?;
    let pattern = format!("{}*", ManagedRef::PREFIX);
    let now = now_seconds(ports);
    let mut listing = RemoteListing {
        remote: remote.clone(),
        handoffs: Vec::new(),
        unrecognized: 0,
    };
    for (name, commit) in ports.git.list_remote_refs(repo, &remote, &pattern)? {
        let Ok(managed_ref) = ManagedRef::parse(&name) else {
            listing.unrecognized += 1;
            continue;
        };
        let created = managed_ref.handoff().unix_seconds();
        let (received, unreadable) = match read_received(ports, managed_ref.handoff()) {
            Received::Absent => (None, None),
            Received::State(state) => (Some(state), None),
            Received::Unreadable(reason) => (None, Some(reason)),
        };
        listing.handoffs.push(RemoteHandoff {
            stale: now.saturating_sub(created) > CLEANUP_AFTER.as_secs(),
            managed_ref,
            commit,
            created_unix_seconds: created,
            received,
            unreadable,
        });
    }
    listing
        .handoffs
        .sort_by_key(|handoff| handoff.managed_ref.to_string());
    Ok(listing)
}

/// Fetch `managed_ref` into the private namespace, validate it and
/// preview it. Nothing in the checkout changes: `HEAD`, the branch, the
/// index and the worktree stay as they are. The first preview records the
/// handoff `published-unverified` on this device (first contact, R10).
///
/// The fetch moves the received ref before the commit is validated. A
/// preview that then refuses, for any reason, puts the ref back as it was:
/// at the commit it held before (the one a claim's resume relies on), or
/// deleted when it did not exist, so a forged commit never stays under it
/// and a later preview of the corrected remote ref is not `RefMoved`. A
/// refusal before the fetch, or a rejected fetch, leaves it alone.
///
/// # Errors
/// [`HandoffError::NotOnRemote`], [`HandoffError::Invalid`],
/// [`HandoffError::ProjectMismatch`], or as [`list_remote`].
pub fn receive_preview(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    managed_ref: &ManagedRef,
) -> Result<ReceivePreview, HandoffError> {
    let (remote, urls) = upstream(ports, repo)?;
    let local = received_ref(managed_ref);
    let previous = ports.git.resolve_ref(repo, &local)?;
    let commit = match ports
        .git
        .fetch(repo, &remote, &managed_ref.to_string(), &local)?
    {
        FetchResult::Fetched(commit) => commit,
        FetchResult::NotFound => return Err(HandoffError::NotOnRemote),
        FetchResult::Rejected(_) => return Err(HandoffError::Invalid(InvalidHandoff::RefMoved)),
    };
    let preview = preview_fetched(ports, repo, managed_ref, remote, urls, commit.clone());
    if preview.is_err() && previous.as_ref() != Some(&commit) {
        restore_received_ref(ports, repo, &local, &commit, previous.as_ref());
    }
    preview
}

/// Put the received ref back after a refused preview: the ref the fetch
/// moved is changed only while it still points at the fetched commit, in one
/// atomic update, back to the earlier commit or, when there was none,
/// removed. A failure here never replaces the refusal. A ref found already
/// moved elsewhere is left alone and is not a failure; a failed Git call is
/// reported on stderr with the received ref's name (it holds no path or
/// secret; the app crate has no logging).
fn restore_received_ref(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    local: &str,
    fetched: &GitObjectId,
    previous: Option<&GitObjectId>,
) {
    let outcome = match previous {
        Some(commit) => match ports.git.move_ref(repo, local, commit, fetched) {
            Ok(RefMoved::Moved) => Restoration::Restored,
            Ok(RefMoved::NotAtExpected(_)) => Restoration::LeftAlone,
            Err(_) => Restoration::Failed,
        },
        None => match ports.git.delete_ref(repo, local, fetched) {
            Ok(RefDeleted::Deleted) => Restoration::Restored,
            Ok(RefDeleted::NotAtExpected(_)) => Restoration::LeftAlone,
            Err(_) => Restoration::Failed,
        },
    };
    if let Some(notice) = restore_notice(local, outcome) {
        eprintln!("{notice}");
    }
}

/// How putting the received ref back ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restoration {
    /// The ref is back as it was.
    Restored,
    /// The ref no longer pointed at the fetched commit (it had already
    /// moved), so it was left alone.
    LeftAlone,
    /// The Git call failed; the ref may still hold the fetched commit.
    Failed,
}

/// The stderr line for a restore outcome, if it is worth one.
fn restore_notice(local: &str, outcome: Restoration) -> Option<String> {
    (outcome == Restoration::Failed).then(|| {
        format!("omnifrons: a refused handoff preview could not put the received ref {local} back")
    })
}

/// Everything a preview does once `commit` is fetched: validate it and
/// check its project, then record or match the receiver's record.
fn preview_fetched(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    managed_ref: &ManagedRef,
    remote: String,
    urls: CheckedUrls,
    commit: GitObjectId,
) -> Result<ReceivePreview, HandoffError> {
    let decoded = validate(ports, repo, managed_ref, &commit)?;
    let facts = repository(ports, repo)?;
    let fields = decoded.envelope.fields();
    if project_of(&facts.root_commits).as_ref() != Some(&fields.project) {
        return Err(HandoffError::ProjectMismatch);
    }
    let seen = SenderWatermark::of(fields.vector.as_ref().map(|vector| &vector.memory));
    let record = match ports.store.load(Role::Receiver, &fields.handoff) {
        Ok(text) => {
            let mut record = ReceivedRecord::decode(&text)?;
            if record.commit != commit {
                return Err(HandoffError::Invalid(InvalidHandoff::RefMoved));
            }
            // A record from before the watermark was kept learns it now:
            // the preview again that the claim asks for.
            if record.sender_watermark == SenderWatermark::Unrecorded {
                record.sender_watermark = seen;
                save(ports, &record)?;
            }
            record
        }
        Err(super::HandoffStoreError::NotFound) => {
            let record = ReceivedRecord {
                handoff: fields.handoff.clone(),
                agent: fields.agent.clone(),
                project: fields.project.clone(),
                state: HandoffState::PublishedUnverified,
                reason: None,
                remote: remote.clone(),
                base: fields.base.clone(),
                commit: commit.clone(),
                manifest: fields.manifest,
                worktree: None,
                remote_deleted: false,
                resume: None,
                released: None,
                sender_watermark: seen,
            };
            save(ports, &record)?;
            record
        }
        Err(error) => return Err(error.into()),
    };
    Ok(ReceivePreview {
        handoff: fields.handoff.clone(),
        agent: fields.agent.clone(),
        predecessor: fields.predecessor.clone(),
        project: fields.project.clone(),
        remote,
        remote_url: urls.fetch.display,
        base: fields.base.clone(),
        commit,
        manifest_digest: fields.manifest,
        manifest: decoded.manifest,
        vector: fields.vector.clone(),
        state: state_of(ports, &record)?,
    })
}

/// Claim a previewed handoff (S7, an explicit user action, R5): check the
/// remote still holds it, create a new worktree detached at the handoff
/// commit, delete the remote ref under a lease on that commit (S8), and
/// record `claimed`. Each step is saved before the next, so a retry
/// resumes; a claim of a claimed handoff is acknowledged. Until the
/// remote ref is deleted, every attempt checks the worktree path again:
/// only a worktree registered to this repository at the handoff commit
/// is taken as an earlier attempt's, and a journaled one since removed is
/// created again.
///
/// # Errors
/// [`HandoffError::NotPreviewed`], [`HandoffError::WorktreePathRefused`],
/// [`HandoffError::WorktreePathTaken`] (another checkout at the path, an
/// unrelated one at the handoff commit or the journaled worktree since
/// moved; the remote ref kept), [`HandoffError::NotOnRemote`]
/// (nothing created), [`HandoffError::Uncertain`] when the lease fails
/// after the worktree exists (another claim or a cancel may have raced),
/// [`HandoffError::PushRejected`] when the remote refuses the delete for
/// another reason (the worktree kept: retry), a Git or store failure
/// (retry), or as [`list_remote`].
pub fn claim(ports: &HandoffPorts<'_>, request: ClaimRequest) -> Result<Claim, HandoffError> {
    let handoff = request.managed_ref.handoff();
    let mut record = match ports.store.load(Role::Receiver, handoff) {
        Ok(text) => ReceivedRecord::decode(&text)?,
        Err(super::HandoffStoreError::NotFound) => return Err(HandoffError::NotPreviewed),
        Err(error) => return Err(error.into()),
    };
    if &record.agent != request.managed_ref.agent() {
        return Err(HandoffError::NotPreviewed);
    }
    match ports.store.terminal(Role::Receiver, handoff)? {
        Some(Terminal::Claimed) => {
            let worktree = record.worktree.ok_or(HandoffError::RecordCorrupt)?;
            return Ok(Claim {
                worktree,
                state: HandoffState::Claimed,
            });
        }
        Some(terminal) => return Err(HandoffError::Concluded(terminal)),
        None => {}
    }
    if record.state != HandoffState::PublishedUnverified {
        return Err(HandoffError::WrongState(record.state));
    }
    let facts = repository(ports, &request.repo)?;
    let repo = request.repo.as_path();
    let path = match (&record.worktree, request.worktree) {
        (Some(path), _) => path.clone(),
        (None, Some(path)) => path,
        (None, None) => default_worktree(&facts.top_level, handoff),
    };
    // The record holds the path as text: one that is not valid UTF-8 would
    // be stored mangled while the worktree is created at the real path, so
    // it is refused before any Git step or the remote ref's deletion.
    if path.to_str().is_none() {
        return Err(HandoffError::WorktreePathRefused);
    }
    let roots = ports.git.worktree_roots(repo)?;
    if !worktree_path_outside(&path, &facts.top_level, &roots) {
        return Err(HandoffError::WorktreePathRefused);
    }
    let remote = record.remote.clone();
    let urls = checked_remote(ports, repo, &remote)?;
    require_consent(ports, repo, &facts.root_commits, &remote, &urls)?;
    let name = request.managed_ref.to_string();
    if !record.remote_deleted {
        // Every attempt checks the worktree before the remote ref is
        // consumed, a resumed one included: only the repository's own
        // registered worktree at the commit is an earlier attempt's. Any
        // other checkout there is refused (an unrelated one at the
        // commit, or the journaled one since moved); an empty path (the
        // journaled one since removed) gets the worktree again.
        let head = ports.git.worktree_head(&path)?;
        if head.as_ref() != Some(&record.commit) || !registered(&path, &roots) {
            let advertised = ports.git.list_remote_refs(repo, &remote, &name)?;
            match advertised.iter().find(|(ref_name, _)| *ref_name == name) {
                Some((_, commit)) if *commit == record.commit => {}
                Some(_) => return Err(HandoffError::Invalid(InvalidHandoff::RefMoved)),
                None => return Err(HandoffError::NotOnRemote),
            }
            if head.is_some() {
                return Err(HandoffError::WorktreePathTaken);
            }
            ports.git.add_worktree(repo, &path, &record.commit)?;
        }
        if record.worktree.as_ref() != Some(&path) {
            record.worktree = Some(path.clone());
            save(ports, &record)?;
        }
        match ports
            .git
            .delete_remote_ref(repo, &remote, &name, &record.commit)?
        {
            RemoteDeleted::Deleted => {}
            // Only a stale lease is a race (the ref is gone or elsewhere).
            // Any other refusal, a server hook or a ref lock, leaves the
            // worktree step journaled and nothing else: a retry deletes.
            RemoteDeleted::Rejected(RemoteRejection::StaleLease) => {
                record.state = record
                    .state
                    .transition(HandoffState::Uncertain)
                    .map_err(|_| HandoffError::WrongState(record.state))?;
                record.reason = Some(UncertainReason::ClaimRaced);
                save(ports, &record)?;
                return Err(HandoffError::Uncertain(UncertainReason::ClaimRaced));
            }
            RemoteDeleted::Rejected(rejection) => {
                return Err(HandoffError::PushRejected(rejection));
            }
        }
        record.remote_deleted = true;
        save(ports, &record)?;
    }
    // The manual claim of an unsigned first-contact handoff, which never
    // becomes `claimable` (S1; HTP R5, R10).
    record
        .state
        .transition(HandoffState::Claimed)
        .map_err(|_| HandoffError::WrongState(record.state))?;
    ports
        .store
        .record_terminal(Role::Receiver, handoff, Terminal::Claimed)?;
    Ok(Claim {
        worktree: path,
        state: HandoffState::Claimed,
    })
}

/// Delete a stale handoff ref (older than [`CLEANUP_AFTER`]) from the
/// remote, under a lease on `expected`. A stale lease (the ref gone or
/// elsewhere) is [`StaleCleanup::NotAtExpected`].
///
/// # Errors
/// [`HandoffError::NotStale`], [`HandoffError::PushRejected`] when the
/// remote refuses the delete for another reason (the ref is still there),
/// or as [`list_remote`].
pub fn cleanup_stale(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    managed_ref: &ManagedRef,
    expected: &GitObjectId,
) -> Result<StaleCleanup, HandoffError> {
    let age = now_seconds(ports).saturating_sub(managed_ref.handoff().unix_seconds());
    if age <= CLEANUP_AFTER.as_secs() {
        return Err(HandoffError::NotStale);
    }
    let (remote, _) = upstream(ports, repo)?;
    let name = managed_ref.to_string();
    match ports
        .git
        .delete_remote_ref(repo, &remote, &name, expected)?
    {
        RemoteDeleted::Deleted => Ok(StaleCleanup::Deleted),
        RemoteDeleted::Rejected(RemoteRejection::StaleLease) => Ok(StaleCleanup::NotAtExpected),
        RemoteDeleted::Rejected(rejection) => Err(HandoffError::PushRejected(rejection)),
    }
}

/// Validate the fetched `commit` of `managed_ref` (HTP-001-R4, within
/// this slice: no signature exists yet): its message is a handoff message
/// for this ref whose manifest is within a receiver's validation budget
/// (at most [`Manifest::MAX_VALIDATED_FILES`] files and
/// [`Manifest::MAX_VALIDATED_BYTES`] bytes read, each read paid for
/// before it runs), it is parented to exactly the envelope's base, the
/// envelope's project is the base's root commits, and the manifest
/// recomputed from base..commit, with the sender's origins, digests to
/// the envelope's value, as do the sender's own manifest bytes.
pub(super) fn validate(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    managed_ref: &ManagedRef,
    commit: &GitObjectId,
) -> Result<Decoded, HandoffError> {
    let invalid = HandoffError::Invalid;
    let facts = ports.git.commit(repo, commit)?;
    let decoded = message::decode(&facts.message, commit).map_err(|error| match error {
        // The same R18 check the sender ran at approval: its own refusal.
        MessageError::Envelope(EnvelopeError::Task(reason)) => {
            invalid(InvalidHandoff::Task(reason))
        }
        error => invalid(InvalidHandoff::Message(error)),
    })?;
    let over_budget = |error| invalid(InvalidHandoff::Message(MessageError::Manifest(error)));
    decoded
        .manifest
        .check_validation_budget()
        .map_err(over_budget)?;
    let fields = decoded.envelope.fields();
    if &fields.handoff != managed_ref.handoff() || &fields.agent != managed_ref.agent() {
        return Err(invalid(InvalidHandoff::RefMismatch));
    }
    if facts.parents != [fields.base.clone()] {
        return Err(invalid(InvalidHandoff::ParentMismatch));
    }
    if decoded.manifest.base() != &fields.base || decoded.manifest.tree() != &facts.tree {
        return Err(invalid(InvalidHandoff::TreeMismatch));
    }
    let roots = ports.git.root_commits(repo, &fields.base)?;
    if project_of(&roots).as_ref() != Some(&fields.project) {
        return Err(invalid(InvalidHandoff::ProjectClaimMismatch));
    }
    let origins: std::collections::BTreeMap<_, _> = decoded
        .manifest
        .entries()
        .iter()
        .map(|entry| (entry.path().clone(), entry.origin()))
        .collect();
    let base_files = ports.git.tree_files(repo, &fields.base)?;
    let commit_files = ports.git.tree_files(repo, &facts.tree)?;
    // Each blob read is paid for before it runs: the files and bytes a
    // preview reads stay within the budget, whatever the tree holds.
    let mut budget = ValidationBudget::new();
    let entries = manifest_entries(
        &base_files,
        &commit_files,
        |file| {
            budget.spend(file.size).map_err(over_budget)?;
            let max = DEFAULT_MAX_FILE_BYTES.min(file.size);
            let bytes = ports.git.read_blob(repo, &file.object, max)?;
            Ok(is_binary(&bytes))
        },
        |path| origins.get(path).copied().unwrap_or(Origin::Tracked),
    )?;
    let recomputed = Manifest::new(fields.base.clone(), facts.tree.clone(), entries)
        .map_err(|_| invalid(InvalidHandoff::ManifestMismatch))?;
    let matches = |bytes: &[u8]| ports.hasher.sha256(bytes) == *fields.manifest.as_sha256();
    if !matches(&recomputed.canonical_bytes()) || !matches(&decoded.manifest_bytes) {
        return Err(invalid(InvalidHandoff::ManifestMismatch));
    }
    Ok(decoded)
}

/// Whether a claim may create its worktree at `path`: absolute, without a
/// `.` or `..` component (Git would resolve one after this check),
/// outside the worktree at `top_level` (canonical) and below none of the
/// repository's registered worktree `roots` (the main checkout when the
/// claim runs from a linked worktree, and every linked one), both as
/// written and once its existing ancestors are resolved, links followed:
/// a parent inside, or linked into, another checkout would otherwise nest
/// the new one inside it. A root itself is not refused: a resumed
/// claim's own worktree is one, which its `HEAD` and [`registered`] tell
/// from a taken one. Compared without regard to ASCII case where file
/// systems usually ignore it (Windows, macOS).
fn worktree_path_outside(path: &Path, top_level: &Path, roots: &[PathBuf]) -> bool {
    use std::path::Component;
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    let resolved = resolved(path);
    [path, resolved.as_path()].iter().all(|candidate| {
        !within(candidate, top_level) && !roots.iter().any(|root| below(candidate, root))
    })
}

/// Whether `path` lies strictly below `root`.
fn below(path: &Path, root: &Path) -> bool {
    path.components().count() > root.components().count() && within(path, root)
}

/// Whether `path` is one of the repository's registered worktree `roots`,
/// as written or once its existing ancestors are resolved (Git lists a
/// root canonically), compared as [`within`] does.
fn registered(path: &Path, roots: &[PathBuf]) -> bool {
    let resolved = resolved(path);
    [path, resolved.as_path()].iter().any(|candidate| {
        roots.iter().any(|root| {
            candidate.components().count() == root.components().count() && within(candidate, root)
        })
    })
}

/// `path` with its longest existing ancestor canonicalized (links
/// followed) and the rest appended as written.
fn resolved(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(existing) {
            return rest.iter().rev().fold(real, |acc, name| acc.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Whether `path` is `root` or below it, component by component.
fn within(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|expected| {
        parts.next().is_some_and(|part| {
            if cfg!(any(windows, target_os = "macos")) {
                part.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.as_os_str().to_string_lossy())
            } else {
                part == expected
            }
        })
    })
}

/// The branch's upstream remote, its URLs checked and consented to.
fn upstream(ports: &HandoffPorts<'_>, repo: &Path) -> Result<(String, CheckedUrls), HandoffError> {
    let facts = repository(ports, repo)?;
    let remote = facts.upstream_remote.ok_or(HandoffError::NoUpstream)?;
    let urls = checked_remote(ports, repo, &remote)?;
    require_consent(ports, repo, &facts.root_commits, &remote, &urls)?;
    Ok((remote, urls))
}

/// Whether this project's upstream remote advertises a managed ref of
/// `handoff` (under any agent). It is the one fact that ties a received
/// record to the calling project without reading the record: the store is
/// shared by every project of the device and a terminal marker names no
/// project. Asks the remote the way [`list_remote`] does, consent included.
///
/// # Errors
/// As [`list_remote`].
pub(super) fn advertised_on_remote(
    ports: &HandoffPorts<'_>,
    repo: &Path,
    handoff: &HandoffId,
) -> Result<bool, HandoffError> {
    let (remote, _) = upstream(ports, repo)?;
    let pattern = format!("{}*", ManagedRef::PREFIX);
    Ok(ports
        .git
        .list_remote_refs(repo, &remote, &pattern)?
        .iter()
        .filter_map(|(name, _)| ManagedRef::parse(name).ok())
        .any(|managed_ref| managed_ref.handoff() == handoff))
}

/// The local ref a receiver fetches `managed_ref` into:
/// `refs/omnifrons/received/<agent>/<handoff>`.
pub(super) fn received_ref(managed_ref: &ManagedRef) -> String {
    format!(
        "{RECEIVED_PREFIX}{}/{}",
        managed_ref.agent(),
        managed_ref.handoff()
    )
}

/// What this device's stored record of a received handoff comes to.
pub(super) enum Received {
    /// No record is stored: the handoff was never previewed here.
    Absent,
    /// A record this version reads, and the state it stands in.
    State(HandoffState),
    /// A record that cannot be loaded, decoded or classified.
    Unreadable(UnreadableReason),
}

/// Read the received record of `handoff` and its terminal marker. A
/// failure of either is a row's own state, never the caller's error: the
/// store failing to answer is [`UnreadableReason::StoreUnavailable`], and
/// content this version cannot use (a file that does not load, decode or
/// classify) is [`UnreadableReason::RecordUnreadable`]. Reads the store only.
pub(super) fn read_received(ports: &HandoffPorts<'_>, handoff: &HandoffId) -> Received {
    use super::HandoffStoreError::{NotFound, Unavailable};
    let text = match ports.store.load(Role::Receiver, handoff) {
        Ok(text) => text,
        Err(NotFound) => return Received::Absent,
        Err(Unavailable) => return Received::Unreadable(UnreadableReason::StoreUnavailable),
        Err(_) => return Received::Unreadable(UnreadableReason::RecordUnreadable),
    };
    let Ok(record) = ReceivedRecord::decode(&text) else {
        return Received::Unreadable(UnreadableReason::RecordUnreadable);
    };
    match ports.store.terminal(Role::Receiver, handoff) {
        Ok(terminal) => Received::State(terminal.map_or(record.state, Terminal::state)),
        Err(NotFound) => Received::State(record.state),
        Err(Unavailable) => Received::Unreadable(UnreadableReason::StoreUnavailable),
        Err(_) => Received::Unreadable(UnreadableReason::RecordUnreadable),
    }
}

/// The record's state, or the terminal one the store holds.
fn state_of(
    ports: &HandoffPorts<'_>,
    record: &ReceivedRecord,
) -> Result<HandoffState, HandoffError> {
    let terminal = ports.store.terminal(Role::Receiver, &record.handoff)?;
    Ok(terminal.map_or(record.state, Terminal::state))
}

fn save(ports: &HandoffPorts<'_>, record: &ReceivedRecord) -> Result<(), HandoffError> {
    Ok(ports
        .store
        .save(Role::Receiver, &record.handoff, &record.encode()?)?)
}

fn now_seconds(ports: &HandoffPorts<'_>) -> u64 {
    ports
        .clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{Restoration, restore_notice};

    const REF: &str = "refs/omnifrons/received/claude-code/20261201T130000Z-0000000000000001";

    #[test]
    fn only_a_failed_git_call_is_reported_and_it_names_the_ref() {
        assert_eq!(restore_notice(REF, Restoration::Restored), None);
        // The ref was already moved by someone else and was left alone.
        assert_eq!(restore_notice(REF, Restoration::LeftAlone), None);
        let failed = restore_notice(REF, Restoration::Failed).expect("a failure is reported");
        assert!(failed.contains(REF), "{failed}");
        assert!(failed.contains("could not put"), "{failed}");
        assert!(!failed.contains('\n'), "one line: {failed}");
    }
}
