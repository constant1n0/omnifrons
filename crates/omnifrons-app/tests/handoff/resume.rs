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
use omnifrons_app::handoff::record::{ReceivedRecord, ResumeMark};
use omnifrons_app::handoff::store::Role;
use omnifrons_app::handoff::{
    ClaimRequest, HandoffError, HandoffStore, HarnessRun, InvalidHandoff, PlanRequest, ResumeEnd,
    ResumeRefusal, ResumeRequest, ResumeState, approve_with_task, claim, confirm_public_remote,
    list_claimed, plan_resume, prepare, prepare_resume, publish, receive_preview, record_resume,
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

use crate::support::{Device, FakeGit, World, absolute, agent, consent, oid, path, request, sent};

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
    let text = pair.record().encode();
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
    let text = record.encode();
    assert!(text.contains("resume=8:starting\n"), "{text}");
    assert_eq!(ReceivedRecord::decode(&text), Ok(record));
    assert!(ReceivedRecord::decode(&text.replace("starting", "started!")).is_err());
}

#[test]
fn the_receiver_lists_its_claimed_handoffs_with_their_resume_marks() {
    let pair = Pair::new(None);
    let ports = pair.receiver.ports();
    let listed = list_claimed(&ports, pair.receiver.repo()).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].handoff, pair.id);
    assert_eq!(listed[0].agent, agent());
    assert_eq!(listed[0].worktree, pair.worktree);
    assert!(listed[0].worktree_present);
    assert_eq!(listed[0].resume, None);
    assert_eq!(listed[0].created_unix_seconds, pair.id.unix_seconds());

    let plan = pair.plan("go").expect("plan");
    begin_resume(&ports, &pair.managed(), &plan).expect("begin");
    let listed = list_claimed(&ports, pair.receiver.repo()).expect("list");
    assert_eq!(listed[0].resume, Some(ResumeMark::Starting));
    record_resume(&ports, &pair.managed(), ResumeEnd::SpawnFailed(&plan)).expect("record");
    let listed = list_claimed(&ports, pair.receiver.repo()).expect("list");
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
    let listed = list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list");
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].worktree_present);
    assert_eq!(listed[0].worktree, pair.worktree);
}
