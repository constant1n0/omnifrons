//! S3, S2: resume a claimed handoff. The claim starts nothing; the resume
//! prepare re-validates the handoff from the kept received ref, refuses
//! what cannot be resumed with a fixed reason, renders the startup brief
//! from the vector, and the plan is uncertain when the claimed worktree
//! moved or changed. The outcome is recorded like the switch's.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::contract::definition::{InMemoryDefinitionTree, TreeSnapshotBuilder};
use omnifrons_app::contract::publication::FakeHasher;
use omnifrons_app::definition::DefinitionPorts;
use omnifrons_app::handoff::git_port::StatusFacts;
use omnifrons_app::handoff::record::{ReceivedRecord, ReleasedMark, ResumeMark, ResumeRelease};
use omnifrons_app::handoff::store::Role;
use omnifrons_app::handoff::{
    ClaimRequest, ClaimedItem, HandoffError, HandoffStore, HarnessRun, InvalidHandoff, PlanRequest,
    ResumeEnd, ResumeRefusal, ResumeRequest, ResumeState, UnreadableReason, approve_with_task,
    claim, confirm_public_remote, discard_unreadable, inspect_release, list_claimed, plan_resume,
    prepare, prepare_resume, publish, receive_preview, record_resume, release_resume,
};
use omnifrons_app::handoff::{abandon_resume, begin_resume};
use omnifrons_app::switch::SwitchOutcome;
use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::definition::{FileShape, IdentityFile, IdentityKind};
use omnifrons_domain::handoff::ids::{HandoffId, ManagedRef};
use omnifrons_domain::handoff::manifest::ChangeKind;
use omnifrons_domain::outbox::RunId;
use omnifrons_domain::scope::ProcessTerminalState;
use omnifrons_domain::switch_brief::WorktreeCondition;

use crate::support::{
    Device, FakeGit, Node, World, absolute, agent, consent, oid, path, request, sent,
};

/// A directory under the system temporary directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("omnifrons-resume-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A sender with a published handoff carrying a vector, a receiving clone
/// that previewed and claimed it into a real directory.
struct Pair {
    sender: Device,
    receiver: Device,
    id: HandoffId,
    worktree: PathBuf,
    scratch: Scratch,
}

impl Pair {
    fn new(task: Option<&str>) -> Self {
        Self::build(task, false, true)
    }

    fn build(task: Option<&str>, old: bool, claimed: bool) -> Self {
        let world = World::new();
        let git = FakeGit::new(&world, &absolute("/work/sender"), &[("a.txt", b"a\n")]);
        let receiver = Device::new(FakeGit::clone_of(&git, &absolute("/work/receiver")));
        let sender = Device::new(git);
        sender.git.write("a.txt", b"changed\n");
        let harness = HarnessRun {
            run: Some(RunId::new("run-1").expect("run id")),
            terminal: Some(ProcessTerminalState::Exited { code: Some(0) }),
            adapter: None,
        };
        let mut prepared = request(&sender, &[]);
        prepared.harness = harness.clone();
        let id = prepare(&sender.ports(), prepared)
            .expect("prepare")
            .preview
            .handoff()
            .clone();
        approve_with_task(&sender.ports(), sender.repo(), &id, task, &harness).expect("approve");
        consent(&sender);
        confirm_public_remote(&sender.ports(), &id).expect("confirm");
        if old {
            let mut record = sent(&sender, &id);
            record.runtime = None;
            record.task = None;
            sender
                .store
                .save(Role::Sender, &id, &record.encode())
                .expect("save the old record");
        }
        publish(&sender.ports(), sender.repo(), &id).expect("publish");
        consent(&receiver);
        let scratch = Scratch::new();
        let worktree = scratch.0.join("claimed");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let pair = Self {
            sender,
            receiver,
            id,
            worktree,
            scratch,
        };
        receive_preview(
            &pair.receiver.ports(),
            pair.receiver.repo(),
            &pair.managed(),
        )
        .expect("preview");
        if claimed {
            claim(
                &pair.receiver.ports(),
                ClaimRequest {
                    repo: pair.receiver.repo().to_owned(),
                    managed_ref: pair.managed(),
                    worktree: Some(pair.worktree.clone()),
                },
            )
            .expect("claim");
        }
        pair
    }

    fn managed(&self) -> ManagedRef {
        ManagedRef::new(agent(), self.id.clone())
    }

    fn received_ref(&self) -> String {
        format!("refs/omnifrons/received/{}/{}", agent(), self.id)
    }

    fn record(&self) -> ReceivedRecord {
        let text = self
            .receiver
            .store
            .load(Role::Receiver, &self.id)
            .expect("record");
        ReceivedRecord::decode(&text).expect("decode")
    }

    fn definition_tree(&self) -> InMemoryDefinitionTree {
        let root = WorkspaceRoot::new(&self.worktree).expect("worktree root");
        let agents = IdentityFile {
            kind: IdentityKind::Agents,
            bytes: b"# Sample\n".to_vec(),
            shape: FileShape::Regular,
        };
        let snapshot = TreeSnapshotBuilder::new()
            .directory(".", vec![agents], Vec::new(), Vec::new())
            .build();
        InMemoryDefinitionTree::new().with_snapshot(&root, snapshot)
    }

    fn prepare(&self) -> Result<omnifrons_app::handoff::ResumePreview, HandoffError> {
        let tree = self.definition_tree();
        let definition = DefinitionPorts {
            tree: &tree,
            hasher: &FakeHasher,
        };
        prepare_resume(
            &self.receiver.ports(),
            &definition,
            &ResumeRequest {
                repo: self.receiver.repo(),
                managed_ref: &self.managed(),
                target: &AdapterId::claude_code(),
                chosen_host: None,
            },
        )
    }

    fn plan(&self, prompt: &str) -> Result<omnifrons_app::handoff::ResumePlan, HandoffError> {
        plan_resume(
            &self.receiver.ports(),
            &PlanRequest {
                repo: self.receiver.repo(),
                managed_ref: &self.managed(),
                target: AdapterId::claude_code(),
                prompt: AgentPrompt::new(prompt).expect("prompt"),
            },
        )
    }

    fn change_worktree(&self) {
        let mut status = StatusFacts::default();
        status.tracked.push((path("a.txt"), ChangeKind::Modified));
        self.receiver
            .git
            .worktree_status
            .borrow_mut()
            .insert(self.worktree.clone(), status);
    }
}

fn refusal(error: HandoffError) -> ResumeRefusal {
    match error {
        HandoffError::Resume(refusal) => refusal,
        other => panic!("expected a resume refusal, got {other:?}"),
    }
}

#[test]
fn a_claim_starts_nothing_and_records_no_resume() {
    let pair = Pair::new(Some("fix the parser"));
    assert_eq!(pair.record().resume, None);
    assert!(
        pair.receiver
            .git
            .worktrees
            .borrow()
            .contains_key(&pair.worktree)
    );
    assert!(!pair.receiver.store.records.borrow().is_empty());
    let _ = &pair.scratch;
}

#[test]
fn prepare_refuses_a_1_0_handoff_an_unclaimed_one_and_a_missing_worktree() {
    let old = Pair::build(Some("fix src/lib.rs"), true, true);
    assert_eq!(refusal(old.prepare().unwrap_err()), ResumeRefusal::NoVector);
    assert_eq!(
        refusal(old.plan("go").unwrap_err()),
        ResumeRefusal::NoVector
    );

    let unclaimed = Pair::build(None, false, false);
    assert_eq!(
        refusal(unclaimed.prepare().unwrap_err()),
        ResumeRefusal::NotClaimed
    );

    let missing = Pair::new(None);
    missing.receiver.git.worktrees.borrow_mut().clear();
    assert_eq!(
        refusal(missing.prepare().unwrap_err()),
        ResumeRefusal::WorktreeMissing
    );
}

#[test]
fn prepare_revalidates_from_the_received_ref_so_a_tampered_ref_is_refused() {
    let moved = Pair::new(None);
    moved
        .receiver
        .git
        .refs
        .borrow_mut()
        .insert(moved.received_ref(), oid("commit", b"forged"));
    for error in [moved.prepare().unwrap_err(), moved.plan("go").unwrap_err()] {
        assert_eq!(error, HandoffError::Invalid(InvalidHandoff::RefMoved));
    }

    let gone = Pair::new(None);
    gone.receiver
        .git
        .refs
        .borrow_mut()
        .remove(&gone.received_ref());
    assert_eq!(
        gone.prepare().unwrap_err(),
        HandoffError::Invalid(InvalidHandoff::RefMoved)
    );
}

#[test]
fn the_preview_renders_the_brief_from_the_vector_with_no_raw_path() {
    let pair = Pair::new(Some("fix the parser"));
    let preview = pair.prepare().expect("prepare");
    assert_eq!(preview.handoff, pair.id);
    assert_eq!(preview.condition, WorktreeCondition::Unchanged);
    assert_eq!(preview.worktree, pair.worktree);
    let brief = &preview.brief;
    assert!(
        brief.contains(&format!("resumed from handoff {}", pair.id)),
        "{brief}"
    );
    assert!(brief.contains("source adapter agent-1"), "{brief}");
    assert!(brief.contains("its last run exited with code 0"), "{brief}");
    assert!(brief.contains("> fix the parser"), "{brief}");
    assert!(
        brief.contains("the memory did not travel: uncertain (no-sync-profile)"),
        "{brief}"
    );
    assert!(!brief.contains("/work/"), "{brief}");
    assert!(
        !brief.contains(&pair.scratch.0.to_string_lossy().into_owned()),
        "{brief}"
    );
}

#[test]
fn the_plan_is_ready_unchanged_and_uncertain_when_the_worktree_changed_or_moved() {
    let pair = Pair::new(Some("fix the parser"));
    let ready = pair.plan("Continue with the tests.").expect("plan");
    assert_eq!(ready.state(), &ResumeState::Ready);
    assert_eq!(
        ready.prompt().as_str(),
        format!("{}\nContinue with the tests.", ready.brief())
    );
    assert_eq!(ready.target(), &AdapterId::claude_code());

    pair.change_worktree();
    let changed = pair.plan("go").expect("plan");
    assert_eq!(
        changed.state(),
        &ResumeState::Uncertain("workspace-changed")
    );
    assert!(changed.brief().contains("Resume state: uncertain"));

    pair.receiver
        .git
        .worktrees
        .borrow_mut()
        .insert(pair.worktree.clone(), oid("commit", b"elsewhere"));
    let moved = pair.plan("go").expect("plan");
    assert_eq!(moved.state(), &ResumeState::Uncertain("worktree-moved"));
}

#[test]
fn the_outcome_is_recorded_like_the_switchs_and_is_terminal() {
    // A ready plan that spawned is claimed; the record keeps it.
    let pair = Pair::new(None);
    let plan = pair.plan("go").expect("plan");
    assert_eq!(
        record_resume(
            &pair.receiver.ports(),
            &pair.managed(),
            ResumeEnd::Spawned(&plan)
        ),
        Ok(SwitchOutcome::Claimed)
    );
    assert_eq!(
        pair.record().resume,
        Some(ResumeMark::Outcome(SwitchOutcome::Claimed))
    );
    // The same outcome again is acknowledged; another one is refused.
    assert_eq!(
        record_resume(
            &pair.receiver.ports(),
            &pair.managed(),
            ResumeEnd::Spawned(&plan)
        ),
        Ok(SwitchOutcome::Claimed)
    );
    assert_eq!(
        record_resume(
            &pair.receiver.ports(),
            &pair.managed(),
            ResumeEnd::Cancelled(&pair.id)
        ),
        Err(HandoffError::Resume(ResumeRefusal::Concluded(
            SwitchOutcome::Claimed
        )))
    );
    // A concluded resume plans nothing a shell could spawn again.
    assert_eq!(
        refusal(pair.plan("again").unwrap_err()),
        ResumeRefusal::Concluded(SwitchOutcome::Claimed)
    );
    assert_eq!(
        refusal(pair.prepare().unwrap_err()),
        ResumeRefusal::Concluded(SwitchOutcome::Claimed)
    );

    // An uncertain plan that spawned, and a spawn that failed, are uncertain.
    let uncertain = Pair::new(None);
    uncertain.change_worktree();
    let plan = uncertain.plan("go").expect("plan");
    assert_eq!(
        record_resume(
            &uncertain.receiver.ports(),
            &uncertain.managed(),
            ResumeEnd::Spawned(&plan)
        ),
        Ok(SwitchOutcome::Uncertain)
    );
    let failed = Pair::new(None);
    let plan = failed.plan("go").expect("plan");
    assert_eq!(
        record_resume(
            &failed.receiver.ports(),
            &failed.managed(),
            ResumeEnd::SpawnFailed(&plan)
        ),
        Ok(SwitchOutcome::Uncertain)
    );

    // A cancel before any spawn is aborted.
    let cancelled = Pair::new(None);
    assert_eq!(
        record_resume(
            &cancelled.receiver.ports(),
            &cancelled.managed(),
            ResumeEnd::Cancelled(&cancelled.id)
        ),
        Ok(SwitchOutcome::Aborted)
    );
    assert_eq!(
        cancelled.record().resume,
        Some(ResumeMark::Outcome(SwitchOutcome::Aborted))
    );
}

#[test]
fn a_record_from_before_decodes_with_no_resume_and_encodes_none() {
    let pair = Pair::new(None);
    let text = pair.record().encode().expect("encode");
    assert!(!text.contains("\nresume="), "{text}");
    assert_eq!(ReceivedRecord::decode(&text).expect("decode").resume, None);
}

fn concluded(error: HandoffError) -> SwitchOutcome {
    match refusal(error) {
        ResumeRefusal::Concluded(outcome) => outcome,
        other => panic!("expected a concluded resume, got {other:?}"),
    }
}

#[test]
fn a_write_ahead_marker_refuses_a_second_resume_until_it_is_cleared() {
    let pair = Pair::new(Some("fix the parser"));
    let plan = pair.plan("go").expect("plan");

    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin");

    assert_eq!(pair.record().resume, Some(ResumeMark::Starting));
    // The marker reads as an uncertain resume: prepare, plan, a second
    // begin and a cancel are all refused with it.
    assert_eq!(
        concluded(pair.prepare().unwrap_err()),
        SwitchOutcome::Uncertain
    );
    assert_eq!(
        concluded(pair.plan("again").unwrap_err()),
        SwitchOutcome::Uncertain
    );
    assert_eq!(
        concluded(begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).unwrap_err()),
        SwitchOutcome::Uncertain
    );
    assert_eq!(
        concluded(
            record_resume(
                &pair.receiver.ports(),
                &pair.managed(),
                ResumeEnd::Cancelled(&pair.id)
            )
            .unwrap_err()
        ),
        SwitchOutcome::Uncertain
    );
    // The spawn's outcome then replaces the marker.
    assert_eq!(
        record_resume(
            &pair.receiver.ports(),
            &pair.managed(),
            ResumeEnd::Spawned(&plan)
        ),
        Ok(SwitchOutcome::Claimed)
    );
    assert_eq!(
        pair.record().resume,
        Some(ResumeMark::Outcome(SwitchOutcome::Claimed))
    );
}

#[test]
fn a_failure_before_any_process_clears_the_marker_and_records_no_outcome() {
    let pair = Pair::new(None);
    let plan = pair.plan("go").expect("plan");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin");

    abandon_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("abandon");

    assert_eq!(pair.record().resume, None);
    // Nothing was concluded: prepare and plan work, and so does a retry.
    pair.prepare().expect("prepare again");
    let again = pair.plan("go again").expect("plan again");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &again).expect("begin again");
    // Clearing a cleared marker is acknowledged; a recorded outcome stays.
    abandon_resume(&pair.receiver.ports(), &pair.managed(), &again).expect("abandon");
    abandon_resume(&pair.receiver.ports(), &pair.managed(), &again).expect("abandon twice");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &again).expect("begin");
    record_resume(
        &pair.receiver.ports(),
        &pair.managed(),
        ResumeEnd::Spawned(&again),
    )
    .expect("record");
    assert_eq!(
        concluded(abandon_resume(&pair.receiver.ports(), &pair.managed(), &again).unwrap_err()),
        SwitchOutcome::Claimed
    );
}

#[test]
fn a_record_write_lost_after_the_spawn_leaves_the_handoff_refused_for_a_second_resume() {
    let pair = Pair::new(None);
    let plan = pair.plan("go").expect("plan");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin");
    // The spawn succeeded; the next write, the outcome's, is lost.
    let saves = pair.receiver.store.saves.get();
    pair.receiver.store.fail_save_at.set(Some(saves + 1));

    let lost = record_resume(
        &pair.receiver.ports(),
        &pair.managed(),
        ResumeEnd::Spawned(&plan),
    );

    assert!(matches!(lost, Err(HandoffError::Store(_))), "{lost:?}");
    assert_eq!(pair.record().resume, Some(ResumeMark::Starting));
    assert_eq!(
        concluded(pair.plan("again").unwrap_err()),
        SwitchOutcome::Uncertain
    );
    assert_eq!(
        concluded(pair.prepare().unwrap_err()),
        SwitchOutcome::Uncertain
    );
}

#[test]
fn a_clear_that_fails_leaves_the_marker_and_the_handoff_reads_uncertain() {
    let pair = Pair::new(None);
    let plan = pair.plan("go").expect("plan");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin");
    let saves = pair.receiver.store.saves.get();
    pair.receiver.store.fail_save_at.set(Some(saves + 1));

    let lost = abandon_resume(&pair.receiver.ports(), &pair.managed(), &plan);

    assert!(matches!(lost, Err(HandoffError::Store(_))), "{lost:?}");
    assert_eq!(pair.record().resume, Some(ResumeMark::Starting));
    assert_eq!(
        concluded(pair.plan("again").unwrap_err()),
        SwitchOutcome::Uncertain
    );
}

#[test]
fn begin_abandon_and_record_check_the_agent_of_the_ref_as_the_loader_does() {
    let pair = Pair::new(None);
    let plan = pair.plan("go").expect("plan");
    let other = ManagedRef::new(
        omnifrons_domain::handoff::ids::LogicalAgentId::new("other-agent").expect("agent"),
        pair.id.clone(),
    );
    let ports = pair.receiver.ports();

    assert_eq!(
        begin_resume(&ports, &other, &plan),
        Err(HandoffError::NotPreviewed)
    );
    assert_eq!(
        abandon_resume(&ports, &other, &plan),
        Err(HandoffError::NotPreviewed)
    );
    for end in [
        ResumeEnd::Spawned(&plan),
        ResumeEnd::SpawnFailed(&plan),
        ResumeEnd::Cancelled(&pair.id),
    ] {
        assert_eq!(
            record_resume(&ports, &other, end),
            Err(HandoffError::NotPreviewed)
        );
    }
    assert_eq!(pair.record().resume, None, "nothing was recorded");
}

#[test]
fn the_starting_token_round_trips_and_an_unknown_one_is_refused() {
    let pair = Pair::new(None);
    let mut record = pair.record();
    record.resume = Some(ResumeMark::Starting);
    let text = record.encode().expect("encode");
    assert!(text.contains("resume=8:starting\n"), "{text}");
    assert_eq!(ReceivedRecord::decode(&text), Ok(record));
    assert!(ReceivedRecord::decode(&text.replace("starting", "started!")).is_err());
}

#[test]
fn the_receiver_lists_its_claimed_handoffs_with_their_resume_marks() {
    let pair = Pair::new(None);
    let ports = pair.receiver.ports();
    let listed = ready(list_claimed(&ports, pair.receiver.repo()).expect("list"));
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].handoff, pair.id);
    assert_eq!(listed[0].agent, agent());
    assert_eq!(listed[0].worktree, pair.worktree);
    assert!(listed[0].worktree_present);
    assert_eq!(listed[0].resume, None);
    assert_eq!(listed[0].created_unix_seconds, pair.id.unix_seconds());

    let plan = pair.plan("go").expect("plan");
    begin_resume(&ports, &pair.managed(), &plan).expect("begin");
    let listed = ready(list_claimed(&ports, pair.receiver.repo()).expect("list"));
    assert_eq!(listed[0].resume, Some(ResumeMark::Starting));
    record_resume(&ports, &pair.managed(), ResumeEnd::SpawnFailed(&plan)).expect("record");
    let listed = ready(list_claimed(&ports, pair.receiver.repo()).expect("list"));
    assert_eq!(
        listed[0].resume,
        Some(ResumeMark::Outcome(SwitchOutcome::Uncertain))
    );
}

#[test]
fn an_unclaimed_handoff_is_not_listed() {
    let previewed = Pair::build(None, false, false);
    let listed = list_claimed(&previewed.receiver.ports(), previewed.receiver.repo());
    assert_eq!(listed, Ok(Vec::new()));
}

#[test]
fn a_sent_handoff_is_not_listed_as_claimed() {
    let pair = Pair::new(None);
    let sent = pair.sender.store.list(Role::Sender).expect("sent records");
    assert_eq!(
        sent,
        vec![pair.id.clone()],
        "the sender holds a sent record"
    );
    let listed = list_claimed(&pair.sender.ports(), pair.sender.repo());
    assert_eq!(listed, Ok(Vec::new()));
}

#[test]
fn a_claimed_handoff_whose_worktree_is_gone_is_flagged_not_present() {
    let pair = Pair::new(None);
    pair.receiver.git.worktrees.borrow_mut().clear();
    let listed = ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list"));
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].worktree_present);
    assert_eq!(listed[0].worktree, pair.worktree);
}

#[test]
fn a_claimed_row_says_whether_its_commit_carries_a_resume_vector() {
    let with_vector = Pair::new(None);
    let listed = ready(
        list_claimed(&with_vector.receiver.ports(), with_vector.receiver.repo()).expect("list"),
    );
    assert_eq!(listed[0].carries_vector, Some(true));

    let old = Pair::build(None, true, true);
    let before = old.record();
    let listed = ready(list_claimed(&old.receiver.ports(), old.receiver.repo()).expect("list"));
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].handoff, old.id);
    assert_eq!(listed[0].carries_vector, Some(false));
    assert_eq!(old.record(), before, "listing writes no record");
}

#[test]
fn a_claimed_row_whose_commit_cannot_be_read_still_lists_with_an_unknown_vector() {
    let pair = Pair::new(None);
    let commit = pair.record().commit;
    pair.receiver.git.world.commits.borrow_mut().remove(&commit);
    let listed = ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list"));
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].handoff, pair.id);
    assert_eq!(listed[0].carries_vector, None);
}

/// Leaves the resume `uncertain` the way a failed spawn does.
fn make_uncertain(pair: &Pair) {
    let plan = pair.plan("go").expect("plan");
    record_resume(
        &pair.receiver.ports(),
        &pair.managed(),
        ResumeEnd::SpawnFailed(&plan),
    )
    .expect("record");
}

/// Leaves the `starting` marker of a start whose outcome was lost.
fn make_starting(pair: &Pair) {
    let plan = pair.plan("go").expect("plan");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin");
}

fn release(pair: &Pair) -> Result<ResumeRelease, HandoffError> {
    let view = inspect_release(&pair.receiver.ports(), &pair.managed())?;
    release_resume(&pair.receiver.ports(), &pair.managed(), &view.state)
}

/// The listing's readable entries; any unreadable one fails the test.
fn ready(items: Vec<ClaimedItem>) -> Vec<omnifrons_app::handoff::ClaimedSummary> {
    items
        .into_iter()
        .map(|item| match item {
            ClaimedItem::Ready(summary) => summary,
            ClaimedItem::Unreadable(entry) => panic!("unexpected unreadable entry {entry:?}"),
        })
        .collect()
}

#[test]
fn the_release_preview_shows_the_head_the_changes_and_the_mark_and_writes_nothing() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    let before = pair.record();
    let view = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    assert_eq!(view.handoff, pair.id);
    assert_eq!(view.worktree, pair.worktree);
    assert_eq!(view.head, pair.record().commit);
    assert!(!view.changed);
    assert_eq!(view.mark, ReleasedMark::Uncertain);
    assert_eq!(view.releases, 0);
    assert_eq!(pair.record(), before, "a preview writes nothing");

    pair.change_worktree();
    let view = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    assert!(view.changed);

    let starting = Pair::new(None);
    make_starting(&starting);
    let view = inspect_release(&starting.receiver.ports(), &starting.managed()).expect("inspect");
    assert_eq!(view.mark, ReleasedMark::Starting);
}

#[test]
fn only_an_uncertain_or_starting_resume_can_be_released() {
    let none = Pair::new(None);
    let claimed = Pair::new(None);
    let plan = claimed.plan("go").expect("plan");
    record_resume(
        &claimed.receiver.ports(),
        &claimed.managed(),
        ResumeEnd::Spawned(&plan),
    )
    .expect("record");
    let aborted = Pair::new(None);
    record_resume(
        &aborted.receiver.ports(),
        &aborted.managed(),
        ResumeEnd::Cancelled(&aborted.id),
    )
    .expect("record");
    for pair in [&none, &claimed, &aborted] {
        let before = pair.record();
        assert_eq!(
            refusal(inspect_release(&pair.receiver.ports(), &pair.managed()).unwrap_err()),
            ResumeRefusal::NotReleasable
        );
        assert_eq!(
            refusal(release(pair).unwrap_err()),
            ResumeRefusal::NotReleasable
        );
        assert_eq!(pair.record(), before, "a refused release writes nothing");
    }
    let unclaimed = Pair::build(None, false, false);
    assert_eq!(
        refusal(release(&unclaimed).unwrap_err()),
        ResumeRefusal::NotClaimed
    );
    let gone = Pair::new(None);
    make_uncertain(&gone);
    gone.receiver.git.worktrees.borrow_mut().clear();
    assert_eq!(
        refusal(release(&gone).unwrap_err()),
        ResumeRefusal::WorktreeMissing
    );
}

#[test]
fn a_release_checks_the_agent_of_the_ref_like_the_other_steps() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    let other = ManagedRef::new(
        omnifrons_domain::handoff::ids::LogicalAgentId::new("other-agent").expect("agent"),
        pair.id.clone(),
    );
    let ports = pair.receiver.ports();
    assert_eq!(
        inspect_release(&ports, &other).unwrap_err(),
        HandoffError::NotPreviewed
    );
    assert_eq!(
        release_resume(
            &ports,
            &other,
            &inspect_release(&ports, &pair.managed())
                .expect("inspect")
                .state
        )
        .unwrap_err(),
        HandoffError::NotPreviewed
    );
}

#[test]
fn a_release_keeps_the_previous_mark_and_count_and_opens_the_resume_again() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    assert_eq!(
        release(&pair),
        Ok(ResumeRelease {
            previous: ReleasedMark::Uncertain,
            count: 1
        })
    );
    let record = pair.record();
    assert_eq!(record.resume, None);
    assert_eq!(
        record.released,
        Some(ResumeRelease {
            previous: ReleasedMark::Uncertain,
            count: 1
        })
    );
    // Prepare, plan and start work again, with the normal approval.
    pair.prepare().expect("prepare again");
    let plan = pair.plan("again").expect("plan again");
    begin_resume(&pair.receiver.ports(), &pair.managed(), &plan).expect("begin again");
    assert_eq!(pair.record().resume, Some(ResumeMark::Starting));
    assert_eq!(pair.record().released.map(|r| r.count), Some(1));
    // A lost outcome is released again from `starting`, and counted.
    assert_eq!(
        release(&pair),
        Ok(ResumeRelease {
            previous: ReleasedMark::Starting,
            count: 2
        })
    );
    let plan = pair.plan("third").expect("plan");
    record_resume(
        &pair.receiver.ports(),
        &pair.managed(),
        ResumeEnd::Spawned(&plan),
    )
    .expect("record");
    assert_eq!(
        pair.record().resume,
        Some(ResumeMark::Outcome(SwitchOutcome::Claimed))
    );
    assert_eq!(pair.record().released.map(|r| r.count), Some(2));
    assert_eq!(
        refusal(release(&pair).unwrap_err()),
        ResumeRefusal::NotReleasable,
        "a claimed resume cannot be released"
    );
}

#[test]
fn a_release_refuses_a_worktree_that_changed_since_the_preview() {
    let changed = Pair::new(None);
    make_uncertain(&changed);
    let view = inspect_release(&changed.receiver.ports(), &changed.managed()).expect("inspect");
    changed.change_worktree();
    assert_eq!(
        refusal(
            release_resume(&changed.receiver.ports(), &changed.managed(), &view.state).unwrap_err()
        ),
        ResumeRefusal::ReleaseDrifted
    );
    assert_eq!(
        changed.record().resume.map(ResumeMark::as_str),
        Some("uncertain")
    );
    assert_eq!(changed.record().released, None);

    let moved = Pair::new(None);
    make_uncertain(&moved);
    let view = inspect_release(&moved.receiver.ports(), &moved.managed()).expect("inspect");
    moved
        .receiver
        .git
        .worktrees
        .borrow_mut()
        .insert(moved.worktree.clone(), oid("commit", b"elsewhere"));
    assert_eq!(
        refusal(
            release_resume(&moved.receiver.ports(), &moved.managed(), &view.state).unwrap_err()
        ),
        ResumeRefusal::ReleaseDrifted
    );
    assert_eq!(moved.record().released, None);
}

#[test]
fn the_released_token_round_trips_and_a_record_from_before_has_none() {
    let pair = Pair::new(None);
    let mut record = pair.record();
    assert_eq!(record.released, None);
    assert!(!record.encode().expect("encode").contains("\nreleased="));
    record.released = Some(ResumeRelease {
        previous: ReleasedMark::Starting,
        count: 3,
    });
    let text = record.encode().expect("encode");
    assert!(text.contains("released=10:starting:3\n"), "{text}");
    assert_eq!(ReceivedRecord::decode(&text), Ok(record));
    for bad in [
        "released=10:starting:0\n",
        "released=9:claimed:1\n",
        "released=10:starting:x\n",
    ] {
        let forged = text.replace("released=10:starting:3\n", bad);
        assert!(ReceivedRecord::decode(&forged).is_err(), "{bad}");
    }
}

#[test]
fn the_claimed_listing_carries_the_release() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    release(&pair).expect("release");
    let listed = ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list"));
    assert_eq!(listed[0].resume, None);
    assert_eq!(
        listed[0].released,
        Some(ResumeRelease {
            previous: ReleasedMark::Uncertain,
            count: 1
        })
    );
}

/// Another file changed in an already dirty worktree.
fn change_another_file(pair: &Pair) {
    let mut status = StatusFacts::default();
    status.tracked.push((path("b.txt"), ChangeKind::Modified));
    pair.receiver
        .git
        .worktree_status
        .borrow_mut()
        .insert(pair.worktree.clone(), status);
}

#[test]
fn a_worktree_dirty_at_the_preview_whose_changes_then_differ_is_refused() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    pair.change_worktree();
    let view = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    assert!(view.changed);
    change_another_file(&pair);
    assert_eq!(
        refusal(release_resume(&pair.receiver.ports(), &pair.managed(), &view.state).unwrap_err()),
        ResumeRefusal::ReleaseDrifted,
        "still dirty, but not with the changes the preview showed"
    );
    assert_eq!(pair.record().released, None);
    // The same changes release; a preview taken again sees the new ones.
    let again = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    assert_ne!(again.state, view.state);
    assert!(release_resume(&pair.receiver.ports(), &pair.managed(), &again.state).is_ok());
}

fn corrupt_record(pair: &Pair, id: &str, edit: impl Fn(String) -> String) -> HandoffId {
    let other = HandoffId::parse(id).expect("id");
    let text = edit(pair.record().encode().expect("encode"));
    pair.receiver
        .store
        .save(Role::Receiver, &other, &text)
        .expect("save");
    pair.receiver
        .store
        .record_terminal(
            Role::Receiver,
            &other,
            omnifrons_app::handoff::Terminal::Claimed,
        )
        .expect("terminal");
    other
}

#[test]
fn one_unreadable_claimed_record_is_a_row_and_the_others_are_still_listed() {
    let pair = Pair::new(None);
    let bad = corrupt_record(&pair, "20261201T130000Z-0000000000000001", |_| {
        "not a record".to_owned()
    });
    let newer = corrupt_record(&pair, "20261201T130000Z-0000000000000002", |text| {
        text.replace("remote-deleted=4:true", "remote-deleted=7:unknown")
    });
    let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
    assert_eq!(listed.len(), 3, "{listed:?}");
    let unreadable: Vec<_> = listed
        .iter()
        .filter_map(|item| match item {
            ClaimedItem::Unreadable(entry) => Some((entry.handoff.clone(), entry.reason)),
            ClaimedItem::Ready(_) => None,
        })
        .collect();
    assert_eq!(
        unreadable,
        vec![
            (bad, UnreadableReason::RecordUnreadable),
            (newer, UnreadableReason::RecordUnreadable)
        ]
    );
    assert!(
        listed
            .iter()
            .any(|item| matches!(item, ClaimedItem::Ready(s) if s.handoff == pair.id))
    );
}

#[test]
fn another_projects_corrupt_record_never_affects_this_projects_list() {
    let pair = Pair::new(None);
    let other_project = omnifrons_domain::handoff::ids::ProjectIdentity::from_roots([oid(
        "commit",
        b"another project's root",
    )])
    .expect("project");
    // Readable project line, then a record this version cannot decode.
    corrupt_record(&pair, "20261201T130000Z-0000000000000003", |text| {
        let mut record = ReceivedRecord::decode(&text).expect("decode");
        record.project = other_project.clone();
        record
            .encode()
            .expect("encode")
            .replace("remote-deleted=4:true", "remote-deleted=7:unknown")
    });
    let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
    assert_eq!(ready(listed).len(), 1);
}

#[test]
fn a_claimed_record_without_a_worktree_is_a_row_not_an_error() {
    let pair = Pair::new(None);
    let id = corrupt_record(&pair, "20261201T130000Z-0000000000000004", |text| {
        let mut record = ReceivedRecord::decode(&text).expect("decode");
        record.worktree = None;
        record.encode().expect("encode")
    });
    let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|item| matches!(
        item,
        ClaimedItem::Unreadable(entry)
            if entry.handoff == id && entry.reason == UnreadableReason::WorktreeNotRecorded
    )));
}

fn unreadable_ids(pair: &Pair) -> Vec<HandoffId> {
    list_claimed(&pair.receiver.ports(), pair.receiver.repo())
        .expect("list")
        .into_iter()
        .filter_map(|item| match item {
            ClaimedItem::Unreadable(entry) => Some(entry.handoff),
            ClaimedItem::Ready(_) => None,
        })
        .collect()
}

fn discard(pair: &Pair, id: &HandoffId) -> Result<(), HandoffError> {
    discard_unreadable(&pair.receiver.ports(), pair.receiver.repo(), id)
}

#[test]
fn an_unreadable_row_of_either_reason_is_set_aside_and_leaves_the_list() {
    let pair = Pair::new(None);
    let bad = corrupt_record(&pair, "20261201T130000Z-0000000000000005", |_| {
        "not a record".to_owned()
    });
    let unrecorded = corrupt_record(&pair, "20261201T130000Z-0000000000000006", |text| {
        let mut record = ReceivedRecord::decode(&text).expect("decode");
        record.worktree = None;
        record.encode().expect("encode")
    });
    assert_eq!(unreadable_ids(&pair), vec![bad.clone(), unrecorded.clone()]);
    let ref_before = pair.receiver.git.refs.borrow().clone();
    let readable_before = pair.record().encode().expect("encode");

    discard(&pair, &bad).expect("discard the malformed record");
    assert_eq!(unreadable_ids(&pair), vec![unrecorded.clone()]);
    discard(&pair, &unrecorded).expect("discard the unrecorded worktree");
    assert_eq!(unreadable_ids(&pair), Vec::<HandoffId>::new());

    let discarded: Vec<_> = pair
        .receiver
        .store
        .discarded
        .borrow()
        .iter()
        .map(|((role, id), record, terminal)| (*role, id.clone(), record.is_some(), *terminal))
        .collect();
    assert_eq!(
        discarded,
        vec![
            (
                "received",
                bad.clone(),
                true,
                Some(omnifrons_app::handoff::Terminal::Claimed)
            ),
            (
                "received",
                unrecorded.clone(),
                true,
                Some(omnifrons_app::handoff::Terminal::Claimed)
            ),
        ]
    );
    assert_eq!(
        pair.receiver.store.load(Role::Receiver, &bad),
        Err(omnifrons_app::handoff::HandoffStoreError::NotFound)
    );
    assert_eq!(*pair.receiver.git.refs.borrow(), ref_before, "no ref moved");
    assert_eq!(pair.record().encode().expect("encode"), readable_before);
    assert_eq!(
        ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list")).len(),
        1,
        "the readable row stays"
    );
}

#[test]
fn a_ready_row_is_refused_and_its_record_and_marker_are_byte_identical() {
    let pair = Pair::new(None);
    let record = pair.record().encode().expect("encode");
    let terminal = pair.receiver.store.terminal(Role::Receiver, &pair.id);
    assert_eq!(
        refusal(discard(&pair, &pair.id).unwrap_err()),
        ResumeRefusal::NotDiscardable
    );
    assert_eq!(pair.record().encode().expect("encode"), record);
    assert_eq!(
        pair.receiver.store.terminal(Role::Receiver, &pair.id),
        terminal
    );
    assert!(pair.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn another_projects_readable_record_is_refused_and_kept() {
    let pair = Pair::new(None);
    let other_project = omnifrons_domain::handoff::ids::ProjectIdentity::from_roots([oid(
        "commit",
        b"another project's root",
    )])
    .expect("project");
    let other = corrupt_record(&pair, "20261201T130000Z-0000000000000007", |text| {
        let mut record = ReceivedRecord::decode(&text).expect("decode");
        record.project = other_project.clone();
        record.encode().expect("encode")
    });
    let stored = pair.receiver.store.load(Role::Receiver, &other);
    assert_eq!(
        refusal(discard(&pair, &other).unwrap_err()),
        ResumeRefusal::NotDiscardable
    );
    assert_eq!(pair.receiver.store.load(Role::Receiver, &other), stored);
    assert!(pair.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn another_projects_unreadable_never_claimed_record_is_refused_and_kept() {
    let pair = Pair::new(None);
    let other_project = omnifrons_domain::handoff::ids::ProjectIdentity::from_roots([oid(
        "commit",
        b"another project's root",
    )])
    .expect("project");
    // Previewed and ended without a claim; the project line reads, the rest
    // of the record does not, so only the project guard keeps it.
    let id = HandoffId::parse("20261201T130000Z-00000000000000a1").expect("id");
    let mut record =
        ReceivedRecord::decode(&pair.record().encode().expect("encode")).expect("decode");
    record.project = other_project;
    let text = record
        .encode()
        .expect("encode")
        .replace("remote-deleted=4:true", "remote-deleted=7:unknown");
    pair.receiver
        .store
        .save(Role::Receiver, &id, &text)
        .expect("save");
    pair.receiver
        .store
        .record_terminal(
            Role::Receiver,
            &id,
            omnifrons_app::handoff::Terminal::Aborted,
        )
        .expect("terminal");
    assert!(ReceivedRecord::decode(&text).is_err(), "unreadable");
    let stored = pair.receiver.store.load(Role::Receiver, &id);
    let terminal = pair.receiver.store.terminal(Role::Receiver, &id);

    assert_eq!(
        refusal(discard(&pair, &id).unwrap_err()),
        ResumeRefusal::NotDiscardable
    );

    assert_eq!(pair.receiver.store.load(Role::Receiver, &id), stored);
    assert_eq!(pair.receiver.store.terminal(Role::Receiver, &id), terminal);
    assert!(pair.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn an_unclaimed_record_that_cannot_be_read_is_set_aside_like_a_claimed_one() {
    let pair = Pair::new(None);
    // Saved with no terminal marker: previewed, never claimed. Its text
    // is unreadable, so the remote listing flags it and it can be cleared.
    let unclaimed = HandoffId::parse("20261201T130000Z-0000000000000008").expect("id");
    pair.receiver
        .store
        .save(Role::Receiver, &unclaimed, "not a record")
        .expect("save");
    assert_eq!(discard(&pair, &unclaimed), Ok(()));
    assert_eq!(
        pair.receiver.store.load(Role::Receiver, &unclaimed),
        Err(omnifrons_app::handoff::HandoffStoreError::NotFound)
    );
    assert_eq!(pair.receiver.store.discarded.borrow().len(), 1);
    assert_eq!(
        ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list")).len(),
        1,
        "the claimed row stays"
    );
}

#[test]
fn an_unknown_id_is_refused() {
    let pair = Pair::new(None);
    let unknown = HandoffId::parse("20261201T130000Z-00000000000000ff").expect("id");
    assert_eq!(
        refusal(discard(&pair, &unknown).unwrap_err()),
        ResumeRefusal::NotDiscardable
    );
    assert!(pair.receiver.store.discarded.borrow().is_empty());
    assert_eq!(
        pair.receiver
            .store
            .list(Role::Receiver)
            .expect("list")
            .len(),
        1
    );
}

/// A claimed worktree already dirty: `a.txt` is modified (and holds
/// `edit 1`), and `n.txt` is untracked.
fn dirty_worktree(pair: &Pair) {
    pair.receiver.git.write("a.txt", b"edit 1\n");
    pair.receiver.git.write("n.txt", b"new 1\n");
    let mut status = StatusFacts::default();
    status.tracked.push((path("a.txt"), ChangeKind::Modified));
    status.untracked.push(path("n.txt"));
    pair.receiver
        .git
        .worktree_status
        .borrow_mut()
        .insert(pair.worktree.clone(), status);
}

fn drifts_after(edit: impl Fn(&Pair)) -> bool {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    dirty_worktree(&pair);
    let view = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    edit(&pair);
    let result = release_resume(&pair.receiver.ports(), &pair.managed(), &view.state);
    let drifted = result == Err(HandoffError::Resume(ResumeRefusal::ReleaseDrifted));
    assert_eq!(
        pair.record().released.is_none(),
        drifted,
        "a refused release records nothing, an accepted one does"
    );
    drifted
}

#[test]
fn editing_the_same_dirty_tracked_file_after_the_preview_is_refused() {
    assert!(drifts_after(|pair| pair
        .receiver
        .git
        .write("a.txt", b"edit 2\n")));
}

#[test]
fn editing_the_same_existing_untracked_file_after_the_preview_is_refused() {
    assert!(drifts_after(|pair| pair
        .receiver
        .git
        .write("n.txt", b"new 2\n")));
}

#[test]
fn a_mode_change_after_the_preview_is_refused() {
    assert!(drifts_after(|pair| pair
        .receiver
        .git
        .put("a.txt", Node::Executable(b"edit 1\n".to_vec()))));
    assert!(drifts_after(|pair| pair
        .receiver
        .git
        .put("n.txt", Node::Link("a.txt".to_owned()))));
}

#[test]
fn an_unchanged_dirty_worktree_still_releases() {
    assert!(!drifts_after(|_| {}));
}

#[test]
fn a_deleted_file_keeps_its_path_and_kind_and_needs_no_content() {
    let pair = Pair::new(None);
    make_uncertain(&pair);
    let mut status = StatusFacts::default();
    status.tracked.push((path("a.txt"), ChangeKind::Deleted));
    pair.receiver
        .git
        .worktree_status
        .borrow_mut()
        .insert(pair.worktree.clone(), status);
    pair.receiver.git.remove("a.txt");
    let view = inspect_release(&pair.receiver.ports(), &pair.managed()).expect("inspect");
    assert!(release_resume(&pair.receiver.ports(), &pair.managed(), &view.state).is_ok());
}

#[test]
fn a_changed_file_over_the_cap_or_too_many_changes_refuse_the_release_fixed() {
    let big = Pair::new(None);
    make_uncertain(&big);
    dirty_worktree(&big);
    let cap =
        usize::try_from(omnifrons_domain::handoff::candidate::DEFAULT_MAX_FILE_BYTES).expect("cap");
    big.receiver.git.write("n.txt", &vec![b'x'; cap + 1]);
    assert_eq!(
        refusal(inspect_release(&big.receiver.ports(), &big.managed()).unwrap_err()),
        ResumeRefusal::ReleaseTooLarge
    );
    assert_eq!(
        refusal(release(&big).unwrap_err()),
        ResumeRefusal::ReleaseTooLarge
    );
    assert_eq!(big.record().released, None);

    let many = Pair::new(None);
    make_uncertain(&many);
    let status = StatusFacts {
        untracked: (0..=2048).map(|n| path(&format!("u{n}.txt"))).collect(),
        ..StatusFacts::default()
    };
    many.receiver
        .git
        .worktree_status
        .borrow_mut()
        .insert(many.worktree.clone(), status);
    assert_eq!(
        refusal(inspect_release(&many.receiver.ports(), &many.managed()).unwrap_err()),
        ResumeRefusal::ReleaseTooLarge
    );
}

#[test]
fn a_claimed_row_whose_commit_message_does_not_decode_lists_with_an_unknown_vector() {
    let pair = Pair::new(None);
    let commit = pair.record().commit;
    pair.receiver
        .git
        .world
        .commits
        .borrow_mut()
        .get_mut(&commit)
        .expect("the claimed commit exists")
        .message = "not a handoff envelope".to_owned();
    let listed = ready(list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list"));
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].handoff, pair.id);
    assert_eq!(listed[0].carries_vector, None);
}

#[test]
fn a_row_unreadable_through_store_io_is_listed_but_never_set_aside() {
    use omnifrons_app::handoff::HandoffStoreError;
    for through_terminal in [false, true] {
        let pair = Pair::new(None);
        let bad = corrupt_record(&pair, "20261201T130000Z-0000000000000009", |_| {
            "not a record".to_owned()
        });
        let failures = if through_terminal {
            &pair.receiver.store.terminal_failures
        } else {
            &pair.receiver.store.load_failures
        };
        failures
            .borrow_mut()
            .insert(bad.clone(), HandoffStoreError::Unavailable);
        let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
        assert!(
            listed.iter().any(|item| matches!(
                item,
                ClaimedItem::Unreadable(entry)
                    if entry.handoff == bad && entry.reason == UnreadableReason::StoreUnavailable
            )),
            "still listed unreadable, for the store (terminal: {through_terminal}): {listed:?}"
        );
        assert_eq!(
            discard(&pair, &bad),
            Err(HandoffError::Store(HandoffStoreError::Unavailable))
        );
        assert!(pair.receiver.store.discarded.borrow().is_empty());
        assert_eq!(
            pair.receiver
                .store
                .list(Role::Receiver)
                .expect("list")
                .len(),
            2,
            "the store is untouched"
        );
    }
}

#[test]
fn a_malformed_file_is_listed_as_a_record_failure_and_can_be_set_aside() {
    use omnifrons_app::handoff::HandoffStoreError;
    let pair = Pair::new(None);
    let bad = corrupt_record(&pair, "20261201T130000Z-000000000000000d", |_| {
        "not a record".to_owned()
    });
    pair.receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(bad.clone(), HandoffStoreError::Malformed);
    let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
    assert!(
        listed.iter().any(|item| matches!(
            item,
            ClaimedItem::Unreadable(entry)
                if entry.handoff == bad && entry.reason == UnreadableReason::RecordUnreadable
        )),
        "a content failure keeps record-unreadable: {listed:?}"
    );
    assert_eq!(discard(&pair, &bad), Ok(()));
    assert_eq!(pair.receiver.store.discarded.borrow().len(), 1);
}

#[test]
fn a_row_with_an_io_failure_and_a_malformed_marker_is_never_set_aside() {
    use omnifrons_app::handoff::HandoffStoreError;
    let pair = Pair::new(None);
    let bad = corrupt_record(&pair, "20261201T130000Z-000000000000000c", |_| {
        "not a record".to_owned()
    });
    // Both causes at once: the record cannot be read, the marker is
    // malformed. A failure to read wins, so nothing moves.
    pair.receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(bad.clone(), HandoffStoreError::Unavailable);
    pair.receiver
        .store
        .terminal_failures
        .borrow_mut()
        .insert(bad.clone(), HandoffStoreError::Malformed);
    assert_eq!(
        discard(&pair, &bad),
        Err(HandoffError::Store(HandoffStoreError::Unavailable))
    );
    assert!(pair.receiver.store.discarded.borrow().is_empty());
    assert_eq!(
        pair.receiver
            .store
            .list(Role::Receiver)
            .expect("list")
            .len(),
        2,
        "the store is untouched"
    );
}

#[test]
fn a_row_whose_record_or_marker_is_malformed_is_still_set_aside() {
    use omnifrons_app::handoff::HandoffStoreError;
    let pair = Pair::new(None);
    let bad_record = corrupt_record(&pair, "20261201T130000Z-000000000000000a", |_| {
        "not a record".to_owned()
    });
    let bad_marker = corrupt_record(&pair, "20261201T130000Z-000000000000000b", |_| {
        "not a record".to_owned()
    });
    pair.receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(bad_record.clone(), HandoffStoreError::Malformed);
    pair.receiver
        .store
        .terminal_failures
        .borrow_mut()
        .insert(bad_marker.clone(), HandoffStoreError::Malformed);
    assert_eq!(
        unreadable_ids(&pair),
        vec![bad_record.clone(), bad_marker.clone()]
    );
    assert_eq!(discard(&pair, &bad_record), Ok(()));
    assert_eq!(discard(&pair, &bad_marker), Ok(()));
    let moved: Vec<_> = pair
        .receiver
        .store
        .discarded
        .borrow()
        .iter()
        .map(|((_, id), _, _)| id.clone())
        .collect();
    assert_eq!(moved, vec![bad_record, bad_marker]);
}
