//! S4, S5: the handoff carries the state vector. Prepare keeps the runtime
//! plane, approve takes the edited task and refuses the R18 reasons,
//! publish writes an envelope 1.1 with the vector (a record from before
//! publishes as 1.0), and the receiver exposes the vector, checks a
//! received task again and never makes anything `claimable`.

use omnifrons_app::handoff::message;
use omnifrons_app::handoff::record::{ReceivedRecord, SenderWatermark, SentRecord};
use omnifrons_app::handoff::store::Role;
use omnifrons_app::handoff::{
    HandoffError, HandoffStore, HarnessRun, InvalidHandoff, approve, approve_with_task, claim,
    confirm_public_remote, prepare, publish, receive_preview,
};
use omnifrons_domain::adapter::AdapterId;
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, ManagedRef};
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::{
    AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector, TaskError,
};
use omnifrons_domain::memory_sync::{ChunkId, ContinuityReason, ContinuityState, MemoryContinuity};
use omnifrons_domain::outbox::RunId;
use omnifrons_domain::scope::ProcessTerminalState;

use crate::support::{Device, FakeGit, World, absolute, agent, consent, request, sent};

fn device() -> Device {
    let device = Device::new(FakeGit::new(
        &World::new(),
        &absolute("/work/repo"),
        &[("a.txt", b"a\n")],
    ));
    device.git.write("a.txt", b"changed\n");
    device
}

fn exited(code: Option<i32>) -> HarnessRun {
    HarnessRun {
        run: Some(RunId::new("run-1").expect("run id")),
        terminal: Some(ProcessTerminalState::Exited { code }),
        adapter: None,
    }
}

/// Prepare with `harness`, approve with `task`, consent and confirm.
fn ready_with(device: &Device, harness: &HarnessRun, task: Option<&str>) -> HandoffId {
    let mut prepared = request(device, &[]);
    prepared.harness = harness.clone();
    let id = prepare(&device.ports(), prepared)
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    approve_with_task(&device.ports(), device.repo(), &id, task, harness).expect("approve");
    consent(device);
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    id
}

fn message_of(device: &Device, commit: &GitObjectId) -> String {
    device.git.world.commits.borrow()[commit].message.clone()
}

fn plane(run: RunOutcome) -> RuntimePlane {
    RuntimePlane {
        adapter: AdapterToken::new("agent-1").expect("adapter"),
        run,
    }
}

#[test]
fn prepare_keeps_the_runtime_plane_of_the_stopped_run() {
    let killed = HarnessRun {
        run: Some(RunId::new("run-2").expect("run id")),
        terminal: Some(ProcessTerminalState::Killed),
        adapter: None,
    };
    for (harness, outcome) in [
        (
            HarnessRun {
                run: None,
                terminal: None,
                adapter: None,
            },
            RunOutcome::NoRun,
        ),
        (exited(Some(3)), RunOutcome::Exited { code: Some(3) }),
        (exited(None), RunOutcome::Exited { code: None }),
        (killed, RunOutcome::Killed),
    ] {
        let device = device();
        let mut prepared = request(&device, &[]);
        prepared.harness = harness;
        let id = prepare(&device.ports(), prepared)
            .expect("prepare")
            .preview
            .handoff()
            .clone();
        let record = sent(&device, &id);
        assert_eq!(record.runtime, Some(plane(outcome)));
        assert_eq!(record.task, None);
        assert!(!record.approved);
    }
}

/// A run of `adapter` that ended `terminal`.
fn run_of(adapter: &str, terminal: ProcessTerminalState) -> HarnessRun {
    HarnessRun {
        run: Some(RunId::new("run-b").expect("run id")),
        terminal: Some(terminal),
        adapter: Some(AdapterId::parse(adapter).expect("a built-in adapter")),
    }
}

#[test]
fn prepare_records_the_adapter_of_the_run_not_the_one_selected_on_the_panel() {
    // The panel selects `agent-1`; the workspace's last run was `pty-cli`'s.
    let device = device();
    let mut prepared = request(&device, &[]);
    prepared.harness = run_of("pty-cli", ProcessTerminalState::Exited { code: Some(3) });
    let id = prepare(&device.ports(), prepared)
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    let record = sent(&device, &id);
    assert_eq!(
        record.runtime,
        Some(RuntimePlane {
            adapter: AdapterToken::new("pty-cli").expect("adapter"),
            run: RunOutcome::Exited { code: Some(3) },
        })
    );
}

#[test]
fn approve_after_a_later_run_of_another_adapter_records_that_adapter_with_its_outcome() {
    // Prepared with no run, on `agent-1`; adapter B then ran and ended.
    let device = device();
    let id = prepare(&device.ports(), request(&device, &[]))
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    assert_eq!(sent(&device, &id).runtime, Some(plane(RunOutcome::NoRun)));
    let later = run_of("pty-cli", ProcessTerminalState::Killed);

    approve_with_task(&device.ports(), device.repo(), &id, None, &later).expect("approve");

    assert_eq!(
        sent(&device, &id).runtime,
        Some(RuntimePlane {
            adapter: AdapterToken::new("pty-cli").expect("adapter"),
            run: RunOutcome::Killed,
        })
    );
}

#[test]
fn with_no_run_the_runtime_plane_keeps_the_logical_agent() {
    let device = device();
    let id = ready_with(
        &device,
        &HarnessRun {
            run: None,
            terminal: None,
            adapter: None,
        },
        None,
    );
    assert_eq!(sent(&device, &id).runtime, Some(plane(RunOutcome::NoRun)));
    // A run whose adapter the caller could not name falls back to it too.
    let device = self::device();
    let unnamed = exited(Some(0));
    assert_eq!(unnamed.adapter, None);
    let id = ready_with(&device, &unnamed, None);
    assert_eq!(
        sent(&device, &id).runtime,
        Some(plane(RunOutcome::Exited { code: Some(0) }))
    );
}

#[test]
fn an_adapter_named_without_a_run_is_dropped_and_the_logical_agent_stands() {
    // A caller that names an adapter but has no run to attribute it to:
    // the plane is the logical agent's, never the stray adapter's.
    let device = device();
    let stray = HarnessRun {
        run: None,
        terminal: None,
        adapter: Some(AdapterId::parse("pty-cli").expect("a built-in adapter")),
    };
    let id = ready_with(&device, &stray, None);
    assert_eq!(sent(&device, &id).runtime, Some(plane(RunOutcome::NoRun)));
    // Approving with the same stray adapter keeps it out too.
    let later = self::device();
    let id = ready_with(&later, &exited(Some(0)), None);
    approve_with_task(&later.ports(), later.repo(), &id, None, &stray).expect("approve");
    assert_eq!(sent(&later, &id).runtime, Some(plane(RunOutcome::NoRun)));
}

#[test]
fn approve_stores_the_edited_task_trimmed() {
    let device = device();
    let id = ready_with(
        &device,
        &exited(Some(0)),
        Some("  fix the parser in src/lib.rs \n"),
    );
    let record = sent(&device, &id);
    assert!(record.approved);
    assert_eq!(
        record.task.as_ref().map(HandoffTask::as_str),
        Some("fix the parser in src/lib.rs")
    );
    assert_eq!(record.state, HandoffState::Prepared);
}

#[test]
fn an_empty_or_missing_task_means_no_task_and_approval_proceeds() {
    for task in [None, Some(""), Some("  \n\t ")] {
        let device = device();
        let id = ready_with(&device, &exited(Some(0)), task);
        let record = sent(&device, &id);
        assert!(record.approved, "{task:?}");
        assert_eq!(record.task, None, "{task:?}");
    }
}

#[test]
fn approve_refuses_each_task_reason_and_records_nothing() {
    let secret = format!("use token {}", "ghp_".to_string() + &"a1B2c3D4".repeat(5));
    let long = "word ".repeat(500);
    for (text, reason) in [
        (long.as_str(), TaskError::TooLong),
        ("bell \u{7} here", TaskError::ControlCharacter),
        (secret.as_str(), TaskError::SecretShaped),
        ("edit /etc/hosts", TaskError::AbsolutePath),
    ] {
        let device = device();
        let mut prepared = request(&device, &[]);
        prepared.harness = exited(Some(0));
        let id = prepare(&device.ports(), prepared)
            .expect("prepare")
            .preview
            .handoff()
            .clone();
        let before = sent(&device, &id);
        assert_eq!(
            approve_with_task(
                &device.ports(),
                device.repo(),
                &id,
                Some(text),
                &exited(Some(0))
            ),
            Err(HandoffError::TaskRefused(reason)),
            "{reason:?}"
        );
        assert_eq!(
            sent(&device, &id),
            before,
            "{reason:?}: the record is unchanged"
        );
        assert!(!sent(&device, &id).approved);
        assert_eq!(
            publish(&device.ports(), device.repo(), &id),
            Err(HandoffError::NotApproved)
        );
        // The same handoff approves once the task is portable.
        approve_with_task(
            &device.ports(),
            device.repo(),
            &id,
            Some("fix src/lib.rs"),
            &exited(Some(0)),
        )
        .expect("approve");
        assert!(sent(&device, &id).approved);
    }
}

#[test]
fn approve_without_a_task_keeps_its_previous_behavior() {
    let device = device();
    let id = prepare(&device.ports(), request(&device, &[]))
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    approve(&device.ports(), device.repo(), &id).expect("approve");
    let record = sent(&device, &id);
    assert!(record.approved);
    assert_eq!(record.task, None);
}

#[test]
fn publish_writes_an_envelope_1_1_carrying_the_vector() {
    let device = device();
    let id = ready_with(
        &device,
        &exited(Some(0)),
        Some("fix the parser in src/lib.rs"),
    );
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.1"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(
        decoded.envelope.fields().vector,
        Some(StateVector {
            task: Some(HandoffTask::new("fix the parser in src/lib.rs").expect("task")),
            runtime: plane(RunOutcome::Exited { code: Some(0) }),
            memory: MemoryPlane::NotObserved,
        })
    );
    let raw = device.repo().display().to_string();
    assert!(!text.contains(&raw), "no absolute path travels");
    assert_eq!(sent(&device, &id).state, HandoffState::PublishedUnverified);
}

#[test]
fn a_handoff_without_a_task_still_publishes_the_runtime_and_memory_planes() {
    let device = device();
    let id = ready_with(
        &device,
        &HarnessRun {
            run: None,
            terminal: None,
            adapter: None,
        },
        None,
    );
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(
        decoded.envelope.fields().vector,
        Some(StateVector {
            task: None,
            runtime: plane(RunOutcome::NoRun),
            memory: MemoryPlane::NotObserved,
        })
    );
}

/// The record `id` had before this change: no runtime plane, no task.
fn make_old(device: &Device, id: &HandoffId) {
    let mut record = sent(device, id);
    record.runtime = None;
    record.task = None;
    let text = record.encode();
    assert!(
        !text.contains("runtime") && !text.contains("task"),
        "{text}"
    );
    device
        .store
        .save(Role::Sender, id, &text)
        .expect("save the old record");
    assert_eq!(SentRecord::decode(&text), Ok(record));
}

#[test]
fn a_record_from_before_publishes_as_envelope_1_0() {
    let device = device();
    let id = ready_with(&device, &exited(Some(0)), Some("fix src/lib.rs"));
    make_old(&device, &id);
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.0"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(decoded.envelope.fields().vector, None);
}

/// A sender with a published handoff and a receiving clone with consent.
struct Pair {
    sender: Device,
    receiver: Device,
    id: HandoffId,
    commit: GitObjectId,
}

impl Pair {
    fn new(task: Option<&str>, old: bool) -> Self {
        Self::observing(task, old, MemoryPlane::NotObserved)
    }

    /// A pair whose sender observed `memory` at prepare.
    fn observing(task: Option<&str>, old: bool, memory: MemoryPlane) -> Self {
        let world = World::new();
        let git = FakeGit::new(&world, &absolute("/work/sender"), &[("a.txt", b"a\n")]);
        let receiver = Device::new(FakeGit::clone_of(&git, &absolute("/work/receiver")));
        let sender = Device::new(git);
        sender.git.write("a.txt", b"changed\n");
        let id = ready_observing_task(&sender, memory, task);
        if old {
            make_old(&sender, &id);
        }
        let commit = publish(&sender.ports(), sender.repo(), &id)
            .expect("publish")
            .commit;
        consent(&receiver);
        Self {
            sender,
            receiver,
            id,
            commit,
        }
    }

    fn managed(&self) -> ManagedRef {
        ManagedRef::new(agent(), self.id.clone())
    }

    fn preview(&self) -> Result<omnifrons_app::handoff::ReceivePreview, HandoffError> {
        receive_preview(
            &self.receiver.ports(),
            self.receiver.repo(),
            &self.managed(),
        )
    }
}

#[test]
fn the_receive_preview_exposes_the_vector_and_nothing_becomes_claimable() {
    let pair = Pair::new(Some("fix the parser in src/lib.rs"), false);
    let preview = pair.preview().expect("preview");
    assert_eq!(
        preview.vector,
        Some(StateVector {
            task: Some(HandoffTask::new("fix the parser in src/lib.rs").expect("task")),
            runtime: plane(RunOutcome::Exited { code: Some(0) }),
            memory: MemoryPlane::NotObserved,
        })
    );
    assert_eq!(preview.state, HandoffState::PublishedUnverified);
    // The claim behaves as before: manual, straight to `claimed`.
    let claimed = claim(
        &pair.receiver.ports(),
        omnifrons_app::handoff::ClaimRequest {
            repo: pair.receiver.repo().to_owned(),
            managed_ref: pair.managed(),
            worktree: None,
        },
    )
    .expect("claim");
    assert_eq!(claimed.state, HandoffState::Claimed);
}

#[test]
fn a_1_0_handoff_previews_with_no_vector() {
    let pair = Pair::new(Some("fix src/lib.rs"), true);
    let preview = pair.preview().expect("preview");
    assert_eq!(preview.vector, None);
    assert_eq!(preview.state, HandoffState::PublishedUnverified);
}

/// Replace the envelope's `task` record in the published commit's message
/// with `bad`, and publish that on the remote in place of the handoff.
fn forge_task(pair: &Pair, bad: &str) {
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    let decoded = message::decode(&facts.message, &pair.commit).expect("decode");
    let commit_record = format!(
        "workspace.commit={}:{}\n",
        pair.commit.as_str().len(),
        pair.commit
    );
    let envelope = decoded.envelope.encode().replacen(&commit_record, "", 1);
    let good = decoded
        .envelope
        .fields()
        .vector
        .as_ref()
        .and_then(|vector| vector.task.as_ref())
        .expect("a task")
        .as_str()
        .to_string();
    let good_record = format!("task={}:{good}\n", good.len());
    assert!(envelope.contains(&good_record), "{envelope}");
    let forged = envelope.replacen(&good_record, &format!("task={}:{bad}\n", bad.len()), 1);
    let manifest = String::from_utf8_lossy(&decoded.manifest_bytes).into_owned();
    let text = format!(
        "{}\n\nenvelope={}:{forged}\nmanifest={}:{manifest}\n",
        message::subject(&pair.id),
        forged.len(),
        manifest.len()
    );
    let commit = world.commit(&facts.tree, &facts.parents, &text);
    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), commit);
}

#[test]
fn a_received_task_that_fails_the_check_is_refused_with_its_reason() {
    let secret = "ghp_".to_string() + &"a1B2c3D4".repeat(5);
    for (bad, reason) in [
        ("edit /etc/hosts", TaskError::AbsolutePath),
        (secret.as_str(), TaskError::SecretShaped),
        ("bell \u{7} here", TaskError::ControlCharacter),
        (&"word ".repeat(500), TaskError::TooLong),
    ] {
        let pair = Pair::new(Some("fix src/lib.rs"), false);
        forge_task(&pair, bad);
        assert_eq!(
            pair.preview(),
            Err(HandoffError::Invalid(InvalidHandoff::Task(reason))),
            "{reason:?}"
        );
        // Nothing was recorded on the receiver: the handoff is not previewed.
        assert!(
            pair.receiver.store.load(Role::Receiver, &pair.id).is_err(),
            "{reason:?}"
        );
    }
}

/// The independent verifier's B1 on 457b3bc: a task approved on a record
/// prepared before the runtime plane existed was stored, reported as
/// approved, and dropped at publish (envelope 1.0). Approve now records the
/// run it sees, so the task travels.
#[test]
fn a_task_approved_on_a_record_from_before_travels_with_the_run_seen_at_approve() {
    let device = device();
    let mut prepared = request(&device, &[]);
    prepared.harness = exited(Some(0));
    let id = prepare(&device.ports(), prepared)
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    make_old(&device, &id);
    approve_with_task(
        &device.ports(),
        device.repo(),
        &id,
        Some("fix src/lib.rs"),
        &exited(Some(2)),
    )
    .expect("approve");
    let record = sent(&device, &id);
    assert_eq!(
        record.runtime,
        Some(plane(RunOutcome::Exited { code: Some(2) }))
    );
    assert_eq!(
        record.task,
        Some(HandoffTask::new("fix src/lib.rs").expect("task"))
    );
    consent(&device);
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.1"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(
        decoded.envelope.fields().vector,
        Some(StateVector {
            task: Some(HandoffTask::new("fix src/lib.rs").expect("task")),
            runtime: plane(RunOutcome::Exited { code: Some(2) }),
            memory: MemoryPlane::NotObserved,
        })
    );
}

#[test]
fn approve_records_the_run_it_sees_and_refuses_an_unproven_one() {
    let device = device();
    let mut prepared = request(&device, &[]);
    prepared.harness = exited(Some(0));
    let id = prepare(&device.ports(), prepared)
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    let before = sent(&device, &id);
    let unproven = HarnessRun {
        run: Some(RunId::new("run-3").expect("run id")),
        terminal: Some(ProcessTerminalState::OrphanRiskUncertain),
        adapter: None,
    };
    assert!(matches!(
        approve_with_task(&device.ports(), device.repo(), &id, None, &unproven),
        Err(HandoffError::HarnessActive(_))
    ));
    assert_eq!(sent(&device, &id), before, "the record is unchanged");
    let killed = HarnessRun {
        run: Some(RunId::new("run-3").expect("run id")),
        terminal: Some(ProcessTerminalState::Killed),
        adapter: None,
    };
    approve_with_task(&device.ports(), device.repo(), &id, None, &killed).expect("approve");
    assert_eq!(sent(&device, &id).runtime, Some(plane(RunOutcome::Killed)));
}

fn observed(state: ContinuityState, reason: ContinuityReason) -> MemoryPlane {
    MemoryPlane::Observed(MemoryContinuity::without_watermark(state, reason).expect("not current"))
}

/// Prepare with `memory`, approve with no task, consent and confirm.
fn ready_observing(device: &Device, memory: MemoryPlane) -> HandoffId {
    ready_observing_task(device, memory, None)
}

/// Prepare with `memory`, approve with `task`, consent and confirm.
fn ready_observing_task(device: &Device, memory: MemoryPlane, task: Option<&str>) -> HandoffId {
    let mut prepared = request(device, &[]);
    prepared.harness = exited(Some(0));
    prepared.memory = memory;
    let id = prepare(&device.ports(), prepared)
        .expect("prepare")
        .preview
        .handoff()
        .clone();
    approve_with_task(&device.ports(), device.repo(), &id, task, &exited(Some(0)))
        .expect("approve");
    consent(device);
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    id
}

/// RSP-001 S4f, S4d: a device with memory sync configured observes at
/// preparation, and its handoff carries the observed plane at envelope 1.2.
#[test]
fn a_configured_sender_publishes_the_observed_plane_at_envelope_1_2() {
    let device = device();
    let plane = observed(ContinuityState::Stale, ContinuityReason::PendingImport);
    let id = ready_observing(&device, plane.clone());
    assert_eq!(sent(&device, &id).memory, plane, "the record keeps it");
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.2"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    let vector = decoded.envelope.fields().vector.clone().expect("vector");
    assert_eq!(vector.memory, plane);
    assert_eq!(
        vector.memory.state(),
        "uncertain",
        "the legacy record stays"
    );
    assert_eq!(vector.memory.reason(), "no-sync-profile");
}

/// A configured device whose reading failed still sends an observed
/// `uncertain` plane with its reason: that is an observation.
#[test]
fn a_configured_sender_whose_reading_failed_publishes_observed_uncertain() {
    let device = device();
    let plane = observed(
        ContinuityState::Uncertain,
        ContinuityReason::StatusUnreadable,
    );
    let id = ready_observing(&device, plane.clone());
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.2"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(
        decoded
            .envelope
            .fields()
            .vector
            .clone()
            .expect("vector")
            .memory,
        plane
    );
}

/// An unconfigured device keeps today's behavior: not observed, 1.1, and
/// no observed record anywhere in the envelope or the stored record.
#[test]
fn an_unconfigured_sender_publishes_not_observed_at_envelope_1_1() {
    let device = device();
    let id = ready_observing(&device, MemoryPlane::NotObserved);
    let record = device.store.load(Role::Sender, &id).expect("record");
    assert!(!record.contains("memory"), "no memory key is journaled");
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.1"), "{text}");
    assert!(!text.contains("memory.observed"), "{text}");
    let decoded = message::decode(&text, &published.commit).expect("decode");
    assert_eq!(
        decoded
            .envelope
            .fields()
            .vector
            .clone()
            .expect("vector")
            .memory,
        MemoryPlane::NotObserved
    );
}

/// A `current` plane keeps its watermark through the journal.
#[test]
fn a_current_plane_round_trips_through_the_sender_record() {
    let device = device();
    let watermark = ChunkId::parse("0a1b2c3d").expect("chunk id");
    let plane = MemoryPlane::Observed(MemoryContinuity::current(watermark));
    let id = ready_observing(&device, plane.clone());
    assert_eq!(sent(&device, &id).memory, plane);
}

/// A journal that names half a plane is corrupt, never read as not observed.
#[test]
fn a_record_naming_half_a_memory_plane_is_corrupt() {
    let device = device();
    let id = ready_observing(
        &device,
        observed(ContinuityState::Stale, ContinuityReason::PendingImport),
    );
    let text = device.store.load(Role::Sender, &id).expect("record");
    assert!(text.contains("memory-state=5:stale\n"), "{text}");
    let without_reason = text.replace("memory-reason=14:pending-import\n", "");
    assert_ne!(without_reason, text, "the reason record was there");
    assert!(SentRecord::decode(&text).is_ok());
    assert!(SentRecord::decode(&without_reason).is_err());
}

/// A sender record written before the memory plane existed (the baseline
/// journal format), verbatim.
const RECORD_BEFORE_THE_MEMORY_PLANE: &str = r"
schema=26:omnifrons.handoff-sent/1.0
handoff=33:20261201T103000Z-b72419d7b3cfccda
agent=7:agent-1
project=40:f86d75faf9faad1a527c831460f6253165306840
state=8:prepared
base=40:f86d75faf9faad1a527c831460f6253165306840
tree=40:095b1ae4031038497b5d882aac447cccb61d2066
manifest-digest=64:f7efabeb2834a26f850f4011d94999c7cbb701da55f85dcc1cc719fcff487440
outbox=17:.omnifrons/outbox
remote=6:origin
approved=4:true
public-confirmed=4:true
ref-created=5:false
pushed=5:false
manifest=226:schema=30:omnifrons.handoff-manifest/1.0
base=40:f86d75faf9faad1a527c831460f6253165306840
tree=40:095b1ae4031038497b5d882aac447cccb61d2066
entry=77:modified tracked 100644 f26b7329b5d3ff6af25fb435443a8bdc6387280e 8 text a.txt

runtime-adapter=7:agent-1
runtime-run=8:exited:0
";

/// The baseline record, with the leading newline of the raw literal removed.
fn baseline_record() -> &'static str {
    RECORD_BEFORE_THE_MEMORY_PLANE.trim_start_matches('\n')
}

/// A record from before the memory plane reads as not observed and
/// re-encodes byte for byte.
#[test]
fn a_record_from_before_the_memory_plane_reads_not_observed_and_round_trips() {
    let text = baseline_record();
    let decoded = SentRecord::decode(text).expect("a baseline record decodes");
    assert_eq!(decoded.memory, MemoryPlane::NotObserved);
    assert_eq!(decoded.encode(), text, "re-encoding is byte-identical");
}

/// Every partial or inconsistent set of memory keys is corrupt; the two
/// whole planes are accepted.
#[test]
fn partial_or_inconsistent_memory_keys_make_a_record_corrupt() {
    let with = |lines: &[&str]| {
        let mut text = baseline_record().to_owned();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    };
    let stale = "memory-state=5:stale";
    let pending = "memory-reason=14:pending-import";
    let current = "memory-state=7:current";
    let published = "memory-reason=19:watermark-published";
    let watermark = "memory-watermark=8:0a1b2c3d";
    assert!(SentRecord::decode(&with(&[stale, pending])).is_ok());
    assert!(SentRecord::decode(&with(&[current, published, watermark])).is_ok());
    for (name, text) in [
        ("state only", with(&[stale])),
        ("reason only", with(&[pending])),
        ("watermark only", with(&[watermark])),
        ("state and watermark", with(&[stale, watermark])),
        ("reason and watermark", with(&[pending, watermark])),
        ("stale with a watermark", with(&[stale, pending, watermark])),
        ("current without a watermark", with(&[current, published])),
        (
            "current with the wrong reason",
            with(&[current, pending, watermark]),
        ),
        (
            "an unknown state token",
            with(&["memory-state=3:foo", pending]),
        ),
        (
            "an invalid watermark",
            with(&[current, published, "memory-watermark=3:xyz"]),
        ),
    ] {
        assert!(SentRecord::decode(&text).is_err(), "{name} must be corrupt");
    }
}

/// A `current` plane is published with its watermark after the journal is
/// the only place it lives.
#[test]
fn a_current_plane_publishes_its_watermark_from_the_journal() {
    let device = device();
    let watermark = ChunkId::parse("0a1b2c3d").expect("chunk id");
    let id = ready_observing(
        &device,
        MemoryPlane::Observed(MemoryContinuity::current(watermark)),
    );
    let published = publish(&device.ports(), device.repo(), &id).expect("publish");
    let text = message_of(&device, &published.commit);
    assert!(text.contains("omnifrons.handoff-envelope/1.2"), "{text}");
    assert!(text.contains("memory.observed.watermark"), "{text}");
}

fn watermark_chunk() -> ChunkId {
    ChunkId::parse("0a1b2c3d").expect("chunk id")
}

/// The receiver's stored text for the pair's handoff.
fn received_text(pair: &Pair) -> String {
    pair.receiver
        .store
        .load(Role::Receiver, &pair.id)
        .expect("received record")
}

/// RSP-001 R9: the preview keeps the sender's watermark in the received
/// record, so the claim can read it locally; a vector without a `current`
/// plane, and a 1.0 handoff, record that there is none.
#[test]
fn the_preview_keeps_the_senders_watermark_in_the_received_record() {
    let current = MemoryPlane::Observed(MemoryContinuity::current(watermark_chunk()));
    let stale = observed(ContinuityState::Stale, ContinuityReason::PendingImport);
    for (memory, old, expected) in [
        (
            current,
            false,
            SenderWatermark::Published(watermark_chunk()),
        ),
        (stale, false, SenderWatermark::Absent),
        (MemoryPlane::NotObserved, false, SenderWatermark::Absent),
        (MemoryPlane::NotObserved, true, SenderWatermark::Absent),
    ] {
        let pair = Pair::observing(None, old, memory.clone());
        pair.preview().expect("preview");
        let record = ReceivedRecord::decode(&received_text(&pair)).expect("decode");
        assert_eq!(record.sender_watermark, expected, "{memory:?} old={old}");
    }
}

/// A received record written before the key existed reads as `Unrecorded`
/// and re-encodes byte for byte; the preview again fills the key in and
/// changes nothing else.
#[test]
fn a_received_record_from_before_the_watermark_reads_unrecorded_and_a_new_preview_fills_it() {
    let current = MemoryPlane::Observed(MemoryContinuity::current(watermark_chunk()));
    let pair = Pair::observing(None, false, current);
    pair.preview().expect("preview");
    let with_key = received_text(&pair);
    assert!(
        with_key.contains("sender-watermark=8:0a1b2c3d\n"),
        "{with_key}"
    );
    let old = with_key.replace("sender-watermark=8:0a1b2c3d\n", "");
    let decoded = ReceivedRecord::decode(&old).expect("an old record decodes");
    assert_eq!(decoded.sender_watermark, SenderWatermark::Unrecorded);
    assert_eq!(
        decoded.encode().expect("encode"),
        old,
        "re-encoding is byte-identical"
    );
    pair.receiver
        .store
        .save(Role::Receiver, &pair.id, &old)
        .expect("store the old record");
    pair.preview().expect("preview again");
    assert_eq!(received_text(&pair), with_key, "only the key was added");
}

/// A preview of a handoff already recorded with its watermark leaves the
/// record byte-identical.
#[test]
fn a_second_preview_leaves_a_recorded_watermark_alone() {
    let current = MemoryPlane::Observed(MemoryContinuity::current(watermark_chunk()));
    let pair = Pair::observing(None, false, current);
    pair.preview().expect("preview");
    let first = received_text(&pair);
    pair.preview().expect("preview again");
    assert_eq!(received_text(&pair), first);
}

/// A damaged key is a corrupt record, never a guess.
#[test]
fn a_damaged_sender_watermark_makes_a_received_record_corrupt() {
    let pair = Pair::observing(None, false, MemoryPlane::NotObserved);
    pair.preview().expect("preview");
    let text = received_text(&pair);
    let absent = "sender-watermark=4:none\n";
    assert!(text.contains(absent), "{text}");
    for bad in ["sender-watermark=3:xyz\n", "sender-watermark=0:\n"] {
        assert!(
            ReceivedRecord::decode(&text.replace(absent, bad)).is_err(),
            "{bad}"
        );
    }
}
