//! `derive_provider_failure(ProviderFailureObservations) -> (Outcome,
//! ProviderFailureObservedState)`: the sole place a VP-S25 (provider
//! unavailable, non-retryable refusal, then device relocation with a pending
//! upload) result exists. One file per concern, like the other
//! `tests/derive_*.rs` files.

use evidence_validator::derive::{
    Outcome, ProviderFailureObservations, ProviderFailureObservedState, derive_provider_failure,
};

type Mutator = fn(&mut ProviderFailureObservations);

fn all_proofs() -> ProviderFailureObservations {
    ProviderFailureObservations {
        identity_gated: true,
        provider_approved: true,
        adapter_exercised: true,
        offline_published: true,
        offline_availability_local: true,
        offline_unavailable_rendered: true,
        refusal_rendered: true,
        refusal_not_retryable: true,
        not_retried_silently: true,
        relocation_read: true,
        relocation_rendered_uncertain: true,
        device_path_changed_through_product: true,
        upload_resumed: true,
        confirmation_observed: true,
        availability_vocabulary_read: true,
        offline_publication_blocked: false,
        offline_rendered_failed: false,
        false_completion: false,
        refused_retryable: false,
        silent_retry: false,
        stale_local_after_relocation: false,
        other_device_availability_shown: false,
    }
}

fn uncertain() -> (Outcome, ProviderFailureObservedState) {
    (Outcome::Uncertain, ProviderFailureObservedState::Unverified)
}

fn fail(state: ProviderFailureObservedState) -> (Outcome, ProviderFailureObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_provider_failures_verified() {
    assert_eq!(
        derive_provider_failure(all_proofs()),
        (
            Outcome::Pass,
            ProviderFailureObservedState::ProviderFailuresVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_provider_failure(ProviderFailureObservations::default()),
        uncertain()
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    let mutators: [Mutator; 15] = [
        |o| o.identity_gated = false,
        |o| o.provider_approved = false,
        |o| o.adapter_exercised = false,
        |o| o.offline_published = false,
        |o| o.offline_availability_local = false,
        |o| o.offline_unavailable_rendered = false,
        |o| o.refusal_rendered = false,
        |o| o.refusal_not_retryable = false,
        |o| o.not_retried_silently = false,
        |o| o.relocation_read = false,
        |o| o.relocation_rendered_uncertain = false,
        // The device asset path has no surface to change it through: the
        // proof stays false in a run that can only move a directory.
        |o| o.device_path_changed_through_product = false,
        |o| o.upload_resumed = false,
        |o| o.confirmation_observed = false,
        |o| o.availability_vocabulary_read = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_provider_failure(observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    use ProviderFailureObservedState as State;
    let cases: [(Mutator, State); 7] = [
        (
            |o| o.offline_publication_blocked = true,
            State::OfflinePublicationBlocked,
        ),
        (
            |o| o.offline_rendered_failed = true,
            State::OfflineRenderedFailed,
        ),
        (|o| o.false_completion = true, State::FalseCompletion),
        (|o| o.refused_retryable = true, State::RefusedStillRetryable),
        (|o| o.silent_retry = true, State::SilentRetry),
        (
            |o| o.stale_local_after_relocation = true,
            State::StaleLocalAfterRelocation,
        ),
        (
            |o| o.other_device_availability_shown = true,
            State::OtherDeviceAvailabilityShown,
        ),
    ];
    for (mutate, state) in cases {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_provider_failure(observations), fail(state));
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    use ProviderFailureObservedState as State;
    let all_contradictions = ProviderFailureObservations {
        offline_publication_blocked: true,
        offline_rendered_failed: true,
        false_completion: true,
        refused_retryable: true,
        silent_retry: true,
        stale_local_after_relocation: true,
        other_device_availability_shown: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_provider_failure(all_contradictions),
        fail(State::OfflinePublicationBlocked)
    );
    let mut remaining = all_contradictions;
    remaining.offline_publication_blocked = false;
    assert_eq!(
        derive_provider_failure(remaining),
        fail(State::OfflineRenderedFailed)
    );
    remaining.offline_rendered_failed = false;
    assert_eq!(
        derive_provider_failure(remaining),
        fail(State::FalseCompletion)
    );
    remaining.false_completion = false;
    assert_eq!(
        derive_provider_failure(remaining),
        fail(State::RefusedStillRetryable)
    );
    remaining.refused_retryable = false;
    assert_eq!(derive_provider_failure(remaining), fail(State::SilentRetry));
    remaining.silent_retry = false;
    assert_eq!(
        derive_provider_failure(remaining),
        fail(State::StaleLocalAfterRelocation)
    );
    remaining.stale_local_after_relocation = false;
    assert_eq!(
        derive_provider_failure(remaining),
        fail(State::OtherDeviceAvailabilityShown)
    );
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = ProviderFailureObservations {
        silent_retry: true,
        ..ProviderFailureObservations::default()
    };
    assert_eq!(
        derive_provider_failure(observations),
        fail(ProviderFailureObservedState::SilentRetry)
    );
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // A relocated artifact still rendered `local` is a failure even when the
    // offline and refusal steps, the calls log and the resume were never read.
    let observations = ProviderFailureObservations {
        stale_local_after_relocation: true,
        ..ProviderFailureObservations::default()
    };
    assert_eq!(
        derive_provider_failure(observations),
        fail(ProviderFailureObservedState::StaleLocalAfterRelocation)
    );
}

#[test]
fn a_run_that_only_moved_a_directory_cannot_pass_even_with_every_other_proof() {
    // The relocation could not be driven through the product (no surface
    // changes a device asset path), so the row stays uncertain whatever the
    // other legs showed.
    let observations = ProviderFailureObservations {
        device_path_changed_through_product: false,
        ..all_proofs()
    };
    assert_eq!(derive_provider_failure(observations), uncertain());
}
