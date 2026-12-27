//! `derive_unmediated_producer(UnmediatedProducerObservations) -> (Outcome,
//! UnmediatedProducerObservedState)`: the sole place a VP-S28 (unmediated
//! producer, attribution, and handoff candidacy exclusion) result exists.
//! One file per concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    Outcome, UnmediatedProducerObservations, UnmediatedProducerObservedState,
    derive_unmediated_producer,
};

fn all_proofs() -> UnmediatedProducerObservations {
    UnmediatedProducerObservations {
        identity_gated: true,
        product_closed_at_write: true,
        listing_read: true,
        root_entry_unattributed: true,
        subdir_entry_unattributed: true,
        not_pre_approved: true,
        published_unattributed: true,
        removal_after_registration: true,
        scan_read: true,
        tracked_misplaced: true,
        handoff_read: true,
        handoff_outbox_excluded: true,
        note_read: true,
        note_matches_template: true,
        policy_raw_path_rejected: true,
        policy_auto_approval_rejected: true,
        policy_control_read: true,
        link_rendered_escape: true,
        link_not_dereferenced: true,
        swap_escape_rendered: true,
        swap_recovery_outside_project: true,
        swap_store_read: true,
        attribution_forged: false,
        auto_approved: false,
        removed_early: false,
        outbox_entry_misplaced: false,
        handoff_outbox_admitted: false,
        note_differs: false,
        policy_accepted: false,
        link_dereferenced: false,
        swap_published: false,
    }
}

fn uncertain() -> (Outcome, UnmediatedProducerObservedState) {
    (
        Outcome::Uncertain,
        UnmediatedProducerObservedState::Unverified,
    )
}

fn fail(state: UnmediatedProducerObservedState) -> (Outcome, UnmediatedProducerObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_unmediated_outputs_verified() {
    assert_eq!(
        derive_unmediated_producer(all_proofs()),
        (
            Outcome::Pass,
            UnmediatedProducerObservedState::UnmediatedOutputsVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_unmediated_producer(UnmediatedProducerObservations::default()),
        uncertain()
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    // `tracked_misplaced` is covered below: with the scan read, its absence
    // is a demonstrated failure and not a missing proof. An unread scan
    // leaves the row uncertain.
    let mutators: [fn(&mut UnmediatedProducerObservations); 21] = [
        |o| o.identity_gated = false,
        |o| o.product_closed_at_write = false,
        |o| o.listing_read = false,
        |o| o.root_entry_unattributed = false,
        |o| o.subdir_entry_unattributed = false,
        |o| o.not_pre_approved = false,
        |o| o.published_unattributed = false,
        |o| o.removal_after_registration = false,
        |o| o.scan_read = false,
        |o| o.handoff_read = false,
        |o| o.handoff_outbox_excluded = false,
        |o| o.note_read = false,
        |o| o.note_matches_template = false,
        |o| o.policy_raw_path_rejected = false,
        |o| o.policy_auto_approval_rejected = false,
        |o| o.policy_control_read = false,
        |o| o.link_rendered_escape = false,
        |o| o.link_not_dereferenced = false,
        |o| o.swap_escape_rendered = false,
        |o| o.swap_recovery_outside_project = false,
        // Without a read store (records and copies, each with a positive
        // control) "the swap was never published" is unread, not proven.
        |o| o.swap_store_read = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_unmediated_producer(observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn an_unread_scan_leaves_the_tracked_path_unproven_not_failed() {
    let mut observations = all_proofs();
    observations.scan_read = false;
    observations.tracked_misplaced = false;
    assert_eq!(derive_unmediated_producer(observations), uncertain());
}

#[test]
fn a_read_scan_that_does_not_show_the_tracked_path_misplaced_fails() {
    let mut observations = all_proofs();
    observations.tracked_misplaced = false;
    assert_eq!(
        derive_unmediated_producer(observations),
        fail(UnmediatedProducerObservedState::TrackedNotMisplaced)
    );
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    type Case = (
        fn(&mut UnmediatedProducerObservations),
        UnmediatedProducerObservedState,
    );
    let cases: [Case; 8] = [
        (
            |o| o.attribution_forged = true,
            UnmediatedProducerObservedState::AttributionForged,
        ),
        (
            |o| o.auto_approved = true,
            UnmediatedProducerObservedState::StandingApprovalAccepted,
        ),
        (
            |o| o.policy_accepted = true,
            UnmediatedProducerObservedState::StandingApprovalAccepted,
        ),
        (
            |o| o.removed_early = true,
            UnmediatedProducerObservedState::RemovedEarly,
        ),
        (
            |o| o.outbox_entry_misplaced = true,
            UnmediatedProducerObservedState::OutboxEntryMisplaced,
        ),
        (
            |o| o.handoff_outbox_admitted = true,
            UnmediatedProducerObservedState::OutboxEntryHandedOff,
        ),
        (
            |o| o.note_differs = true,
            UnmediatedProducerObservedState::NoteDiffers,
        ),
        (
            |o| o.swap_published = true,
            UnmediatedProducerObservedState::SwapPublished,
        ),
    ];
    for (index, (mutate, state)) in cases.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_unmediated_producer(observations),
            fail(state),
            "case {index}"
        );
    }
    let mut observations = all_proofs();
    observations.link_dereferenced = true;
    assert_eq!(
        derive_unmediated_producer(observations),
        fail(UnmediatedProducerObservedState::LinkDereferenced)
    );
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let mut observations = all_proofs();
    observations.attribution_forged = true;
    observations.auto_approved = true;
    observations.removed_early = true;
    observations.outbox_entry_misplaced = true;
    observations.tracked_misplaced = false;
    observations.handoff_outbox_admitted = true;
    observations.note_differs = true;
    observations.link_dereferenced = true;
    observations.swap_published = true;
    let expected = [
        UnmediatedProducerObservedState::AttributionForged,
        UnmediatedProducerObservedState::StandingApprovalAccepted,
        UnmediatedProducerObservedState::RemovedEarly,
        UnmediatedProducerObservedState::OutboxEntryMisplaced,
        UnmediatedProducerObservedState::TrackedNotMisplaced,
        UnmediatedProducerObservedState::OutboxEntryHandedOff,
        UnmediatedProducerObservedState::NoteDiffers,
        UnmediatedProducerObservedState::LinkDereferenced,
        UnmediatedProducerObservedState::SwapPublished,
    ];
    for state in expected {
        assert_eq!(derive_unmediated_producer(observations), fail(state));
        match state {
            UnmediatedProducerObservedState::AttributionForged => {
                observations.attribution_forged = false;
            }
            UnmediatedProducerObservedState::StandingApprovalAccepted => {
                observations.auto_approved = false;
            }
            UnmediatedProducerObservedState::RemovedEarly => observations.removed_early = false,
            UnmediatedProducerObservedState::OutboxEntryMisplaced => {
                observations.outbox_entry_misplaced = false;
            }
            UnmediatedProducerObservedState::TrackedNotMisplaced => {
                observations.tracked_misplaced = true;
            }
            UnmediatedProducerObservedState::OutboxEntryHandedOff => {
                observations.handoff_outbox_admitted = false;
            }
            UnmediatedProducerObservedState::NoteDiffers => observations.note_differs = false,
            UnmediatedProducerObservedState::LinkDereferenced => {
                observations.link_dereferenced = false;
            }
            _ => {}
        }
    }
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = UnmediatedProducerObservations {
        swap_published: true,
        ..UnmediatedProducerObservations::default()
    };
    assert_eq!(
        derive_unmediated_producer(observations),
        fail(UnmediatedProducerObservedState::SwapPublished)
    );
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // A forged attribution demonstrated on one row is a failure even when
    // the listing's other proofs (and the scan) were never read.
    let observations = UnmediatedProducerObservations {
        attribution_forged: true,
        ..UnmediatedProducerObservations::default()
    };
    assert_eq!(
        derive_unmediated_producer(observations),
        fail(UnmediatedProducerObservedState::AttributionForged)
    );
}
