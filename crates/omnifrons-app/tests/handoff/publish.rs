//! S5, S10: publish refuses without approval, consent or the public-remote
//! confirmation; it commits the approved tree on the base, creates the
//! local ref create-only, pushes the exact ref, and only then records
//! `published-unverified`. Every step is journaled: an interruption
//! anywhere resumes or ends `uncertain`, never in false completion. A
//! cancel deletes both refs and records `aborted` once.

use omnifrons_app::handoff::message;
use omnifrons_app::handoff::record::{SentRecord, UncertainReason};
use omnifrons_app::handoff::store::Terminal;
use omnifrons_app::handoff::{
    HandoffError, HandoffStoreError, RefCleanup, RemoteRejection, SentItem, SentSummary,
    UnreadableReason, approve, cancel, confirm_public_remote, list_sent, publish,
};
use omnifrons_domain::handoff::ids::{HandoffId, ManagedRef};
use omnifrons_domain::handoff::remote::RemoteUrlError;
use omnifrons_domain::handoff::state::HandoffState;

use crate::support::{
    Device, FakeGit, When, World, absolute, agent, consent, oid, prepared, ready, sent,
};

fn device() -> Device {
    let device = Device::new(FakeGit::new(
        &World::new(),
        &absolute("/work/repo"),
        &[("a.txt", b"a\n")],
    ));
    device.git.write("a.txt", b"changed\n");
    device.git.write("new.txt", b"new\n");
    device
}

fn managed(id: &HandoffId) -> String {
    ManagedRef::new(agent(), id.clone()).to_string()
}

fn remote_ref(
    device: &Device,
    id: &HandoffId,
) -> Option<omnifrons_domain::handoff::ids::GitObjectId> {
    device.git.world.remote.borrow().get(&managed(id)).cloned()
}

#[test]
fn publish_refuses_until_approved_consented_and_confirmed() {
    let device = device();
    let id = prepared(&device, &["new.txt"]).preview.handoff().clone();
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::NotApproved)
    );
    approve(&device.ports(), device.repo(), &id).expect("approve");
    assert!(matches!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::ConsentNeeded(request)) if request.remote == "origin"
    ));
    consent(&device);
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::PublicRemoteNotConfirmed)
    );
    assert_eq!(sent(&device, &id).state, HandoffState::Prepared);
    for write in ["create_commit", "create_ref", "push"] {
        assert_eq!(device.git.count(write), 0, "{write}");
    }
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    publish(&device.ports(), device.repo(), &id).expect("publish");
}

#[test]
fn publish_commits_the_approved_tree_pushes_the_exact_ref_and_carries_the_envelope() {
    let device = device();
    let id = ready(&device, &["new.txt"]);
    let record = sent(&device, &id);

    let published = publish(&device.ports(), device.repo(), &id).expect("publish");

    assert_eq!(published.state, HandoffState::PublishedUnverified);
    assert_eq!(published.managed_ref.to_string(), managed(&id));
    let commit = published.commit.clone();
    assert_eq!(remote_ref(&device, &id), Some(commit.clone()));
    assert_eq!(device.git.refs.borrow().get(&managed(&id)), Some(&commit));
    let facts = device.git.world.commits.borrow()[&commit].clone();
    assert_eq!(&facts.tree, record.binding.tree());
    assert_eq!(facts.parents, [record.binding.base().clone()]);
    let decoded = message::decode(&facts.message, &commit).expect("handoff message");
    let fields = decoded.envelope.fields();
    assert_eq!(fields.handoff, id);
    assert_eq!(fields.agent, agent());
    assert_eq!(fields.project, record.project);
    assert_eq!(&fields.base, record.binding.base());
    assert_eq!(fields.commit, commit);
    assert_eq!(&fields.manifest, record.binding.manifest());
    assert_eq!(decoded.manifest, record.manifest);
    // No raw path, no consent configuration, no approval in the message.
    let raw = device.repo().display().to_string();
    assert!(!facts.message.contains(&raw), "{raw}");
    assert!(!facts.message.contains("credential.helper"));
    assert!(!facts.message.contains("approved"));
    let record = sent(&device, &id);
    assert_eq!(record.state, HandoffState::PublishedUnverified);
    assert!(record.ref_created && record.pushed);
    assert_eq!(record.commit, Some(commit));
    // Publishing again acknowledges it and pushes nothing more.
    assert_eq!(publish(&device.ports(), device.repo(), &id), Ok(published));
    assert_eq!(device.git.count("push"), 1);
}

/// After a failed publish, nothing claims completion, and the next call
/// finishes it with the ref on the remote.
fn assert_resumes(device: &Device, id: &HandoffId) {
    let failed = sent(device, id);
    assert_ne!(failed.state, HandoffState::PublishedUnverified);
    let published = publish(&device.ports(), device.repo(), id).expect("resumed");
    let record = sent(device, id);
    assert_eq!(record.state, HandoffState::PublishedUnverified);
    assert_eq!(remote_ref(device, id), Some(published.commit.clone()));
    assert_eq!(record.commit, Some(published.commit));
}

#[test]
fn a_failure_at_any_git_step_resumes_without_false_completion() {
    for (operation, when, commits) in [
        ("create_commit", When::Before, 1),
        ("create_commit", When::After, 2),
        ("create_ref", When::Before, 1),
        ("create_ref", When::After, 1),
        ("push", When::Before, 1),
        ("push", When::After, 1),
    ] {
        let device = device();
        let id = ready(&device, &["new.txt"]);
        device.git.fail_once(operation, when);
        let error = publish(&device.ports(), device.repo(), &id).expect_err(operation);
        assert!(
            matches!(error, HandoffError::Git(_)),
            "{operation} {when:?}: {error:?}"
        );
        assert_eq!(sent(&device, &id).state, HandoffState::PublicationPending);
        let landed = (operation, when) == ("push", When::After);
        assert_eq!(
            remote_ref(&device, &id).is_some(),
            landed,
            "{operation} {when:?}"
        );
        assert_resumes(&device, &id);
        // Commit objects made, the base's aside: a lost answer costs one.
        let made = device.git.world.commits_made.get() - 1;
        assert_eq!(made, commits, "{operation} {when:?}");
    }
}

#[test]
fn a_journal_write_lost_at_any_step_resumes_without_false_completion() {
    // prepare, approve and confirm save three times; publish saves five.
    for save in 4..=8 {
        let device = device();
        let id = ready(&device, &["new.txt"]);
        assert_eq!(device.store.saves.get(), 3);
        device.store.fail_save_at.set(Some(save));
        let error = publish(&device.ports(), device.repo(), &id).expect_err("lost write");
        assert!(
            matches!(error, HandoffError::Store(_)),
            "save {save}: {error:?}"
        );
        assert_eq!(remote_ref(&device, &id).is_some(), save >= 7, "save {save}");
        assert_resumes(&device, &id);
    }
}

#[test]
fn a_ref_already_elsewhere_makes_the_handoff_uncertain() {
    // The local managed ref names another commit.
    let device = device();
    let id = ready(&device, &["new.txt"]);
    let other = oid("commit", b"someone else");
    device
        .git
        .refs
        .borrow_mut()
        .insert(managed(&id), other.clone());
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::Uncertain(UncertainReason::LocalRefElsewhere))
    );
    let record = sent(&device, &id);
    assert_eq!(
        (record.state, record.reason),
        (
            HandoffState::Uncertain,
            Some(UncertainReason::LocalRefElsewhere)
        )
    );
    assert_eq!(device.git.count("push"), 0);
    assert_eq!(
        device.git.refs.borrow().get(&managed(&id)),
        Some(&other),
        "left alone"
    );
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::WrongState(HandoffState::Uncertain))
    );

    // The remote managed ref names another commit.
    let device = self::device();
    let id = ready(&device, &["new.txt"]);
    device
        .git
        .world
        .remote
        .borrow_mut()
        .insert(managed(&id), other.clone());
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::Uncertain(UncertainReason::RemoteRefElsewhere))
    );
    assert_eq!(sent(&device, &id).state, HandoffState::Uncertain);
    assert_eq!(remote_ref(&device, &id), Some(other));
}

#[test]
fn a_disallowed_second_push_url_refuses_the_publish_before_any_write() {
    let device = device();
    let id = ready(&device, &["new.txt"]);
    *device.git.more_push_urls.borrow_mut() = vec!["/srv/git/p.git".into()];
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::RemoteRefused(RemoteUrlError::LocalPath))
    );
    assert_eq!(sent(&device, &id).state, HandoffState::Prepared);
    for write in ["create_commit", "create_ref", "push"] {
        assert_eq!(device.git.count(write), 0, "{write}");
    }
}

#[test]
fn a_refused_push_keeps_the_local_ref_and_manifest_for_a_retry() {
    let device = device();
    let id = ready(&device, &["new.txt"]);
    let refusal = RemoteRejection::Refused("hook declined".into());
    device.git.reject_once("push", refusal.clone());
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::PushRejected(refusal))
    );
    let record = sent(&device, &id);
    assert_eq!(record.state, HandoffState::PublicationPending);
    assert!(record.ref_created && !record.pushed);
    let commit = record.commit.clone().expect("commit kept");
    assert_eq!(device.git.refs.borrow().get(&managed(&id)), Some(&commit));
    assert!(!record.manifest.entries().is_empty());
    assert_eq!(remote_ref(&device, &id), None);
    let published = publish(&device.ports(), device.repo(), &id).expect("retry");
    assert_eq!(published.commit, commit);
}

#[test]
fn cancel_deletes_both_refs_and_records_aborted_once() {
    let device = device();
    let id = ready(&device, &["new.txt"]);
    publish(&device.ports(), device.repo(), &id).expect("publish");

    let cancelled = cancel(&device.ports(), device.repo(), &id).expect("cancel");

    assert_eq!(cancelled.remote_ref, RefCleanup::Deleted);
    assert_eq!(cancelled.local_ref, RefCleanup::Deleted);
    assert_eq!(remote_ref(&device, &id), None);
    assert!(device.git.refs.borrow().is_empty());
    let key = ("sent", id.clone());
    assert_eq!(
        device.store.terminals.borrow().get(&key),
        Some(&Terminal::Aborted)
    );
    assert_eq!(
        publish(&device.ports(), device.repo(), &id),
        Err(HandoffError::Concluded(Terminal::Aborted))
    );
    // Acknowledged again, with nothing left to delete.
    let again = cancel(&device.ports(), device.repo(), &id).expect("again");
    assert_eq!(
        (again.local_ref, again.remote_ref),
        (RefCleanup::Absent, RefCleanup::Absent)
    );
    assert_eq!(device.git.count("delete_remote_ref"), 1);
}

#[test]
fn a_remote_refusal_other_than_a_stale_lease_fails_the_cancel_and_records_nothing() {
    let device = device();
    let id = ready(&device, &["new.txt"]);
    publish(&device.ports(), device.repo(), &id).expect("publish");
    device.git.reject_once(
        "delete_remote_ref",
        RemoteRejection::Refused("hook declined".to_string()),
    );

    assert_eq!(
        cancel(&device.ports(), device.repo(), &id),
        Err(HandoffError::PushRejected(RemoteRejection::Refused(
            "hook declined".to_string()
        )))
    );
    assert!(
        remote_ref(&device, &id).is_some(),
        "the published ref stays"
    );
    let key = ("sent", id.clone());
    assert_eq!(device.store.terminals.borrow().get(&key), None);

    let retried = cancel(&device.ports(), device.repo(), &id).expect("retry");
    assert_eq!(retried.remote_ref, RefCleanup::Deleted);
    assert_eq!(remote_ref(&device, &id), None);
    assert_eq!(
        device.store.terminals.borrow().get(&key),
        Some(&Terminal::Aborted)
    );
}

#[test]
fn cancel_before_any_commit_touches_no_remote() {
    let device = device();
    let id = prepared(&device, &[]).preview.handoff().clone();
    let cancelled = cancel(&device.ports(), device.repo(), &id).expect("cancel");
    assert_eq!(
        (cancelled.local_ref, cancelled.remote_ref),
        (RefCleanup::Absent, RefCleanup::Absent)
    );
    assert_eq!(
        device.git.count("delete_remote_ref") + device.git.count("remote_config"),
        0
    );
    assert_eq!(
        approve(&device.ports(), device.repo(), &id),
        Err(HandoffError::Concluded(Terminal::Aborted))
    );
}

#[test]
fn the_sent_list_shows_every_handoff_of_the_project_with_its_state() {
    let device = device();
    let published = ready(&device, &["new.txt"]);
    publish(&device.ports(), device.repo(), &published).expect("publish");
    let aborted = prepared(&device, &[]).preview.handoff().clone();
    cancel(&device.ports(), device.repo(), &aborted).expect("cancel");
    let pending = prepared(&device, &[]).preview.handoff().clone();
    // Another project's handoff on the same device is not listed.
    let elsewhere = Device::new(FakeGit::new(
        &World::new(),
        &absolute("/work/other"),
        &[("b", b"b")],
    ));
    let foreign = prepared(&elsewhere, &[]).preview.handoff().clone();
    let text = crate::support::sent(&elsewhere, &foreign).encode();
    device
        .store
        .records
        .borrow_mut()
        .insert(("sent", foreign), text);

    let list = ready_sent(list_sent(&device.ports(), device.repo()).expect("list"));

    let states: Vec<(HandoffId, HandoffState)> =
        list.iter().map(|s| (s.handoff.clone(), s.state)).collect();
    let mut expected = vec![
        (published.clone(), HandoffState::PublishedUnverified),
        (aborted, HandoffState::Aborted),
        (pending, HandoffState::Prepared),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(states, expected);
    let entry = list
        .iter()
        .find(|s| s.handoff == published)
        .expect("published");
    assert!(entry.commit.is_some());
    assert_eq!(entry.created_unix_seconds, crate::support::NOW);
}

/// The sent list's rows, every one of them readable.
fn ready_sent(items: Vec<SentItem>) -> Vec<SentSummary> {
    items
        .into_iter()
        .map(|item| match item {
            SentItem::Ready(summary) => summary,
            SentItem::Unreadable(entry) => panic!("unexpected unreadable entry {entry:?}"),
        })
        .collect()
}

/// Three prepared handoffs in one project, ascending by id.
fn three_sent(device: &Device) -> [HandoffId; 3] {
    let mut ids = [
        prepared(device, &[]).preview.handoff().clone(),
        prepared(device, &[]).preview.handoff().clone(),
        prepared(device, &[]).preview.handoff().clone(),
    ];
    ids.sort();
    ids
}

/// The unreadable rows, with the reason each one gives.
fn unreadable_rows(items: &[SentItem]) -> Vec<(HandoffId, UnreadableReason)> {
    items
        .iter()
        .filter_map(|item| match item {
            SentItem::Unreadable(entry) => Some((entry.handoff.clone(), entry.reason)),
            SentItem::Ready(_) => None,
        })
        .collect()
}

#[test]
fn a_corrupt_sent_record_is_a_row_of_its_own_and_the_others_still_list() {
    let device = device();
    let ids = three_sent(&device);
    device
        .store
        .records
        .borrow_mut()
        .insert(("sent", ids[1].clone()), "not a record".to_owned());

    let items = list_sent(&device.ports(), device.repo()).expect("list");

    assert_eq!(items.len(), 3);
    assert_eq!(
        unreadable_rows(&items),
        vec![(ids[1].clone(), UnreadableReason::RecordUnreadable)]
    );
    let listed: Vec<HandoffId> = items
        .iter()
        .map(|item| match item {
            SentItem::Ready(summary) => summary.handoff.clone(),
            SentItem::Unreadable(entry) => entry.handoff.clone(),
        })
        .collect();
    assert_eq!(listed, ids);
}

#[test]
fn a_load_failure_and_a_terminal_failure_each_give_an_unreadable_row() {
    let device = device();
    let ids = three_sent(&device);
    device
        .store
        .load_failures
        .borrow_mut()
        .insert(ids[0].clone(), HandoffStoreError::Unavailable);
    device
        .store
        .terminal_failures
        .borrow_mut()
        .insert(ids[2].clone(), HandoffStoreError::Unavailable);

    let items = list_sent(&device.ports(), device.repo()).expect("list");

    assert_eq!(items.len(), 3);
    // The store failed to answer: not the same as a record that is bad.
    assert_eq!(
        unreadable_rows(&items),
        vec![
            (ids[0].clone(), UnreadableReason::StoreUnavailable),
            (ids[2].clone(), UnreadableReason::StoreUnavailable)
        ]
    );
    assert!(matches!(&items[1], SentItem::Ready(s) if s.handoff == ids[1]));
}

#[test]
fn a_malformed_file_is_a_content_failure_not_a_store_failure() {
    let device = device();
    let ids = three_sent(&device);
    device
        .store
        .load_failures
        .borrow_mut()
        .insert(ids[0].clone(), HandoffStoreError::Malformed);
    device
        .store
        .terminal_failures
        .borrow_mut()
        .insert(ids[2].clone(), HandoffStoreError::Malformed);

    let items = list_sent(&device.ports(), device.repo()).expect("list");

    assert_eq!(
        unreadable_rows(&items),
        vec![
            (ids[0].clone(), UnreadableReason::RecordUnreadable),
            (ids[2].clone(), UnreadableReason::RecordUnreadable)
        ]
    );
}

#[test]
fn another_projects_sent_record_is_skipped_readable_or_not() {
    let device = device();
    let ids = three_sent(&device);
    let elsewhere = Device::new(FakeGit::new(
        &World::new(),
        &absolute("/work/other"),
        &[("b", b"b")],
    ));
    let foreign = prepared(&elsewhere, &[]).preview.handoff().clone();
    let text = sent(&elsewhere, &foreign).encode();
    // Its project line stays readable, but the rest of the record does not.
    let damaged = text.replace(":prepared\n", ":prepaxxx\n");
    assert_ne!(damaged, text);
    assert!(SentRecord::decode(&damaged).is_err());
    device
        .store
        .records
        .borrow_mut()
        .insert(("sent", foreign.clone()), damaged);
    let readable_foreign = prepared(&elsewhere, &[]).preview.handoff().clone();
    device.store.records.borrow_mut().insert(
        ("sent", readable_foreign.clone()),
        sent(&elsewhere, &readable_foreign).encode(),
    );

    let items = list_sent(&device.ports(), device.repo()).expect("list");

    assert_eq!(items.len(), 3);
    assert!(unreadable_rows(&items).is_empty());
    for id in ids {
        assert!(
            items
                .iter()
                .any(|item| matches!(item, SentItem::Ready(s) if s.handoff == id))
        );
    }
}
