//! The same-device switch as an application service (target-architecture.md
//! § Model and harness switching): `prepare` seals and stores a checkpoint,
//! `restart` reopens it and plans the target's prompt, and the outcome the
//! shell reports is derived from the plan, never named by the shell.
//!
//! Only compiled with `--features contract-tests`: the fake hasher, the
//! fixed clock and the in-memory definition tree live behind that feature.

#![cfg(feature = "contract-tests")]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::content_hasher::ContentHasher;
use omnifrons_app::contract::approval_store::FixedClock;
use omnifrons_app::contract::definition::{InMemoryDefinitionTree, TreeSnapshotBuilder};
use omnifrons_app::contract::publication::FakeHasher;
use omnifrons_app::switch::{
    CheckpointId, CheckpointIdError, CheckpointStore, CheckpointStoreError, PendingEntry,
    PendingSwitch, PrepareRequest, PreparedSwitch, RestartEnd, RestartPlan, RestartRequest,
    SwitchError, SwitchOutcome, SwitchPorts, SwitchReason, SwitchState, list_pending, mark_started,
    prepare, record_outcome, restart,
};
use omnifrons_app::switch_checkpoint::open;
use omnifrons_app::workspace_inventory::{WorkspaceInventory, WorkspaceInventoryError};
use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::definition::{FileShape, IdentityFile, IdentityKind};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::outbox::RunId;
use omnifrons_domain::scope::ProcessTerminalState;
use omnifrons_domain::switch_brief::render_brief;
use omnifrons_domain::switch_check::DefinitionReference;
use omnifrons_domain::switch_checkpoint::{
    CheckpointState, Consistency, Inventory, InventoryEntry, InventoryGap, InventoryGapKind,
    OutgoingRun, RootRelativePath, Unproven, split_sealed,
};

const CREATED: u64 = 1_795_770_799;
const AGENTS_BYTES: &[u8] = b"# Sample\n\nYou are Sample.\n";
const GOAL: &str = "Fix the failing test.";

/// Sealed texts by id, and every outcome recorded, in order: first-wins,
/// as the port requires, so each id appears at most once.
#[derive(Default)]
struct MemoryStore {
    texts: RefCell<Vec<String>>,
    outcomes: RefCell<Vec<(CheckpointId, SwitchOutcome)>>,
    /// The ids marked started, in order, each at most once.
    started: RefCell<Vec<CheckpointId>>,
    /// Failures to inject, each on every call until cleared.
    faults: RefCell<Faults>,
}

/// Which store calls fail, with `Unavailable`.
#[derive(Default, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // independent fault switches, each set by its own test
struct Faults {
    mark: bool,
    started: bool,
    /// The enumeration of the stored checkpoints.
    list: bool,
    /// The read of a checkpoint's outcome, as an outcome file that exists
    /// but cannot be read would answer.
    outcome: bool,
    /// The read of a checkpoint's sealed text, as a file that exists but
    /// cannot be loaded (invalid UTF-8, too large, not openable) would
    /// answer: its outcome and mark stay readable.
    text: bool,
    /// The directory sync of an outcome already recorded: a record that
    /// finds its outcome there (the same one or another) answers
    /// `Unavailable`, as the filesystem store does when that sync fails.
    outcome_sync: bool,
}

impl MemoryStore {
    /// The stored text, whatever the faults: whether the checkpoint is held.
    fn exists(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError> {
        Self::index(id)
            .and_then(|at| self.texts.borrow().get(at).cloned())
            .ok_or(CheckpointStoreError::NotFound)
    }

    fn index(id: &CheckpointId) -> Option<usize> {
        id.as_str().strip_prefix("checkpoint-")?.parse().ok()
    }

    /// Overwrites the text stored under `id`, as a corrupted file would.
    fn replace(&self, id: &CheckpointId, text: String) {
        let at = Self::index(id).expect("an id this store issued");
        self.texts.borrow_mut()[at] = text;
    }
}

impl CheckpointStore for MemoryStore {
    fn save(&self, sealed: &str) -> Result<CheckpointId, CheckpointStoreError> {
        let mut texts = self.texts.borrow_mut();
        texts.push(sealed.to_string());
        Ok(CheckpointId::new(format!("checkpoint-{}", texts.len() - 1)).expect("valid id"))
    }

    fn load(&self, id: &CheckpointId) -> Result<String, CheckpointStoreError> {
        let text = self.exists(id)?;
        if self.faults.borrow().text {
            return Err(CheckpointStoreError::Unavailable);
        }
        Ok(text)
    }

    fn outcome(&self, id: &CheckpointId) -> Result<Option<SwitchOutcome>, CheckpointStoreError> {
        self.exists(id)?;
        if self.faults.borrow().outcome {
            return Err(CheckpointStoreError::Unavailable);
        }
        Ok(self
            .outcomes
            .borrow()
            .iter()
            .find(|(recorded, _)| recorded == id)
            .map(|&(_, outcome)| outcome))
    }

    fn record_outcome(
        &self,
        id: &CheckpointId,
        outcome: SwitchOutcome,
    ) -> Result<(), CheckpointStoreError> {
        match self.outcome(id)? {
            None => {
                self.outcomes.borrow_mut().push((id.clone(), outcome));
                Ok(())
            }
            Some(_) if self.faults.borrow().outcome_sync => Err(CheckpointStoreError::Unavailable),
            Some(existing) if existing == outcome => Ok(()),
            Some(existing) => Err(CheckpointStoreError::Concluded(existing)),
        }
    }

    fn mark_started(&self, id: &CheckpointId) -> Result<(), CheckpointStoreError> {
        self.exists(id)?;
        if self.faults.borrow().mark {
            return Err(CheckpointStoreError::Unavailable);
        }
        let mut started = self.started.borrow_mut();
        if !started.contains(id) {
            started.push(id.clone());
        }
        Ok(())
    }

    fn is_started(&self, id: &CheckpointId) -> Result<bool, CheckpointStoreError> {
        self.exists(id)?;
        if self.faults.borrow().started {
            return Err(CheckpointStoreError::Unavailable);
        }
        Ok(self.started.borrow().contains(id))
    }

    fn list(&self) -> Result<Vec<CheckpointId>, CheckpointStoreError> {
        if self.faults.borrow().list {
            return Err(CheckpointStoreError::Unavailable);
        }
        Ok((0..self.texts.borrow().len())
            .rev()
            .map(|at| CheckpointId::new(format!("checkpoint-{at}")).expect("valid id"))
            .collect())
    }
}

/// A [`WorkspaceInventory`] that answers each take with the next scripted
/// result, and panics when the script runs out.
struct ScriptedInventory(RefCell<VecDeque<Result<Inventory, WorkspaceInventoryError>>>);

impl WorkspaceInventory for ScriptedInventory {
    fn take(&self, _root: &WorkspaceRoot) -> Result<Inventory, WorkspaceInventoryError> {
        self.0
            .borrow_mut()
            .pop_front()
            .expect("an inventory was scripted for this take")
    }
}

fn workspace() -> WorkspaceRoot {
    WorkspaceRoot::new(std::env::temp_dir()).expect("valid workspace")
}

fn inventory(files: &[(&str, u8)], complete: bool) -> Inventory {
    let entries = files
        .iter()
        .map(|&(path, byte)| InventoryEntry {
            path: RootRelativePath::new(path).expect("root-relative path"),
            digest: Sha256Digest([byte; 32]),
            size: 1,
        })
        .collect();
    Inventory::new(entries, complete).expect("inventory")
}

/// `count` complete inventories of the same files.
fn unchanged(count: usize) -> Vec<Result<Inventory, WorkspaceInventoryError>> {
    (0..count)
        .map(|_| Ok(inventory(&[("src/lib.rs", 1)], true)))
        .collect()
}

fn stopped() -> OutgoingRun {
    OutgoingRun {
        adapter: AdapterId::claude_code(),
        run: Some(RunId::new("run-1").expect("run id")),
        terminal: Some(ProcessTerminalState::Exited { code: Some(0) }),
    }
}

fn not_seen_to_end() -> OutgoingRun {
    OutgoingRun {
        terminal: None,
        ..stopped()
    }
}

fn prompt(text: &str) -> AgentPrompt {
    AgentPrompt::new(text).expect("prompt")
}

/// The switch's own project identity, re-derived from its documented
/// preimage: `sha256("omnifrons-switch-project-v1" ‖ the canonical path's
/// OS-encoded bytes)`, never a lossy UTF-8 rendering of them.
fn switch_identity(workspace: &WorkspaceRoot) -> Sha256Digest {
    let mut preimage = b"omnifrons-switch-project-v1".to_vec();
    preimage.extend_from_slice(workspace.path().as_os_str().as_encoded_bytes());
    FakeHasher.sha256(&preimage)
}

fn tokens(state: &SwitchState) -> Vec<&'static str> {
    match state {
        SwitchState::Ready => Vec::new(),
        SwitchState::Uncertain(reasons) => reasons.iter().map(|r| r.as_str()).collect(),
    }
}

/// The fakes one switch runs against: a root holding `AGENTS.md`, a clock
/// fixed at [`CREATED`], and the inventories each take answers, in order.
struct Fixture {
    tree: InMemoryDefinitionTree,
    inventory: ScriptedInventory,
    clock: FixedClock,
    store: MemoryStore,
}

impl Fixture {
    fn new(takes: Vec<Result<Inventory, WorkspaceInventoryError>>) -> Self {
        Self::in_workspace(&workspace(), takes)
    }

    /// As [`Self::new`], with the definition tree's root at `root`.
    fn in_workspace(
        root: &WorkspaceRoot,
        takes: Vec<Result<Inventory, WorkspaceInventoryError>>,
    ) -> Self {
        let agents = IdentityFile {
            kind: IdentityKind::Agents,
            bytes: AGENTS_BYTES.to_vec(),
            shape: FileShape::Regular,
        };
        let snapshot = TreeSnapshotBuilder::new()
            .directory(".", vec![agents], Vec::new(), Vec::new())
            .build();
        Self {
            tree: InMemoryDefinitionTree::new().with_snapshot(root, snapshot),
            inventory: ScriptedInventory(RefCell::new(takes.into())),
            clock: FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(CREATED)),
            store: MemoryStore::default(),
        }
    }

    fn ports(&self) -> SwitchPorts<'_> {
        SwitchPorts {
            tree: &self.tree,
            hasher: &FakeHasher,
            inventory: &self.inventory,
            clock: &self.clock,
            store: &self.store,
        }
    }

    fn try_prepare(&self, outgoing: OutgoingRun) -> Result<PreparedSwitch, SwitchError> {
        self.try_prepare_in(workspace(), outgoing)
    }

    fn try_prepare_in(
        &self,
        workspace: WorkspaceRoot,
        outgoing: OutgoingRun,
    ) -> Result<PreparedSwitch, SwitchError> {
        prepare(
            &self.ports(),
            PrepareRequest {
                workspace,
                outgoing,
                target: AdapterId::stream_json_cli(),
                chosen_host: None,
                goal: Some(prompt(GOAL)),
            },
        )
    }

    fn prepare(&self, outgoing: OutgoingRun) -> PreparedSwitch {
        self.try_prepare(outgoing).expect("prepare succeeds")
    }

    fn restart_in(
        &self,
        workspace: WorkspaceRoot,
        id: &CheckpointId,
        text: &str,
    ) -> Result<RestartPlan, SwitchError> {
        restart(
            &self.ports(),
            RestartRequest {
                id: id.clone(),
                workspace,
                prompt: prompt(text),
            },
        )
    }

    fn restart(&self, id: &CheckpointId, text: &str) -> Result<RestartPlan, SwitchError> {
        self.restart_in(workspace(), id, text)
    }
}

#[test]
fn prepare_saves_a_sealed_checkpoint_that_open_accepts() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());

    let text = fixture
        .store
        .load(&prepared.id)
        .expect("the checkpoint is saved");
    assert_eq!(open(&text, &FakeHasher), Ok(prepared.checkpoint.clone()));
    let (_, sealed) = split_sealed(&text).expect("a sealed text");
    assert_eq!(prepared.sealed_digest, sealed);

    let facts = prepared.checkpoint.facts();
    assert_eq!(facts.goal, Some(prompt(GOAL)));
    assert_eq!(facts.outgoing, stopped());
    assert_eq!(facts.target, AdapterId::stream_json_cli());
    assert_eq!(facts.created_unix_seconds, CREATED);
    assert_eq!(facts.project, switch_identity(&workspace()));
    assert_eq!(facts.inventory, inventory(&[("src/lib.rs", 1)], true));
    assert_eq!(facts.definition, prepared.switch_check.reference);
    assert_eq!(
        facts.definition.as_ref().map(DefinitionReference::path),
        Some("AGENTS.md")
    );
    assert_eq!(prepared.state(), CheckpointState::Prepared);
    assert_eq!(
        prepared.inventory_gap, None,
        "a complete inventory has no gap"
    );
}

#[test]
fn an_unreadable_root_is_an_error_and_saves_nothing() {
    let fixture = Fixture::new(vec![Err(WorkspaceInventoryError::RootUnreadable)]);
    assert_eq!(
        fixture.try_prepare(stopped()),
        Err(SwitchError::Inventory(
            WorkspaceInventoryError::RootUnreadable
        ))
    );
    assert!(fixture.store.texts.borrow().is_empty());
}

#[test]
fn a_stopped_run_and_an_unchanged_workspace_give_a_ready_plan() {
    let fixture = Fixture::new(unchanged(2));
    let prepared = fixture.prepare(stopped());
    let plan = fixture
        .restart(&prepared.id, "Carry on.")
        .expect("restart succeeds");

    assert_eq!(plan.state(), &SwitchState::Ready);
    assert_eq!(plan.consistency(), &Consistency::Consistent);
    assert_eq!(plan.target(), &AdapterId::stream_json_cli());
    assert_eq!(plan.id(), &prepared.id);
    assert_eq!(
        plan.brief(),
        render_brief(
            &prepared.checkpoint,
            &prepared.sealed_digest,
            &Consistency::Consistent
        )
    );
    assert!(plan.brief().contains("Switch state: prepared\n"));
    assert!(plan.prompt().as_str().starts_with(plan.brief()));
    assert!(plan.prompt().as_str().ends_with("\nCarry on."));
}

#[test]
fn a_run_not_seen_to_end_gives_an_uncertain_plan() {
    let fixture = Fixture::new(unchanged(2));
    let prepared = fixture.prepare(not_seen_to_end());
    assert_eq!(
        prepared.state(),
        CheckpointState::Uncertain(vec![Unproven::RunNotTerminal])
    );

    let plan = fixture
        .restart(&prepared.id, "Go.")
        .expect("restart succeeds");
    assert_eq!(
        plan.state(),
        &SwitchState::Uncertain(vec![SwitchReason::Unproven(Unproven::RunNotTerminal)])
    );
    assert_eq!(tokens(plan.state()), ["run-not-terminal"]);
    assert!(plan.brief().contains("Switch state: uncertain\n"));
}

#[test]
fn a_workspace_changed_between_prepare_and_restart_gives_workspace_changed() {
    let fixture = Fixture::new(vec![
        Ok(inventory(&[("src/lib.rs", 1)], true)),
        Ok(inventory(&[("src/lib.rs", 2)], true)),
    ]);
    let prepared = fixture.prepare(stopped());
    let plan = fixture
        .restart(&prepared.id, "Go.")
        .expect("restart succeeds");

    assert_eq!(
        plan.state(),
        &SwitchState::Uncertain(vec![SwitchReason::WorkspaceChanged])
    );
    assert_eq!(tokens(plan.state()), ["workspace-changed"]);
    assert!(matches!(plan.consistency(), Consistency::Changed(_)));
    // The plan's token is the one the brief lists, so the two never drift.
    assert!(plan.brief().contains("\n- workspace-changed: "));
}

#[test]
fn a_capped_inventory_gives_inventory_incomplete_once() {
    let files = [("src/lib.rs", 1)];
    for (at_prepare, at_restart) in [(false, false), (true, false), (false, true)] {
        let fixture = Fixture::new(vec![
            Ok(inventory(&files, at_prepare)),
            Ok(inventory(&files, at_restart)),
        ]);
        let prepared = fixture.prepare(stopped());
        let plan = fixture
            .restart(&prepared.id, "Go.")
            .expect("restart succeeds");
        assert_eq!(
            tokens(plan.state()),
            ["inventory-incomplete"],
            "complete at prepare: {at_prepare}, at restart: {at_restart}"
        );
        assert_eq!(plan.consistency(), &Consistency::Unproven);
    }
}

#[test]
fn a_tampered_stored_text_is_unverified() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    let text = fixture.store.load(&prepared.id).expect("saved");
    let tampered = text.replacen("created=10:1795770799", "created=10:1795770800", 1);
    assert_ne!(tampered, text);
    fixture.store.replace(&prepared.id, tampered);

    assert_eq!(
        fixture.restart(&prepared.id, "Go."),
        Err(SwitchError::CheckpointUnverified)
    );
}

#[test]
fn a_malformed_stored_text_is_malformed() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    fixture
        .store
        .replace(&prepared.id, "not a checkpoint".to_string());

    assert!(matches!(
        fixture.restart(&prepared.id, "Go."),
        Err(SwitchError::CheckpointMalformed(_))
    ));
}

#[test]
fn a_checkpoint_of_another_project_is_refused() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    let elsewhere = WorkspaceRoot::new(env!("CARGO_MANIFEST_DIR")).expect("valid workspace");
    assert_ne!(elsewhere, workspace());

    assert_eq!(
        fixture.restart_in(elsewhere, &prepared.id, "Go."),
        Err(SwitchError::ProjectMismatch)
    );
}

/// Two canonical roots whose names differ only in bytes that are not
/// UTF-8. `derive_project_identity` hashes a lossy rendering of the path,
/// so it gives both the same identity; the switch's own identity hashes
/// the path's bytes, so a checkpoint of one is refused in the other.
#[cfg(unix)]
#[test]
fn a_checkpoint_of_a_root_differing_only_in_non_utf8_bytes_is_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    use omnifrons_app::content_hasher::derive_project_identity;

    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let base = std::env::temp_dir().join(format!("omnifrons-switch-lossy-{}", std::process::id()));
    let _cleanup = RemoveOnDrop(base.clone());
    let make = |byte: u8| {
        let dir = base.join(OsStr::from_bytes(&[b'w', byte]));
        std::fs::create_dir_all(&dir).map(|()| dir)
    };
    let (Ok(first), Ok(second)) = (make(0xff), make(0xfe)) else {
        // A filesystem that refuses names that are not UTF-8 (APFS)
        // cannot hold the two roots, so the collision cannot arise on it.
        eprintln!("skipped: this filesystem refuses file names that are not UTF-8");
        return;
    };
    let first = WorkspaceRoot::new(first).expect("first root");
    let second = WorkspaceRoot::new(second).expect("second root");
    assert_ne!(first, second);
    assert_eq!(
        derive_project_identity(&FakeHasher, &first).0,
        derive_project_identity(&FakeHasher, &second).0,
        "the lossy identity collides on these two roots"
    );
    assert_ne!(switch_identity(&first), switch_identity(&second));

    // Two takes: the prepare's, and the restart in its own root. The
    // refused restart takes none.
    let fixture = Fixture::in_workspace(&first, unchanged(2));
    let prepared = fixture
        .try_prepare_in(first.clone(), stopped())
        .expect("prepare succeeds");
    assert_eq!(prepared.checkpoint.facts().project, switch_identity(&first));

    assert_eq!(
        fixture.restart_in(second, &prepared.id, "Go."),
        Err(SwitchError::ProjectMismatch)
    );
    assert!(
        fixture.restart_in(first, &prepared.id, "Go.").is_ok(),
        "its own root still restarts"
    );
}

#[test]
fn a_too_long_prompt_is_refused_and_a_shorter_one_then_succeeds() {
    let fixture = Fixture::new(unchanged(3));
    let prepared = fixture.prepare(stopped());
    let long = "x".repeat(AgentPrompt::MAX_BYTES - 16);

    assert_eq!(
        fixture.restart(&prepared.id, &long),
        Err(SwitchError::PromptTooLarge)
    );
    let plan = fixture
        .restart(&prepared.id, "Go.")
        .expect("restart succeeds");
    assert_eq!(plan.state(), &SwitchState::Ready);
}

#[test]
fn the_outcome_is_derived_from_the_plan_and_what_the_shell_did() {
    let fixture = Fixture::new(unchanged(7));
    let ports = fixture.ports();
    let ready = fixture.prepare(stopped());
    let unproven = fixture.prepare(not_seen_to_end());
    let failing = fixture.prepare(stopped());
    let cancelled = fixture.prepare(stopped());
    let ready_plan = fixture.restart(&ready.id, "Go.").expect("restart");
    let uncertain_plan = fixture.restart(&unproven.id, "Go.").expect("restart");
    let failing_plan = fixture.restart(&failing.id, "Go.").expect("restart");
    assert_eq!(ready_plan.state(), &SwitchState::Ready);
    assert_ne!(uncertain_plan.state(), &SwitchState::Ready);

    // `claimed` only for a ready plan whose spawn succeeded.
    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&ready_plan)),
        Ok(SwitchOutcome::Claimed)
    );
    // Started anyway after an uncertain plan: never `claimed`.
    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&uncertain_plan)),
        Ok(SwitchOutcome::Uncertain)
    );
    // A ready plan whose spawn failed.
    assert_eq!(
        record_outcome(&ports, RestartEnd::SpawnFailed(&failing_plan)),
        Ok(SwitchOutcome::Uncertain)
    );
    assert_eq!(
        record_outcome(&ports, RestartEnd::Cancelled(&cancelled.id)),
        Ok(SwitchOutcome::Aborted)
    );

    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![
            (ready.id, SwitchOutcome::Claimed),
            (unproven.id, SwitchOutcome::Uncertain),
            (failing.id, SwitchOutcome::Uncertain),
            (cancelled.id, SwitchOutcome::Aborted),
        ]
    );
    assert_eq!(
        [
            SwitchOutcome::Claimed,
            SwitchOutcome::Uncertain,
            SwitchOutcome::Aborted
        ]
        .map(SwitchOutcome::as_str),
        ["claimed", "uncertain", "aborted"]
    );
}

#[test]
fn the_same_outcome_again_is_acknowledged_and_the_first_is_kept() {
    let fixture = Fixture::new(unchanged(2));
    let ports = fixture.ports();
    let prepared = fixture.prepare(stopped());
    let plan = fixture.restart(&prepared.id, "Go.").expect("restart");
    assert_eq!(fixture.store.outcome(&prepared.id), Ok(None));

    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&plan)),
        Ok(SwitchOutcome::Claimed)
    );
    // A retry of the same report is a compatible retry: acknowledged.
    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&plan)),
        Ok(SwitchOutcome::Claimed)
    );

    assert_eq!(
        fixture.store.outcome(&prepared.id),
        Ok(Some(SwitchOutcome::Claimed))
    );
    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![(prepared.id, SwitchOutcome::Claimed)]
    );
}

#[test]
fn a_conflicting_outcome_is_refused_and_the_first_is_kept() {
    let fixture = Fixture::new(unchanged(2));
    let ports = fixture.ports();
    let prepared = fixture.prepare(stopped());
    let plan = fixture.restart(&prepared.id, "Go.").expect("restart");
    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&plan)),
        Ok(SwitchOutcome::Claimed)
    );

    // A cancel after the target started, or a failed spawn reported late,
    // cannot turn `claimed` into something else.
    assert_eq!(
        record_outcome(&ports, RestartEnd::Cancelled(&prepared.id)),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Claimed))
    );
    assert_eq!(
        record_outcome(&ports, RestartEnd::SpawnFailed(&plan)),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Claimed))
    );

    assert_eq!(
        fixture.store.outcome(&prepared.id),
        Ok(Some(SwitchOutcome::Claimed))
    );
    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![(prepared.id, SwitchOutcome::Claimed)]
    );
}

/// How a test brings a switch to its outcome.
#[derive(Debug, Clone, Copy)]
enum Conclusion {
    Spawn,
    FailSpawn,
    Cancel,
}

#[test]
fn a_concluded_checkpoint_is_not_restarted() {
    for (conclusion, outcome) in [
        (Conclusion::Spawn, SwitchOutcome::Claimed),
        (Conclusion::FailSpawn, SwitchOutcome::Uncertain),
        (Conclusion::Cancel, SwitchOutcome::Aborted),
    ] {
        // Two takes: the prepare's and the first restart's. A third take
        // would panic, so the refusal re-inventories nothing.
        let fixture = Fixture::new(unchanged(2));
        let prepared = fixture.prepare(stopped());
        let plan = fixture.restart(&prepared.id, "Go.").expect("restart");
        let end = match conclusion {
            Conclusion::Spawn => RestartEnd::Spawned(&plan),
            Conclusion::FailSpawn => RestartEnd::SpawnFailed(&plan),
            Conclusion::Cancel => RestartEnd::Cancelled(&prepared.id),
        };
        assert_eq!(record_outcome(&fixture.ports(), end), Ok(outcome));

        // No plan, so nothing the shell could spawn.
        assert_eq!(
            fixture.restart(&prepared.id, "Go again."),
            Err(SwitchError::CheckpointConcluded(outcome)),
            "{conclusion:?}"
        );
        assert_eq!(fixture.store.outcome(&prepared.id), Ok(Some(outcome)));
    }
}

/// #333: a restart that finds its switch concluded syncs the recorded
/// outcome again before it refuses, so an outcome whose directory sync
/// failed when it was recorded becomes durable on the next touch. While the
/// sync still fails the restart is refused all the same, as a store error,
/// and a working sync gives the usual `checkpoint-concluded`.
#[test]
fn a_restart_of_a_concluded_checkpoint_syncs_the_outcome_before_refusing() {
    let fixture = Fixture::new(unchanged(2));
    let prepared = fixture.prepare(stopped());
    let plan = fixture.restart(&prepared.id, "Go.").expect("restart");
    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Spawned(&plan)),
        Ok(SwitchOutcome::Claimed)
    );

    fixture.store.faults.borrow_mut().outcome_sync = true;
    assert_eq!(
        fixture.restart(&prepared.id, "Go again."),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable)),
        "refused, with the unsynced outcome reported"
    );
    assert_eq!(
        fixture.store.outcome(&prepared.id),
        Ok(Some(SwitchOutcome::Claimed)),
        "the outcome stays"
    );

    fixture.store.faults.borrow_mut().outcome_sync = false;
    assert_eq!(
        fixture.restart(&prepared.id, "Go again."),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Claimed)),
        "a working sync gives the first-wins refusal"
    );
}

#[test]
fn an_unknown_id_is_a_store_error() {
    let fixture = Fixture::new(Vec::new());
    let unknown = CheckpointId::new("checkpoint-9").expect("valid id");

    assert_eq!(
        fixture.restart(&unknown, "Go."),
        Err(SwitchError::Store(CheckpointStoreError::NotFound))
    );
    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Cancelled(&unknown)),
        Err(SwitchError::Store(CheckpointStoreError::NotFound))
    );
    assert_eq!(
        fixture.store.outcome(&unknown),
        Err(CheckpointStoreError::NotFound)
    );
    assert!(fixture.store.outcomes.borrow().is_empty());
}

#[test]
fn a_checkpoint_id_is_a_bounded_token() {
    assert_eq!(
        CheckpointId::new("checkpoint-1_A").map(|id| id.to_string()),
        Ok("checkpoint-1_A".to_string())
    );
    assert!(CheckpointId::new("a".repeat(CheckpointId::MAX_CHARS)).is_ok());
    assert_eq!(CheckpointId::new(""), Err(CheckpointIdError::Empty));
    assert_eq!(
        CheckpointId::new("a".repeat(CheckpointId::MAX_CHARS + 1)),
        Err(CheckpointIdError::TooLong)
    );
    assert_eq!(
        CheckpointId::new("../checkpoint"),
        Err(CheckpointIdError::InvalidCharacter)
    );
}

#[test]
fn a_secret_shaped_file_name_gets_an_opaque_name_and_still_compares() {
    // Under its own name the secret-shaped path sorts after `src/lib.rs`;
    // its opaque `redacted/<sha>` name sorts ahead of it, so the inventory
    // must be ordered again after the renaming.
    let named = || {
        Ok(inventory(
            &[("src/lib.rs", 1), ("z/sk-ant-abcdefgh1234.txt", 7)],
            true,
        ))
    };
    let fixture = Fixture::new(vec![named(), named()]);
    let prepared = fixture.prepare(stopped());
    let stored = fixture.store.texts.borrow()[0].clone();
    assert!(!stored.contains("sk-ant"), "{stored}");
    let opaque = format!(
        "redacted/{}",
        FakeHasher.sha256(b"z/sk-ant-abcdefgh1234.txt").to_hex()
    );
    let paths: Vec<&str> = prepared
        .checkpoint
        .facts()
        .inventory
        .entries()
        .iter()
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(paths, [opaque.as_str(), "src/lib.rs"]);
    let plan = fixture
        .restart(&prepared.id, "Carry on.")
        .expect("restart succeeds");
    assert_eq!(plan.consistency(), &Consistency::Consistent);
    assert_eq!(plan.state(), &SwitchState::Ready);
}

/// An incomplete inventory of `files` whose walk reported a gap of `kind`
/// at `path`.
fn with_gap(files: &[(&str, u8)], kind: InventoryGapKind, path: Option<&str>) -> Inventory {
    let complete = inventory(files, true);
    Inventory::incomplete(complete.entries().to_vec(), gap(kind, path)).expect("inventory")
}

fn gap(kind: InventoryGapKind, path: Option<&str>) -> InventoryGap {
    InventoryGap {
        kind,
        path: path.map(|text| RootRelativePath::new(text).expect("root-relative path")),
    }
}

#[test]
fn the_prepare_reports_the_inventory_gap_and_never_stores_it() {
    let files = [("src/lib.rs", 1)];
    let fixture = Fixture::new(vec![Ok(with_gap(
        &files,
        InventoryGapKind::DirectoryUnreadable,
        Some("src/locked"),
    ))]);
    let prepared = fixture.prepare(stopped());

    assert_eq!(
        prepared.inventory_gap,
        Some(gap(
            InventoryGapKind::DirectoryUnreadable,
            Some("src/locked")
        ))
    );
    assert_eq!(
        prepared.state(),
        CheckpointState::Uncertain(vec![Unproven::InventoryIncomplete])
    );
    let stored = fixture.store.texts.borrow()[0].clone();
    assert!(!stored.contains("src/locked"), "{stored}");
    assert!(stored.contains("inventory=6:capped\n"), "{stored}");
    assert_eq!(open(&stored, &FakeHasher), Ok(prepared.checkpoint.clone()));
    assert_eq!(
        prepared.checkpoint.facts().inventory,
        inventory(&files, false)
    );
    assert_eq!(prepared.checkpoint.facts().inventory.gap(), None);
}

#[test]
fn a_gap_without_a_path_is_reported_as_it_came() {
    let fixture = Fixture::new(vec![Ok(with_gap(
        &[("src/lib.rs", 1)],
        InventoryGapKind::EntryCapReached,
        None,
    ))]);
    let prepared = fixture.prepare(stopped());

    assert_eq!(
        prepared.inventory_gap,
        Some(gap(InventoryGapKind::EntryCapReached, None))
    );
}

#[test]
fn a_secret_shaped_gap_path_is_reported_by_its_opaque_name() {
    let secret = "z/sk-ant-abcdefgh1234.txt";
    let fixture = Fixture::new(vec![Ok(with_gap(
        &[("src/lib.rs", 1)],
        InventoryGapKind::EntryUnreadable,
        Some(secret),
    ))]);
    let prepared = fixture.prepare(stopped());

    let opaque = format!("redacted/{}", FakeHasher.sha256(secret.as_bytes()).to_hex());
    assert_eq!(
        prepared.inventory_gap,
        Some(gap(InventoryGapKind::EntryUnreadable, Some(&opaque))),
        "the name the checkpoint would give the entry, never the secret"
    );
    let stored = fixture.store.texts.borrow()[0].clone();
    assert!(!stored.contains("sk-ant"), "{stored}");
}

// -- The started mark (D1): an interruption after the spawn --

/// A switch whose shell marked it started, spawned the target and was
/// killed before it recorded any outcome.
struct Interrupted {
    fixture: Fixture,
    id: CheckpointId,
}

/// Prepare a switch, plan and mark its first restart, and stop there:
/// `takes` is the inventories the later restarts of the test may take.
fn interrupted_after_spawn(later_takes: usize) -> Interrupted {
    let fixture = Fixture::new(unchanged(2 + later_takes));
    let prepared = fixture.prepare(stopped());
    let first = fixture.restart(&prepared.id, "Go.").expect("first restart");
    assert_eq!(first.state(), &SwitchState::Ready);
    mark_started(&fixture.ports(), &first).expect("the shell marks the start");
    assert_eq!(fixture.store.outcome(&prepared.id), Ok(None));
    Interrupted {
        id: prepared.id,
        fixture,
    }
}

/// Test 1 of the VP-S17 switch row: a restart after a spawn with no
/// outcome plans `previously-started`, which is never `claimed`.
#[test]
fn a_restart_after_a_spawn_with_no_outcome_is_uncertain_and_never_claimed() {
    let Interrupted { fixture, id } = interrupted_after_spawn(1);
    let ports = fixture.ports();

    let retry = fixture
        .restart(&id, "Go again.")
        .expect("a retry is still planned, so the shell can ask for review");
    assert_eq!(
        retry.state(),
        &SwitchState::Uncertain(vec![SwitchReason::PreviouslyStarted])
    );
    assert_eq!(tokens(retry.state()), ["previously-started"]);
    assert_eq!(
        fixture.store.outcome(&id),
        Ok(None),
        "planning records nothing"
    );

    // Started anyway: the target spawns again, and the switch is `uncertain`.
    assert_eq!(
        record_outcome(&ports, RestartEnd::Spawned(&retry)),
        Ok(SwitchOutcome::Uncertain)
    );
    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![(id.clone(), SwitchOutcome::Uncertain)]
    );
    assert_eq!(
        fixture.restart(&id, "Once more."),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Uncertain)),
        "the outcome is terminal"
    );
}

/// The started mark is one more reason, listed after the others and once.
#[test]
fn previously_started_comes_after_the_other_reasons() {
    let Interrupted { fixture, id } = interrupted_after_spawn(0);
    fixture
        .inventory
        .0
        .borrow_mut()
        .push_back(Ok(inventory(&[("src/lib.rs", 2)], false)));

    let retry = fixture.restart(&id, "Go again.").expect("planned");

    assert_eq!(
        tokens(retry.state()),
        ["inventory-incomplete", "previously-started"]
    );
}

/// Test 2: a cancel after a spawn with no outcome is `uncertain`, not
/// `aborted`: the target may be running.
#[test]
fn a_cancel_after_a_spawn_with_no_outcome_is_uncertain_never_aborted() {
    let Interrupted { fixture, id } = interrupted_after_spawn(0);
    let ports = fixture.ports();

    assert_eq!(
        record_outcome(&ports, RestartEnd::Cancelled(&id)),
        Ok(SwitchOutcome::Uncertain)
    );
    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![(id.clone(), SwitchOutcome::Uncertain)]
    );
    assert_eq!(
        record_outcome(&ports, RestartEnd::Cancelled(&id)),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Uncertain)),
        "a retried cancel is told the switch already concluded, as for any outcome but `aborted`"
    );
    assert_eq!(
        fixture.restart(&id, "Go."),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Uncertain))
    );
}

/// A cancel of a marked switch that already concluded (a restart recorded
/// `uncertain`) is refused with the recorded outcome, as before the mark:
/// the mark makes only an unconcluded cancel `uncertain` (verifier B1).
#[test]
fn a_cancel_of_a_concluded_marked_switch_is_refused() {
    let Interrupted { fixture, id } = interrupted_after_spawn(0);
    fixture
        .store
        .record_outcome(&id, SwitchOutcome::Uncertain)
        .expect("the restart's outcome is recorded");

    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Cancelled(&id)),
        Err(SwitchError::CheckpointConcluded(SwitchOutcome::Uncertain))
    );
    assert_eq!(
        *fixture.store.outcomes.borrow(),
        vec![(id.clone(), SwitchOutcome::Uncertain)],
        "the recorded outcome stays"
    );
}

/// A cancel of a switch that was never marked is still `aborted`.
#[test]
fn a_cancel_of_a_switch_never_started_is_still_aborted() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());

    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Cancelled(&prepared.id)),
        Ok(SwitchOutcome::Aborted)
    );
    assert_eq!(fixture.store.is_started(&prepared.id), Ok(false));
}

/// A mark that cannot be made durable is an error and leaves no mark, so
/// the shell spawns nothing; the checkpoint stays plannable.
#[test]
fn a_mark_that_cannot_be_written_is_a_store_error_and_leaves_no_mark() {
    let fixture = Fixture::new(unchanged(3));
    let prepared = fixture.prepare(stopped());
    let plan = fixture.restart(&prepared.id, "Go.").expect("restart");
    fixture.store.faults.borrow_mut().mark = true;

    assert_eq!(
        mark_started(&fixture.ports(), &plan),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable))
    );
    assert!(fixture.store.started.borrow().is_empty());
    assert_eq!(fixture.store.outcome(&prepared.id), Ok(None));
    fixture.store.faults.borrow_mut().mark = false;
    let again = fixture.restart(&prepared.id, "Go.").expect("restart");
    assert_eq!(again.state(), &SwitchState::Ready);
}

/// A mark that cannot be read fails a restart and a cancel closed: neither
/// plans a spawn nor records an outcome it cannot justify.
#[test]
fn an_unreadable_mark_fails_a_restart_and_a_cancel_closed() {
    let Interrupted { fixture, id } = interrupted_after_spawn(1);
    fixture.store.faults.borrow_mut().started = true;

    assert_eq!(
        fixture.restart(&id, "Go."),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable))
    );
    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Cancelled(&id)),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable))
    );
    assert!(fixture.store.outcomes.borrow().is_empty());
}

// -- The pending list (#310): the checkpoints with no outcome yet --

/// The readable rows of `entries`, and nothing else.
fn readable(entries: &[PendingEntry]) -> Vec<&PendingSwitch> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            PendingEntry::Readable(row) => Some(row),
            PendingEntry::Unreadable { .. } => None,
        })
        .collect()
}

/// A prepared switch is listed with what the Switch section shows of it.
#[test]
fn a_prepared_switch_is_listed_with_its_facts() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());

    let entries = list_pending(&fixture.ports(), &workspace()).expect("list");

    assert_eq!(
        entries,
        vec![PendingEntry::Readable(PendingSwitch {
            id: prepared.id,
            created_unix_seconds: CREATED,
            outgoing: stopped().adapter,
            target: AdapterId::stream_json_cli(),
            state: SwitchState::Ready,
            started: false,
        })]
    );
}

/// A switch that concluded, whatever the outcome, is not pending.
#[test]
fn a_concluded_switch_is_not_listed() {
    let fixture = Fixture::new(unchanged(3));
    let ports = fixture.ports();
    let pending = fixture.prepare(stopped());
    let cancelled = fixture.prepare(stopped());
    record_outcome(&ports, RestartEnd::Cancelled(&cancelled.id)).expect("cancelled");
    let started = fixture.prepare(stopped());
    fixture.store.mark_started(&started.id).expect("mark");
    assert_eq!(
        record_outcome(&ports, RestartEnd::Cancelled(&started.id)),
        Ok(SwitchOutcome::Uncertain)
    );

    let entries = list_pending(&ports, &workspace()).expect("list");

    assert_eq!(
        readable(&entries)
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
        vec![pending.id]
    );
    assert_eq!(entries.len(), 1);
}

/// A switch whose restart marked the start and recorded nothing is listed
/// as the restart plans it: uncertain, `previously-started`, never claimed.
#[test]
fn a_started_switch_with_no_outcome_is_listed_as_previously_started() {
    let Interrupted { fixture, id } = interrupted_after_spawn(1);

    let entries = list_pending(&fixture.ports(), &workspace()).expect("list");

    let [row] = readable(&entries)[..] else {
        panic!("one readable row: {entries:?}");
    };
    assert_eq!(row.id, id);
    assert!(row.started);
    assert_eq!(
        row.state,
        SwitchState::Uncertain(vec![SwitchReason::PreviouslyStarted])
    );
    assert_eq!(
        Some(&row.state),
        fixture
            .restart(&id, "Go.")
            .ok()
            .as_ref()
            .map(RestartPlan::state),
        "the same state a restart plans"
    );
    assert!(
        fixture.store.outcomes.borrow().is_empty(),
        "nothing claimed"
    );
}

/// A checkpoint that could not prove everything is listed uncertain with
/// the checkpoint's own reasons.
#[test]
fn a_run_not_seen_to_end_is_listed_uncertain_with_its_reasons() {
    let fixture = Fixture::new(unchanged(1));
    fixture.prepare(not_seen_to_end());

    let entries = list_pending(&fixture.ports(), &workspace()).expect("list");

    let [row] = readable(&entries)[..] else {
        panic!("one readable row: {entries:?}");
    };
    assert!(matches!(&row.state, SwitchState::Uncertain(reasons) if !reasons.is_empty()));
    assert!(!row.started);
}

/// The listing is of the active project: a checkpoint of another one is
/// skipped, as `restart` refuses it with `project-mismatch`.
#[test]
fn a_checkpoint_of_another_project_is_not_listed() {
    let elsewhere = WorkspaceRoot::new(env!("CARGO_MANIFEST_DIR")).expect("valid workspace");
    assert_ne!(elsewhere, workspace());
    let fixture = Fixture::in_workspace(&elsewhere, unchanged(1));
    let prepared = fixture
        .try_prepare_in(elsewhere.clone(), stopped())
        .expect("prepare there");

    assert_eq!(list_pending(&fixture.ports(), &workspace()), Ok(Vec::new()));
    assert_eq!(
        readable(&list_pending(&fixture.ports(), &elsewhere).expect("list"))
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
        vec![prepared.id]
    );
}

/// A checkpoint that cannot be opened is listed with why, whatever the
/// workspace, and never fails the listing or hides the readable ones.
#[test]
fn an_unreadable_checkpoint_is_listed_with_its_error_and_the_rest_still_are() {
    let fixture = Fixture::new(unchanged(3));
    let tampered = fixture.prepare(stopped());
    let malformed = fixture.prepare(stopped());
    let good = fixture.prepare(stopped());
    let text = fixture.store.load(&tampered.id).expect("saved");
    fixture.store.replace(
        &tampered.id,
        text.replacen("created=10:1795770799", "created=10:1795770800", 1),
    );
    fixture
        .store
        .replace(&malformed.id, "not a checkpoint".to_string());
    let elsewhere = WorkspaceRoot::new(env!("CARGO_MANIFEST_DIR")).expect("valid workspace");

    for root in [workspace(), elsewhere] {
        let entries = list_pending(&fixture.ports(), &root).expect("list");
        let ids: Vec<&CheckpointId> = entries
            .iter()
            .map(|entry| match entry {
                PendingEntry::Readable(row) => &row.id,
                PendingEntry::Unreadable { id, .. } => id,
            })
            .collect();
        assert_eq!(
            ids.len(),
            if readable(&entries).is_empty() { 2 } else { 3 },
            "{entries:?}"
        );
        assert!(entries.contains(&PendingEntry::Unreadable {
            id: tampered.id.clone(),
            error: SwitchError::CheckpointUnverified,
            cancellable: true,
        }));
        assert!(entries.iter().any(|entry| matches!(
            entry,
            PendingEntry::Unreadable { id, error: SwitchError::CheckpointMalformed(_), cancellable: true }
                if *id == malformed.id
        )));
        assert_eq!(
            readable(&entries).iter().any(|row| row.id == good.id),
            root == workspace(),
            "the readable one is listed only for its own project"
        );
    }
}

/// A mark that cannot be read leaves the switch unreadable, not hidden:
/// the user can still cancel it, which fails closed.
#[test]
fn a_switch_whose_store_cannot_be_read_is_listed_unreadable() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    fixture.store.faults.borrow_mut().started = true;

    assert_eq!(
        list_pending(&fixture.ports(), &workspace()),
        Ok(vec![PendingEntry::Unreadable {
            id: prepared.id,
            error: SwitchError::Store(CheckpointStoreError::Unavailable),
            cancellable: false,
        }])
    );
}

/// An outcome that cannot be read may hide a concluded switch, so the
/// switch is neither hidden nor offered to restart: it is an unreadable
/// row with the error a restart of it answers.
#[test]
fn an_unreadable_outcome_is_listed_unreadable_as_a_restart_answers() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    fixture.store.faults.borrow_mut().outcome = true;

    assert_eq!(
        list_pending(&fixture.ports(), &workspace()),
        Ok(vec![PendingEntry::Unreadable {
            id: prepared.id.clone(),
            error: SwitchError::Store(CheckpointStoreError::Unavailable),
            cancellable: false,
        }])
    );
    assert_eq!(
        fixture.restart(&prepared.id, "go on").map(|_| ()),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable))
    );
}

/// A text that cannot be loaded (invalid UTF-8, over the size bound, a file
/// that cannot be opened) answers `Unavailable` as an unreadable outcome or
/// mark does, but a cancel reads only the outcome and the mark, so it can
/// still conclude the switch: the row is cancellable, and the cancel records
/// `aborted`. An outcome or a mark that cannot be read is not (#319).
#[test]
fn a_text_that_cannot_be_loaded_is_listed_cancellable_and_a_cancel_concludes_it() {
    let fixture = Fixture::new(unchanged(1));
    let prepared = fixture.prepare(stopped());
    fixture.store.faults.borrow_mut().text = true;

    assert_eq!(
        list_pending(&fixture.ports(), &workspace()),
        Ok(vec![PendingEntry::Unreadable {
            id: prepared.id.clone(),
            error: SwitchError::Store(CheckpointStoreError::Unavailable),
            cancellable: true,
        }])
    );
    assert_eq!(
        record_outcome(&fixture.ports(), RestartEnd::Cancelled(&prepared.id)),
        Ok(SwitchOutcome::Aborted),
        "the cancel never reads the text"
    );
}

/// Only the enumeration itself failing fails the listing.
#[test]
fn a_store_that_cannot_enumerate_fails_the_listing() {
    let fixture = Fixture::new(unchanged(1));
    fixture.prepare(stopped());
    fixture.store.faults.borrow_mut().list = true;

    assert_eq!(
        list_pending(&fixture.ports(), &workspace()),
        Err(SwitchError::Store(CheckpointStoreError::Unavailable))
    );
}

/// Rows come in the order the store lists them: newest first.
#[test]
fn the_rows_keep_the_stores_newest_first_order() {
    let fixture = Fixture::new(unchanged(3));
    let first = fixture.prepare(stopped());
    let second = fixture.prepare(stopped());
    let third = fixture.prepare(stopped());

    let entries = list_pending(&fixture.ports(), &workspace()).expect("list");

    assert_eq!(
        readable(&entries)
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
        vec![third.id, second.id, first.id]
    );
}

/// A listing reads the checkpoints and nothing else: it takes no
/// inventory (the script keeps the one take the restart below needs), and it
/// records no outcome and no mark.
#[test]
fn listing_is_read_only() {
    let fixture = Fixture::new(unchanged(3));
    let first = fixture.prepare(stopped());
    fixture.prepare(stopped());
    let texts = fixture.store.texts.borrow().clone();

    list_pending(&fixture.ports(), &workspace()).expect("list");
    list_pending(&fixture.ports(), &workspace()).expect("list again");

    assert_eq!(*fixture.store.texts.borrow(), texts);
    assert!(fixture.store.outcomes.borrow().is_empty());
    assert!(fixture.store.started.borrow().is_empty());
    assert_eq!(
        fixture.inventory.0.borrow().len(),
        1,
        "the listing took none"
    );
    // A listed switch restarts as it did before the listing existed.
    assert_eq!(
        fixture
            .restart(&first.id, "Go.")
            .map(|plan| plan.state().clone()),
        Ok(SwitchState::Ready)
    );
}
