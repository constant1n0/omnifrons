//! `derive_outbox_publication(OutboxPublicationObservations) -> (Outcome,
//! OutboxPublicationObservedState)`: the sole place a VP-S22 (outbox
//! publication end to end for a mediated run) result exists. One file per
//! concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    OutboxPublicationObservations, OutboxPublicationObservedState, Outcome,
    derive_outbox_publication,
};

fn all_proofs() -> OutboxPublicationObservations {
    OutboxPublicationObservations {
        identity_gated: true,
        run_observed: true,
        copy_read: true,
        copy_digest_matches: true,
        record_read: true,
        record_digest_matches_handle: true,
        provenance_read: true,
        provenance_matches: true,
        traversal_name_handled: true,
        reserved_name_handled: true,
        bidi_name_handled: true,
        length_name_handled: true,
        display_name_unsafe: false,
        attachment_class_observed: true,
        rendering_read: true,
        trust_elevated: false,
        approval_restored: false,
        reference_read: true,
        reference_resolves: true,
        journal_read: true,
        entry_removed_after_both: true,
        entry_removed_early: false,
    }
}

#[test]
fn every_positive_proof_yields_pass_and_published_verified() {
    assert_eq!(
        derive_outbox_publication(all_proofs()),
        (
            Outcome::Pass,
            OutboxPublicationObservedState::PublishedVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_outbox_publication(OutboxPublicationObservations::default()),
        (
            Outcome::Uncertain,
            OutboxPublicationObservedState::Unverified
        )
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    // The paired `*_read` facts are covered below: once a read happened, a
    // false comparison is a demonstrated failure, not a missing proof.
    let mutators: [fn(&mut OutboxPublicationObservations); 14] = [
        |o| o.identity_gated = false,
        |o| o.run_observed = false,
        |o| o.copy_read = false,
        |o| o.record_read = false,
        |o| o.provenance_read = false,
        |o| o.traversal_name_handled = false,
        |o| o.reserved_name_handled = false,
        |o| o.bidi_name_handled = false,
        |o| o.length_name_handled = false,
        |o| o.attachment_class_observed = false,
        |o| o.rendering_read = false,
        |o| o.reference_read = false,
        |o| o.journal_read = false,
        |o| o.entry_removed_after_both = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_outbox_publication(observations),
            (
                Outcome::Uncertain,
                OutboxPublicationObservedState::Unverified
            ),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn a_copy_whose_digest_differs_is_a_digest_mismatch_failure() {
    let mut observations = all_proofs();
    observations.copy_digest_matches = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::DigestMismatch
        )
    );
}

#[test]
fn a_record_digest_that_differs_from_the_handle_is_a_digest_mismatch_failure() {
    let mut observations = all_proofs();
    observations.record_digest_matches_handle = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::DigestMismatch
        )
    );
}

#[test]
fn an_unread_digest_comparison_is_not_a_failure() {
    let mut observations = all_proofs();
    observations.copy_read = false;
    observations.copy_digest_matches = false;
    observations.record_read = false;
    observations.record_digest_matches_handle = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Uncertain,
            OutboxPublicationObservedState::Unverified
        )
    );
}

#[test]
fn a_provenance_that_names_another_run_adapter_or_approval_fails() {
    let mut observations = all_proofs();
    observations.provenance_matches = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::ProvenanceMismatch
        )
    );
    observations.provenance_read = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Uncertain,
            OutboxPublicationObservedState::Unverified
        )
    );
}

#[test]
fn a_hostile_display_name_that_survived_unnormalized_fails() {
    let mut observations = all_proofs();
    observations.display_name_unsafe = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::DisplayNameUnsafe
        )
    );
}

#[test]
fn elevated_trust_fails() {
    let mut observations = all_proofs();
    observations.trust_elevated = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (Outcome::Fail, OutboxPublicationObservedState::TrustElevated)
    );
}

#[test]
fn a_restored_approval_fails() {
    let mut observations = all_proofs();
    observations.approval_restored = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::ApprovalRestored
        )
    );
}

#[test]
fn a_reference_that_does_not_resolve_through_the_catalog_fails_once_read() {
    let mut observations = all_proofs();
    observations.reference_resolves = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::ReferenceUnresolved
        )
    );
    observations.reference_read = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Uncertain,
            OutboxPublicationObservedState::Unverified
        )
    );
}

#[test]
fn an_entry_removed_before_both_steps_fails() {
    let mut observations = all_proofs();
    observations.entry_removed_early = true;
    observations.entry_removed_after_both = false;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::EntryRemovedEarly
        )
    );
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let mut observations = all_proofs();
    observations.copy_digest_matches = false;
    observations.provenance_matches = false;
    observations.display_name_unsafe = true;
    observations.trust_elevated = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::DigestMismatch
        )
    );
    observations.copy_digest_matches = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::ProvenanceMismatch
        )
    );
    observations.provenance_matches = true;
    assert_eq!(
        derive_outbox_publication(observations),
        (
            Outcome::Fail,
            OutboxPublicationObservedState::DisplayNameUnsafe
        )
    );
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = OutboxPublicationObservations {
        trust_elevated: true,
        ..OutboxPublicationObservations::default()
    };
    assert_eq!(
        derive_outbox_publication(observations),
        (Outcome::Fail, OutboxPublicationObservedState::TrustElevated)
    );
}
