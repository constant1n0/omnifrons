//! The same-device switch as an application service
//! (target-architecture.md § Model and harness switching): pure
//! orchestration over ports. It stops nothing, spawns nothing and reads
//! no file itself; the shell does those and reports back.
//!
//! # Flow
//!
//! 1. [`prepare`], once the shell has stopped the outgoing run: takes the
//!    workspace inventory, runs the switch check for the target (step 3's
//!    verdict and the definition reference), builds the
//!    [`SwitchCheckpoint`], seals it and saves it in the
//!    [`CheckpointStore`].
//! 2. [`restart`], when the user starts the target: reopens the
//!    checkpoint, refusing one whose integrity does not hold, re-takes the
//!    inventory (step 5), renders the startup brief, composes the target's
//!    prompt and says whether the switch is [`SwitchState::Ready`] or
//!    [`SwitchState::Uncertain`].
//! 3. [`mark_started`], once the restart is cleared to spawn and before the
//!    shell spawns the target: the durable started mark.
//! 4. [`record_outcome`], once the shell has spawned the target, failed
//!    to, or the user cancelled: derives the HTP-001-R1 outcome and
//!    records it.
//!
//! # No false completion
//!
//! HTP-001-R15: Omnifrons never renders a switch complete that it cannot
//! prove. So the shell never names the outcome: it reports what happened
//! as a [`RestartEnd`], and [`RestartEnd::outcome`] gives `claimed` only
//! for a [`SwitchState::Ready`] plan whose spawn succeeded. A
//! [`RestartPlan`] is built only by [`restart`] and its fields are
//! private, so no caller can forge a ready one, and the plan carries the
//! id it was made for, so its outcome cannot land on another checkpoint.
//!
//! An interruption before the spawn leaves the sealed checkpoint stored
//! with no outcome, which [`restart`] can reopen: a recoverable state. One
//! after the spawn and before [`record_outcome`] would leave the same, and
//! a second restart could run a second target, so the shell marks the
//! switch started ([`mark_started`]) before it spawns: a checkpoint with a
//! mark and no outcome plans [`SwitchReason::PreviouslyStarted`], which is
//! uncertain, and a cancel of it records `uncertain`, not `aborted`.
//!
//! # A terminal outcome
//!
//! An outcome, once recorded, is final: the store keeps the first one
//! ([`CheckpointStore::record_outcome`]). A retry that reports the same
//! outcome is acknowledged; a different one, such as a cancel after the
//! target started, is refused with [`SwitchError::CheckpointConcluded`],
//! and so is a [`restart`] of a concluded switch, before it plans anything
//! the shell could spawn a second time.
//!
//! # The project
//!
//! A checkpoint belongs to the project it was taken in, named by the
//! switch's own identity digest ([`SWITCH_PROJECT_DOMAIN`]) over the
//! canonical root's bytes as the OS encodes them, so two roots that differ
//! in any byte, UTF-8 or not, are two projects.

use std::fmt;
use std::time::{Duration, SystemTime};

use omnifrons_domain::adapter::{AdapterId, AgentPrompt, PromptError};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::redaction::scrub_secrets;
use omnifrons_domain::switch_brief::{compose_prompt, render_brief};
use omnifrons_domain::switch_checkpoint::{
    CheckpointError, CheckpointFacts, CheckpointState, Consistency, Inventory, InventoryEntry,
    InventoryGap, OutgoingRun, RootRelativePath, SwitchCheckpoint, Unproven, split_sealed,
};

use crate::clock::Clock;
use crate::content_hasher::ContentHasher;
use crate::definition::{DefinitionError, DefinitionPorts};
use crate::definition_tree::DefinitionTree;
use crate::harness_adapter::WorkspaceRoot;
use crate::switch_check::{SwitchCheck, switch_check};
use crate::switch_checkpoint::{OpenError, open, seal};
use crate::workspace_inventory::{WorkspaceInventory, WorkspaceInventoryError};

/// The reason token for a workspace that changed between the stop and the
/// restart. It is the token the startup brief lists for that risk
/// (`omnifrons_domain::switch_brief`, which keeps it private); the switch
/// tests pin that the two agree.
pub const WORKSPACE_CHANGED: &str = "workspace-changed";

/// The reason token for a checkpoint whose target may already have been
/// spawned by an earlier, interrupted restart (a started mark with no
/// outcome). The shell's wire carries it as is.
pub const PREVIOUSLY_STARTED: &str = "previously-started";

/// The domain tag of the switch's project identity: the checkpoint's
/// `project` is `sha256(SWITCH_PROJECT_DOMAIN ‖ the canonical root's
/// OS-encoded bytes)`.
///
/// It is not `crate::content_hasher::derive_project_identity`, which
/// hashes a lossy UTF-8 rendering of the path, so two roots differing only
/// in bytes that are not UTF-8 share its digest; publication identities
/// already persisted depend on that digest, so it stays as it is. The
/// switch's own digest is never persisted beyond the same device's
/// checkpoints, which is all it needs to name.
pub const SWITCH_PROJECT_DOMAIN: &[u8] = b"omnifrons-switch-project-v1";

/// A stored checkpoint's opaque id: 1 to [`Self::MAX_CHARS`] characters of
/// `[A-Za-z0-9_-]`, the shape of a `RunId`, so a store may use it as a
/// file name with no second validation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CheckpointId(String);

impl CheckpointId {
    /// The maximum length of a checkpoint id, inclusive.
    pub const MAX_CHARS: usize = 64;

    /// Validate `token` as a checkpoint id.
    ///
    /// # Errors
    ///
    /// [`CheckpointIdError`] when `token` is empty, longer than
    /// [`Self::MAX_CHARS`], or holds a character outside `[A-Za-z0-9_-]`.
    pub fn new(token: impl Into<String>) -> Result<Self, CheckpointIdError> {
        let token = token.into();
        if token.is_empty() {
            return Err(CheckpointIdError::Empty);
        }
        if token.len() > Self::MAX_CHARS {
            return Err(CheckpointIdError::TooLong);
        }
        if !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(CheckpointIdError::InvalidCharacter);
        }
        Ok(Self(token))
    }

    /// This id's token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CheckpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why [`CheckpointId::new`] rejected a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckpointIdError {
    /// The token is empty.
    #[error("the checkpoint id is empty")]
    Empty,
    /// The token exceeds [`CheckpointId::MAX_CHARS`] characters.
    #[error("the checkpoint id exceeds 64 characters")]
    TooLong,
    /// The token holds a character outside `[A-Za-z0-9_-]`.
    #[error("the checkpoint id must contain only ASCII letters, digits, - and _")]
    InvalidCharacter,
}

/// What became of a switch, as one of the HTP-001-R1 handoff states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchOutcome {
    /// The target started from a ready plan: every condition was proven.
    Claimed,
    /// The target started from an uncertain plan, or its spawn failed:
    /// the switch needs human review.
    Uncertain,
    /// The user cancelled before any spawn.
    Aborted,
}

impl SwitchOutcome {
    /// The HTP-001-R1 state token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Uncertain => "uncertain",
            Self::Aborted => "aborted",
        }
    }
}

/// Why the [`CheckpointStore`] could not do what was asked. No message
/// carries a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckpointStoreError {
    /// No checkpoint is stored under the id.
    #[error("no checkpoint is stored under that id")]
    NotFound,
    /// The store could not be read or written.
    #[error("the checkpoint store is unavailable")]
    Unavailable,
    /// The switch already came to this other outcome, which the store
    /// keeps: an outcome is terminal.
    #[error("the switch already concluded as `{}`", .0.as_str())]
    Concluded(SwitchOutcome),
}

/// Sealed checkpoint texts, held by an opaque [`CheckpointId`], and the
/// outcome each switch came to. An outcome is terminal: the first one
/// recorded for an id is the only one it ever has.
pub trait CheckpointStore {
    /// Store `sealed` and give it a new id.
    ///
    /// # Errors
    ///
    /// [`CheckpointStoreError::Unavailable`] when it cannot be stored.
    fn save(&self, sealed: &str) -> Result<CheckpointId, CheckpointStoreError>;

    /// The sealed text stored under `id`, exactly as saved.
    ///
    /// # Errors
    ///
    /// [`CheckpointStoreError::NotFound`] for an id this store never
    /// issued or no longer holds; [`CheckpointStoreError::Unavailable`]
    /// when it cannot be read.
    fn load(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError>;

    /// The outcome recorded for the switch `id`, or `None` while it has
    /// none.
    ///
    /// # Errors
    ///
    /// As [`Self::load`]; [`CheckpointStoreError::Unavailable`] as well
    /// for a recorded outcome that cannot be read as one.
    fn outcome(&self, id: &CheckpointId) -> Result<Option<SwitchOutcome>, CheckpointStoreError>;

    /// Record what became of the switch `id`, first-wins: with no outcome
    /// yet, `outcome` is recorded; with `outcome` already recorded, the
    /// call succeeds and changes nothing, so a compatible retry is
    /// acknowledged; with another one, nothing changes either. The check
    /// and the write are one atomic step, so two concurrent calls with
    /// different outcomes never both succeed.
    ///
    /// # Errors
    ///
    /// As [`Self::outcome`], and [`CheckpointStoreError::Concluded`] with
    /// the outcome already recorded when it is not `outcome`.
    fn record_outcome(
        &self,
        id: &CheckpointId,
        outcome: SwitchOutcome,
    ) -> Result<(), CheckpointStoreError>;

    /// Durably mark that the target of the switch `id` is about to be
    /// spawned. Idempotent: marking again changes nothing. The mark is
    /// never removed while its checkpoint is stored, and it is written
    /// before the spawn, so a crash after the spawn and before an outcome
    /// leaves it behind: [`Self::is_started`] then tells that the target may
    /// have started although no outcome says so.
    ///
    /// # Errors
    ///
    /// [`CheckpointStoreError::NotFound`] for an id this store never issued
    /// or no longer holds; [`CheckpointStoreError::Unavailable`] when the
    /// mark cannot be made durable.
    fn mark_started(&self, id: &CheckpointId) -> Result<(), CheckpointStoreError>;

    /// Whether [`Self::mark_started`] was called for the switch `id`.
    ///
    /// # Errors
    ///
    /// As [`Self::load`]; [`CheckpointStoreError::Unavailable`] as well for
    /// a mark that cannot be read as one.
    fn is_started(&self, id: &CheckpointId) -> Result<bool, CheckpointStoreError>;

    /// The ids of the checkpoints the store holds, newest first, whether
    /// or not each has an outcome. A store that holds none, or whose
    /// storage does not exist yet, lists none. The store bounds its scan,
    /// and a name that is not a checkpoint the store wrote is not listed.
    /// Read-only: it records and removes nothing.
    ///
    /// # Errors
    ///
    /// [`CheckpointStoreError::Unavailable`] when the storage cannot be
    /// read, or its read fails part way: a list is complete or an error,
    /// never silently shorter.
    fn list(&self) -> Result<Vec<CheckpointId>, CheckpointStoreError>;
}

/// The ports one switch runs over.
pub struct SwitchPorts<'a> {
    /// The read-only definition tree the switch check scans.
    pub tree: &'a dyn DefinitionTree,
    /// SHA-256 for the switch check, the project identity and the seal.
    pub hasher: &'a dyn ContentHasher,
    /// The bounded workspace inventory.
    pub inventory: &'a dyn WorkspaceInventory,
    /// When the checkpoint is taken.
    pub clock: &'a dyn Clock,
    /// Where sealed checkpoints and outcomes are kept.
    pub store: &'a dyn CheckpointStore,
}

impl SwitchPorts<'_> {
    fn definition(&self) -> DefinitionPorts<'_> {
        DefinitionPorts {
            tree: self.tree,
            hasher: self.hasher,
        }
    }
}

/// What [`prepare`] needs, once the shell has stopped the outgoing run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRequest {
    /// The active project root, which the target restarts in.
    pub workspace: WorkspaceRoot,
    /// The outgoing run as the shell observed it after stopping it.
    pub outgoing: OutgoingRun,
    /// The adapter the switch restarts with.
    pub target: AdapterId,
    /// The host the user chose, for a target adapter bound to none.
    pub chosen_host: Option<String>,
    /// The current goal: the outgoing run's prompt, when there was one.
    pub goal: Option<AgentPrompt>,
}

/// A checkpoint [`prepare`] sealed and saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSwitch {
    /// The id the store gave the sealed text.
    pub id: CheckpointId,
    /// The checkpoint as built.
    pub checkpoint: SwitchCheckpoint,
    /// The digest the seal's `integrity` record holds.
    pub sealed_digest: Sha256Digest,
    /// The switch check for the target: the verdict the preview shows and
    /// the definition reference the checkpoint carries.
    pub switch_check: SwitchCheck,
    /// Why the checkpoint's inventory is incomplete: the first gap the
    /// walk reported, its path under the opaque name the checkpoint gives
    /// a secret-shaped path. `None` for a complete inventory and for a walk
    /// that did not say. Never stored.
    pub inventory_gap: Option<InventoryGap>,
}

impl PreparedSwitch {
    /// The checkpoint's handoff state: `prepared`, or `uncertain` with
    /// every condition it could not prove.
    #[must_use]
    pub fn state(&self) -> CheckpointState {
        self.checkpoint.state()
    }
}

/// What [`restart`] needs, when the user starts the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartRequest {
    /// The checkpoint [`prepare`] saved.
    pub id: CheckpointId,
    /// The active project root: the checkpoint's own project.
    pub workspace: WorkspaceRoot,
    /// The user's new prompt for the target.
    pub prompt: AgentPrompt,
}

/// One reason a switch is uncertain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchReason {
    /// A condition the checkpoint could not prove, or
    /// [`Unproven::InventoryIncomplete`] for a capped re-check.
    Unproven(Unproven),
    /// Files changed between the stop and the restart.
    WorkspaceChanged,
    /// The target of this checkpoint may already have been spawned: a
    /// durable started mark exists ([`CheckpointStore::mark_started`]) but
    /// no outcome, so an earlier restart was interrupted between its spawn
    /// and its record. Spawning again could run a second target.
    PreviouslyStarted,
}

impl SwitchReason {
    /// The stable token: [`Unproven::as_str`], [`WORKSPACE_CHANGED`], or
    /// [`PREVIOUSLY_STARTED`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unproven(reason) => reason.as_str(),
            Self::WorkspaceChanged => WORKSPACE_CHANGED,
            Self::PreviouslyStarted => PREVIOUSLY_STARTED,
        }
    }
}

/// Whether a restart may claim the switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchState {
    /// The checkpoint is prepared and the workspace is unchanged since it.
    Ready,
    /// The reasons, each once, in the order the startup brief lists its
    /// risks: the checkpoint's, `inventory-incomplete` for a capped
    /// re-check, then `workspace-changed`.
    Uncertain(Vec<SwitchReason>),
}

/// What the shell spawns the target with. Only [`restart`] builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPlan {
    id: CheckpointId,
    prompt: AgentPrompt,
    brief: String,
    consistency: Consistency,
    state: SwitchState,
    target: AdapterId,
}

impl RestartPlan {
    /// The checkpoint this plan was made from.
    #[must_use]
    pub const fn id(&self) -> &CheckpointId {
        &self.id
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

    /// How the workspace compares with the checkpoint's inventory.
    #[must_use]
    pub const fn consistency(&self) -> &Consistency {
        &self.consistency
    }

    /// Whether the restart may claim the switch.
    #[must_use]
    pub const fn state(&self) -> &SwitchState {
        &self.state
    }

    /// The adapter to spawn.
    #[must_use]
    pub const fn target(&self) -> &AdapterId {
        &self.target
    }
}

/// What the shell did with a switch, which [`record_outcome`] turns into
/// its outcome. The shell reports this, never the outcome itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartEnd<'a> {
    /// The shell spawned the target with the plan's prompt.
    Spawned(&'a RestartPlan),
    /// The shell tried to spawn the target with the plan's prompt, and the
    /// spawn failed.
    SpawnFailed(&'a RestartPlan),
    /// The user cancelled the switch before any spawn, with or without a
    /// plan.
    Cancelled(&'a CheckpointId),
    /// The user cancelled a switch whose target may already have been
    /// spawned: its checkpoint holds a started mark and no outcome.
    /// [`record_outcome`] turns a [`Self::Cancelled`] into this one when it
    /// finds the mark, so a shell reports a plain cancel either way.
    CancelledStarted(&'a CheckpointId),
}

impl<'a> RestartEnd<'a> {
    /// The checkpoint the switch belongs to.
    #[must_use]
    pub const fn id(&self) -> &'a CheckpointId {
        match *self {
            Self::Spawned(plan) | Self::SpawnFailed(plan) => &plan.id,
            Self::Cancelled(id) | Self::CancelledStarted(id) => id,
        }
    }

    /// `claimed` for a [`SwitchState::Ready`] plan that spawned, `aborted`
    /// for a cancel before any spawn, `uncertain` for anything else, a
    /// cancel of a switch that may have spawned included (HTP-001-R15).
    #[must_use]
    pub fn outcome(&self) -> SwitchOutcome {
        match self {
            Self::Spawned(plan) if plan.state == SwitchState::Ready => SwitchOutcome::Claimed,
            Self::Spawned(_) | Self::SpawnFailed(_) | Self::CancelledStarted(_) => {
                SwitchOutcome::Uncertain
            }
            Self::Cancelled(_) => SwitchOutcome::Aborted,
        }
    }
}

/// Why a switch step could not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SwitchError {
    /// The workspace root could not be inventoried at all. A capped
    /// inventory is not an error: the switch comes out `uncertain`.
    #[error("the workspace could not be inventoried: {0}")]
    Inventory(WorkspaceInventoryError),
    /// The switch check's definition scan failed.
    #[error("the switch check failed: {0}")]
    Definition(DefinitionError),
    /// The facts did not form a checkpoint.
    #[error("the checkpoint could not be built: {0}")]
    Checkpoint(CheckpointError),
    /// The checkpoint store refused the request.
    #[error("the checkpoint store failed: {0}")]
    Store(CheckpointStoreError),
    /// The stored body no longer digests to its sealed value. Unproven
    /// integrity needs human review (target-architecture.md § Model and
    /// harness switching), so no run may start with this brief.
    #[error("the checkpoint's integrity could not be verified")]
    CheckpointUnverified,
    /// The stored text is not a sealed checkpoint this version reads.
    #[error("the stored checkpoint is malformed: {0}")]
    CheckpointMalformed(CheckpointError),
    /// The workspace is not the project the checkpoint was taken in, by
    /// the switch's project identity ([`SWITCH_PROJECT_DOMAIN`]): the
    /// target restarts in the same active project root (step 4).
    #[error("the checkpoint belongs to another project")]
    ProjectMismatch,
    /// The switch already came to this outcome, which is terminal: a
    /// restart of it plans nothing, and a different outcome is not
    /// recorded.
    #[error("the switch already concluded as `{}`", .0.as_str())]
    CheckpointConcluded(SwitchOutcome),
    /// The brief and the user's prompt together exceed
    /// [`AgentPrompt::MAX_BYTES`]; a shorter prompt may fit.
    #[error("the startup brief and the prompt together exceed the prompt size cap")]
    PromptTooLarge,
    /// The composed prompt holds a NUL byte. Both parts are built from
    /// validated text, so this is not expected.
    #[error("the composed prompt contains an interior NUL byte")]
    PromptContainsNul,
}

/// Seal and save the checkpoint of a switch whose outgoing run the shell
/// has stopped.
///
/// Takes the inventory first, then runs the switch check for the target,
/// whose definition reference the checkpoint carries; the project is the
/// switch's identity digest of the root ([`SWITCH_PROJECT_DOMAIN`]) and
/// the time is the clock's. The checkpoint's own
/// [`PreparedSwitch::state`] says which conditions it proves, and
/// [`PreparedSwitch::inventory_gap`] why the inventory is incomplete, when
/// the walk said.
///
/// # Errors
///
/// [`SwitchError::Inventory`] when the root cannot be inventoried,
/// [`SwitchError::Definition`] when the switch check's scan fails,
/// [`SwitchError::Checkpoint`] for facts no checkpoint can hold (a
/// terminal state with no run), [`SwitchError::Store`] when the store
/// refuses the text. Nothing is saved on any error.
pub fn prepare(
    ports: &SwitchPorts<'_>,
    request: PrepareRequest,
) -> Result<PreparedSwitch, SwitchError> {
    let PrepareRequest {
        workspace,
        outgoing,
        target,
        chosen_host,
        goal,
    } = request;
    let taken = ports
        .inventory
        .take(&workspace)
        .map_err(SwitchError::Inventory)?;
    let inventory_gap = taken
        .gap()
        .map(|gap| opaque_gap(gap, ports.hasher))
        .transpose()?;
    let inventory = opaque_paths(&taken, ports.hasher)?;
    let switch_check = switch_check(
        &ports.definition(),
        &workspace,
        &target,
        chosen_host.as_deref(),
    )
    .map_err(SwitchError::Definition)?;
    let checkpoint = SwitchCheckpoint::new(CheckpointFacts {
        created_unix_seconds: unix_seconds(ports.clock.now()),
        project: switch_project_identity(ports.hasher, &workspace),
        outgoing,
        target,
        goal,
        definition: switch_check.reference.clone(),
        inventory,
    })
    .map_err(SwitchError::Checkpoint)?;
    let sealed = seal(&checkpoint, ports.hasher);
    // The digest `seal` wrote: the SHA-256 of the encoded body.
    let sealed_digest = ports.hasher.sha256(checkpoint.encode_body().as_bytes());
    let id = ports.store.save(&sealed).map_err(SwitchError::Store)?;
    Ok(PreparedSwitch {
        id,
        checkpoint,
        sealed_digest,
        switch_check,
        inventory_gap,
    })
}

/// Plan the restart of the switch `request.id`: refuse it once concluded,
/// reopen its checkpoint, re-check the workspace, and compose the target's
/// prompt from the startup brief and the user's prompt. Spawns nothing.
///
/// The plan is [`SwitchState::Ready`] only when the checkpoint is
/// `prepared`, the workspace is [`Consistency::Consistent`] with it and no
/// earlier restart marked it started ([`mark_started`]); otherwise it is
/// [`SwitchState::Uncertain`] with every reason once. A started mark with
/// no outcome means an earlier restart may have spawned the target and
/// been interrupted before it recorded anything: that is
/// [`SwitchReason::PreviouslyStarted`].
///
/// # Errors
///
/// [`SwitchError::Store`] when the id, its outcome or its started mark
/// cannot be read,
/// [`SwitchError::CheckpointConcluded`] for a switch that already has an
/// outcome, checked first, so a concluded switch is never planned, and so
/// never spawned, again (its outcome is synced again first, and a store
/// that cannot is [`SwitchError::Store`]); [`SwitchError::CheckpointUnverified`] when the
/// integrity digest does not match, [`SwitchError::CheckpointMalformed`]
/// for a text that is not a sealed checkpoint,
/// [`SwitchError::ProjectMismatch`] for a workspace whose switch project
/// identity is not the checkpoint's, [`SwitchError::Inventory`] when the
/// root cannot be inventoried, [`SwitchError::PromptTooLarge`] when the
/// brief and the prompt do not fit together. None of them changes the
/// stored checkpoint, so a restart that has no outcome yet can be
/// retried.
pub fn restart(
    ports: &SwitchPorts<'_>,
    request: RestartRequest,
) -> Result<RestartPlan, SwitchError> {
    let RestartRequest {
        id,
        workspace,
        prompt,
    } = request;
    if let Some(outcome) = ports.store.outcome(&id).map_err(SwitchError::Store)? {
        // Recording the outcome again is the store's idempotent sync of its
        // entry: one whose directory sync failed when it was recorded is
        // made durable by this next touch, and while it still cannot be
        // the refusal is the store's own error (#333).
        return match ports.store.record_outcome(&id, outcome) {
            Ok(()) => Err(SwitchError::CheckpointConcluded(outcome)),
            Err(CheckpointStoreError::Concluded(existing)) => {
                Err(SwitchError::CheckpointConcluded(existing))
            }
            Err(error) => Err(SwitchError::Store(error)),
        };
    }
    let started = ports.store.is_started(&id).map_err(SwitchError::Store)?;
    let text = ports.store.load(&id).map_err(SwitchError::Store)?;
    let checkpoint = open(&text, ports.hasher).map_err(open_failure)?;
    // `open` has checked this digest against the integrity record; it is
    // re-derived over the body, as the brief's provenance names it.
    let (body, _) = split_sealed(&text).map_err(SwitchError::CheckpointMalformed)?;
    let sealed_digest = ports.hasher.sha256(body.as_bytes());
    let facts = checkpoint.facts();
    if switch_project_identity(ports.hasher, &workspace) != facts.project {
        return Err(SwitchError::ProjectMismatch);
    }
    let now = opaque_paths(
        &ports
            .inventory
            .take(&workspace)
            .map_err(SwitchError::Inventory)?,
        ports.hasher,
    )?;
    let consistency = facts.inventory.compare(&now);
    let brief = render_brief(&checkpoint, &sealed_digest, &consistency);
    let prompt = compose_prompt(&brief, &prompt).map_err(|error| match error {
        PromptError::TooLarge => SwitchError::PromptTooLarge,
        PromptError::ContainsNul => SwitchError::PromptContainsNul,
    })?;
    let state = switch_state(&checkpoint.state(), &consistency, started);
    Ok(RestartPlan {
        id,
        prompt,
        brief,
        consistency,
        state,
        target: facts.target.clone(),
    })
}

/// Record what became of a switch, derived from what the shell did
/// ([`RestartEnd::outcome`]), and return it.
///
/// The shell calls this after a spawn attempt or a cancel. It never names
/// the outcome: `claimed` comes only from a ready plan whose spawn
/// succeeded, so Omnifrons cannot render false completion (HTP-001-R15).
///
/// The outcome is terminal: reporting the one already recorded again is
/// acknowledged with it, and nothing is recorded twice. A cancel of a
/// switch whose checkpoint holds a started mark ([`mark_started`]) is
/// recorded `uncertain`, not `aborted`: the target may be running.
///
/// # Errors
///
/// [`SwitchError::CheckpointConcluded`] with the outcome already recorded
/// when it is another one, which stays; [`SwitchError::Store`] when the
/// store cannot record it, an unknown id included, or cannot say whether
/// a cancelled switch was marked.
pub fn record_outcome(
    ports: &SwitchPorts<'_>,
    end: RestartEnd<'_>,
) -> Result<SwitchOutcome, SwitchError> {
    // Only an unconcluded cancel reads the mark: a switch that already has
    // an outcome keeps it, and its cancel is refused with it, as before the
    // mark (a restart that recorded `uncertain` is never acknowledged as a
    // cancel).
    let end = match end {
        RestartEnd::Cancelled(id)
            if ports
                .store
                .outcome(id)
                .map_err(SwitchError::Store)?
                .is_none()
                && ports.store.is_started(id).map_err(SwitchError::Store)? =>
        {
            RestartEnd::CancelledStarted(id)
        }
        other => other,
    };
    let outcome = end.outcome();
    match ports.store.record_outcome(end.id(), outcome) {
        Ok(()) => Ok(outcome),
        Err(CheckpointStoreError::Concluded(existing)) if existing == outcome => Ok(outcome),
        Err(CheckpointStoreError::Concluded(existing)) => {
            Err(SwitchError::CheckpointConcluded(existing))
        }
        Err(error) => Err(SwitchError::Store(error)),
    }
}

/// Durably mark that the shell is about to spawn the target of `plan`.
///
/// The shell calls this once the restart is cleared to spawn (a ready plan,
/// or an uncertain one the user chose to start anyway) and before the
/// spawn, and spawns nothing when it fails. A crash after the spawn and
/// before [`record_outcome`] then leaves the mark with no outcome, which
/// [`restart`] reads as [`SwitchReason::PreviouslyStarted`] and a cancel
/// records as `uncertain`, never `aborted` or a second `claimed`.
///
/// # Errors
///
/// [`SwitchError::Store`] when the mark cannot be made durable, an unknown
/// id included.
pub fn mark_started(ports: &SwitchPorts<'_>, plan: &RestartPlan) -> Result<(), SwitchError> {
    ports
        .store
        .mark_started(plan.id())
        .map_err(SwitchError::Store)
}

/// `result`, or `None` for a checkpoint pruned since it was listed, which
/// leaves nothing to offer; any other store failure is the error.
fn read<T>(result: Result<T, CheckpointStoreError>) -> Result<Option<T>, SwitchError> {
    match result {
        Err(CheckpointStoreError::NotFound) => Ok(None),
        other => other.map(Some).map_err(SwitchError::Store),
    }
}

/// The step error of a checkpoint that did not open.
fn open_failure(error: OpenError) -> SwitchError {
    match error {
        OpenError::IntegrityMismatch => SwitchError::CheckpointUnverified,
        OpenError::Malformed(error) => SwitchError::CheckpointMalformed(error),
    }
}

/// A switch with no outcome yet, as the Switch section lists it. Only what
/// the section shows: no goal, no inventory, no path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSwitch {
    /// The checkpoint, which [`restart`] and [`record_outcome`] take.
    pub id: CheckpointId,
    /// When the checkpoint was taken, in seconds since the Unix epoch.
    pub created_unix_seconds: u64,
    /// The adapter of the run the switch stopped.
    pub outgoing: AdapterId,
    /// The adapter the switch restarts into.
    pub target: AdapterId,
    /// [`SwitchState::Ready`] for a prepared checkpoint, else its reasons
    /// (the workspace is not compared here, so no `workspace-changed` and
    /// no re-check reason), with [`SwitchReason::PreviouslyStarted`] when
    /// [`Self::started`].
    pub state: SwitchState,
    /// Whether a started mark exists: an earlier restart may have spawned
    /// the target and been interrupted before it recorded an outcome.
    pub started: bool,
}

/// One checkpoint [`list_pending`] found with no outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingEntry {
    /// A checkpoint of the active project that opened.
    Readable(PendingSwitch),
    /// A checkpoint that could not be read or verified: it can never be
    /// restarted. Its project is unknown, so it is listed whatever the
    /// workspace. `error` is the one [`restart`] gives for it
    /// ([`SwitchError::Store`], [`SwitchError::CheckpointUnverified`] or
    /// [`SwitchError::CheckpointMalformed`]).
    Unreadable {
        /// The checkpoint.
        id: CheckpointId,
        /// Why it did not open.
        error: SwitchError,
        /// Whether a cancel can conclude it. A cancel reads the outcome and
        /// the started mark, never the sealed text, so it fails the same way
        /// when one of those could not be read, and succeeds when only the
        /// text could not be loaded or verified.
        cancellable: bool,
    },
}

/// The switches with no outcome yet, which the Switch section offers to
/// restart or cancel after an app restart, newest first, as the store
/// lists them.
///
/// Read-only: it takes no inventory, spawns nothing and records neither an
/// outcome nor a mark. A concluded switch is skipped, as is a checkpoint of
/// another project than `workspace`'s (by the switch's project identity,
/// as [`restart`] refuses it) and one the store no longer holds. A
/// checkpoint with a started mark and no outcome is
/// [`SwitchReason::PreviouslyStarted`], as [`restart`] plans it: uncertain,
/// never claimed. One that cannot be read is an
/// [`PendingEntry::Unreadable`] row, and never fails the others.
///
/// # Errors
///
/// [`SwitchError::Store`] when the store cannot enumerate its checkpoints.
pub fn list_pending(
    ports: &SwitchPorts<'_>,
    workspace: &WorkspaceRoot,
) -> Result<Vec<PendingEntry>, SwitchError> {
    let ids = ports.store.list().map_err(SwitchError::Store)?;
    let project = switch_project_identity(ports.hasher, workspace);
    let mut pending = Vec::new();
    for id in ids {
        match pending_entry(ports, &project, &id) {
            Ok(Some(entry)) => pending.push(entry),
            Ok(None) => {}
            Err(Unread { error, cancellable }) => pending.push(PendingEntry::Unreadable {
                id,
                error,
                cancellable,
            }),
        }
    }
    Ok(pending)
}

/// Why a checkpoint could not be read, and whether a cancel can still
/// conclude it.
struct Unread {
    error: SwitchError,
    cancellable: bool,
}

/// The entry for `id`, or `None` when it is not pending for `project`; an
/// [`Unread`] for a checkpoint that cannot be read, in the order
/// [`restart`] reads it: outcome, mark, text. A failure of the outcome or
/// the mark is not cancellable, as a cancel reads those two first; one of
/// the text is.
fn pending_entry(
    ports: &SwitchPorts<'_>,
    project: &Sha256Digest,
    id: &CheckpointId,
) -> Result<Option<PendingEntry>, Unread> {
    let record = |error| Unread {
        error,
        cancellable: false,
    };
    let text_failure = |error| Unread {
        error,
        cancellable: true,
    };
    if read(ports.store.outcome(id))
        .map_err(record)?
        .is_none_or(|outcome| outcome.is_some())
    {
        return Ok(None);
    }
    let Some(started) = read(ports.store.is_started(id)).map_err(record)? else {
        return Ok(None);
    };
    let Some(text) = read(ports.store.load(id)).map_err(text_failure)? else {
        return Ok(None);
    };
    let checkpoint = open(&text, ports.hasher)
        .map_err(open_failure)
        .map_err(text_failure)?;
    let facts = checkpoint.facts();
    if facts.project != *project {
        return Ok(None);
    }
    Ok(Some(PendingEntry::Readable(PendingSwitch {
        id: id.clone(),
        created_unix_seconds: facts.created_unix_seconds,
        outgoing: facts.outgoing.adapter.clone(),
        target: facts.target.clone(),
        state: switch_state(&checkpoint.state(), &Consistency::Consistent, started),
        started,
    })))
}

/// The switch's project identity of `workspace`:
/// `sha256(SWITCH_PROJECT_DOMAIN ‖ the canonical root's OS-encoded
/// bytes)`. Every byte of the path counts, UTF-8 or not; the encoding is
/// the platform's own, which a same-device checkpoint never leaves.
fn switch_project_identity(hasher: &dyn ContentHasher, workspace: &WorkspaceRoot) -> Sha256Digest {
    let mut preimage = SWITCH_PROJECT_DOMAIN.to_vec();
    preimage.extend_from_slice(workspace.path().as_os_str().as_encoded_bytes());
    hasher.sha256(&preimage)
}

/// The checkpoint's reasons, `inventory-incomplete` for an unproven
/// re-check unless already there, then `workspace-changed`: the order
/// `omnifrons_domain::switch_brief` lists the brief's risks in. Then
/// `previously-started` for a checkpoint with a started mark, which the
/// brief, a domain text built before the mark, does not list.
fn switch_state(
    checkpoint: &CheckpointState,
    consistency: &Consistency,
    started: bool,
) -> SwitchState {
    let mut reasons: Vec<SwitchReason> = match checkpoint {
        CheckpointState::Prepared => Vec::new(),
        CheckpointState::Uncertain(reasons) => reasons
            .iter()
            .copied()
            .map(SwitchReason::Unproven)
            .collect(),
    };
    let incomplete = SwitchReason::Unproven(Unproven::InventoryIncomplete);
    if *consistency == Consistency::Unproven && !reasons.contains(&incomplete) {
        reasons.push(incomplete);
    }
    if matches!(consistency, Consistency::Changed(_)) {
        reasons.push(SwitchReason::WorkspaceChanged);
    }
    if started {
        reasons.push(SwitchReason::PreviouslyStarted);
    }
    if reasons.is_empty() {
        SwitchState::Ready
    } else {
        SwitchState::Uncertain(reasons)
    }
}

/// `time` in whole seconds since the Unix epoch; an instant before it
/// counts as the epoch, as the snapshot ids count it.
fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

/// `inventory` with every secret-shaped path replaced by
/// `redacted/<sha256 of the path>`. The same names come out at prepare and
/// at restart, so the comparison still works, and no secret reaches the
/// checkpoint or the brief (TM-001-R6), which
/// [`SwitchCheckpoint::new`] enforces.
fn opaque_paths(
    inventory: &Inventory,
    hasher: &dyn ContentHasher,
) -> Result<Inventory, SwitchError> {
    let complete = inventory.is_complete();
    let entries = inventory
        .entries()
        .iter()
        .map(|entry| {
            Ok(InventoryEntry {
                path: opaque_path(&entry.path, hasher)?,
                digest: entry.digest,
                size: entry.size,
            })
        })
        .collect::<Result<Vec<_>, SwitchError>>()?;
    Inventory::new(entries, complete)
        .map_err(|error| SwitchError::Inventory(WorkspaceInventoryError::Invalid(error)))
}

/// `gap` with its path, if any, under the name [`opaque_paths`] gives it.
fn opaque_gap(gap: &InventoryGap, hasher: &dyn ContentHasher) -> Result<InventoryGap, SwitchError> {
    Ok(InventoryGap {
        kind: gap.kind,
        path: gap
            .path
            .as_ref()
            .map(|path| opaque_path(path, hasher))
            .transpose()?,
    })
}

/// `path` itself, or `redacted/<sha256 of the path>` when it is
/// secret-shaped.
fn opaque_path(
    path: &RootRelativePath,
    hasher: &dyn ContentHasher,
) -> Result<RootRelativePath, SwitchError> {
    let text = path.as_str();
    if scrub_secrets(text) == text {
        return Ok(path.clone());
    }
    let opaque = format!("redacted/{}", hasher.sha256(text.as_bytes()).to_hex());
    // `redacted/` and 64 hex digits is always a valid root-relative path, so
    // this error cannot occur; it is mapped rather than unwrapped.
    RootRelativePath::new(opaque)
        .map_err(|_| SwitchError::Inventory(WorkspaceInventoryError::RootUnreadable))
}
