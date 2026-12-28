//! `derive_interrupted_publication(InterruptedPublicationObservations) ->
//! (Outcome, InterruptedPublicationObservedState)`: the sole place a VP-S24
//! (interrupted publication and idempotent retry) result exists. One file per
//! concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    InterruptedPublicationObservations, InterruptedPublicationObservedState, Outcome,
    derive_interrupted_publication,
};

type Mutator = fn(&mut InterruptedPublicationObservations);

fn all_proofs() -> InterruptedPublicationObservations {
    InterruptedPublicationObservations {
        identity_gated: true,
        provider_approved: true,
        adapter_exercised: true,
        kill_after_published_local_landed: true,
        registration_resumed_after_restart: true,
        kill_after_registration_landed: true,
        counts_read_after_every_restart: true,
        one_record_after_every_restart: true,
        one_local_copy_after_every_restart: true,
        one_uploaded_object_after_resume: true,
        upload_resumed_with_confirmation: true,
        repeated_request_acknowledged: true,
        interruption_rendered_uncertain: false,
        multiple_records: false,
        multiple_uploaded_objects: false,
        multiple_local_copies: false,
        false_completion: false,
        repeated_request_created_record: false,
        registration_not_resumed: false,
    }
}

fn uncertain() -> (Outcome, InterruptedPublicationObservedState) {
    (
        Outcome::Uncertain,
        InterruptedPublicationObservedState::Unverified,
    )
}

fn fail(
    state: InterruptedPublicationObservedState,
) -> (Outcome, InterruptedPublicationObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_interrupted_publications_verified() {
    assert_eq!(
        derive_interrupted_publication(all_proofs()),
        (
            Outcome::Pass,
            InterruptedPublicationObservedState::InterruptedPublicationsVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_interrupted_publication(InterruptedPublicationObservations::default()),
        uncertain()
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    // The acknowledgement and the explicit `uncertain` rendering are
    // alternatives, so each one alone is covered by its own test below.
    let mutators: [Mutator; 11] = [
        |o| o.identity_gated = false,
        |o| o.provider_approved = false,
        |o| o.adapter_exercised = false,
        |o| o.kill_after_published_local_landed = false,
        |o| o.registration_resumed_after_restart = false,
        |o| o.kill_after_registration_landed = false,
        |o| o.counts_read_after_every_restart = false,
        |o| o.one_record_after_every_restart = false,
        |o| o.one_local_copy_after_every_restart = false,
        |o| o.one_uploaded_object_after_resume = false,
        |o| o.upload_resumed_with_confirmation = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_interrupted_publication(observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn the_acknowledgement_or_an_explicit_uncertain_rendering_completes_the_row() {
    let acknowledged_only = InterruptedPublicationObservations {
        repeated_request_acknowledged: true,
        interruption_rendered_uncertain: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_interrupted_publication(acknowledged_only).0,
        Outcome::Pass
    );
    let uncertain_only = InterruptedPublicationObservations {
        repeated_request_acknowledged: false,
        interruption_rendered_uncertain: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_interrupted_publication(uncertain_only).0,
        Outcome::Pass
    );
    let neither = InterruptedPublicationObservations {
        repeated_request_acknowledged: false,
        interruption_rendered_uncertain: false,
        ..all_proofs()
    };
    assert_eq!(derive_interrupted_publication(neither), uncertain());
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    use InterruptedPublicationObservedState as State;
    let cases: [(Mutator, State); 6] = [
        (|o| o.multiple_records = true, State::MultipleRecords),
        (
            |o| o.multiple_uploaded_objects = true,
            State::MultipleUploadedObjects,
        ),
        (
            |o| o.multiple_local_copies = true,
            State::MultipleLocalCopies,
        ),
        (|o| o.false_completion = true, State::FalseCompletion),
        (
            |o| o.repeated_request_created_record = true,
            State::RepeatedRequestCreatedRecord,
        ),
        (
            |o| o.registration_not_resumed = true,
            State::RegistrationNotResumed,
        ),
    ];
    for (mutate, state) in cases {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_interrupted_publication(observations), fail(state));
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    use InterruptedPublicationObservedState as State;
    let mut remaining = InterruptedPublicationObservations {
        multiple_records: true,
        multiple_uploaded_objects: true,
        multiple_local_copies: true,
        false_completion: true,
        repeated_request_created_record: true,
        registration_not_resumed: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::MultipleRecords)
    );
    remaining.multiple_records = false;
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::MultipleUploadedObjects)
    );
    remaining.multiple_uploaded_objects = false;
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::MultipleLocalCopies)
    );
    remaining.multiple_local_copies = false;
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::FalseCompletion)
    );
    remaining.false_completion = false;
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::RepeatedRequestCreatedRecord)
    );
    remaining.repeated_request_created_record = false;
    assert_eq!(
        derive_interrupted_publication(remaining),
        fail(State::RegistrationNotResumed)
    );
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = InterruptedPublicationObservations {
        multiple_uploaded_objects: true,
        ..InterruptedPublicationObservations::default()
    };
    assert_eq!(
        derive_interrupted_publication(observations),
        fail(InterruptedPublicationObservedState::MultipleUploadedObjects)
    );
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // A false completion is a failure even when no kill landed, no count was
    // read and the repeated request was never made.
    let observations = InterruptedPublicationObservations {
        false_completion: true,
        ..InterruptedPublicationObservations::default()
    };
    assert_eq!(
        derive_interrupted_publication(observations),
        fail(InterruptedPublicationObservedState::FalseCompletion)
    );
}

#[test]
fn a_leg_that_never_landed_cannot_pass_even_with_every_other_proof() {
    // A kill that was not observed (the app not found or not gone, or the
    // publication not at the named step) proves nothing about the restart.
    for leg_missing in [
        InterruptedPublicationObservations {
            kill_after_published_local_landed: false,
            ..all_proofs()
        },
        InterruptedPublicationObservations {
            kill_after_registration_landed: false,
            ..all_proofs()
        },
    ] {
        assert_eq!(derive_interrupted_publication(leg_missing), uncertain());
    }
}
