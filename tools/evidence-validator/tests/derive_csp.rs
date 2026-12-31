//! `derive_csp(Stage, CspObservations) -> (Outcome, CspObservedState)`: the
//! sole place a VP-S1 (CSP baseline) result exists. A separate file from
//! `tests/derive.rs` (VP-S6), mirroring this crate's one-file-per-concern
//! convention (`tests/v1_mandatory_fields.rs`, `tests/v2_result_vocabulary.rs`, ...).

use evidence_validator::derive::{CspObservations, CspObservedState, Outcome, Stage, derive_csp};

type Mutator = fn(&mut CspObservations);

const STAGES: [Stage; 2] = [Stage::PreAlpha, Stage::Alpha];

fn all_positive() -> CspObservations {
    CspObservations {
        identity_gated: true,
        location_scheme_is_app_protocol: true,
        inline_script_violation: true,
        inline_script_ran: false,
        external_fetch_violation: true,
        external_fetch_resolved: false,
        framed_context_violation: true,
        policy_dump_captured: true,
        third_party_surface_exercised: true,
    }
}

/// Every proof except the leg that runs in the alpha stage on Linux (the
/// third-party app surface).
fn pre_alpha_positive() -> CspObservations {
    CspObservations {
        third_party_surface_exercised: false,
        ..all_positive()
    }
}

/// Every positive proof the pre-alpha still requires.
const NON_MOVED_PROOFS: [Mutator; 6] = [
    |o| o.identity_gated = false,
    |o| o.location_scheme_is_app_protocol = false,
    |o| o.inline_script_violation = false,
    |o| o.external_fetch_violation = false,
    |o| o.framed_context_violation = false,
    |o| o.policy_dump_captured = false,
];

fn uncertain() -> (Outcome, CspObservedState) {
    (Outcome::Uncertain, CspObservedState::Unverified)
}

#[test]
fn every_positive_proof_yields_pass_and_enforced_in_both_stages() {
    for stage in STAGES {
        assert_eq!(
            derive_csp(stage, all_positive()),
            (Outcome::Pass, CspObservedState::Enforced)
        );
    }
}

#[test]
fn the_pre_alpha_passes_without_the_third_party_surface() {
    assert_eq!(
        derive_csp(Stage::PreAlpha, pre_alpha_positive()),
        (Outcome::Pass, CspObservedState::Enforced)
    );
}

#[test]
fn the_alpha_with_no_third_party_surface_yields_uncertain() {
    assert_eq!(derive_csp(Stage::Alpha, pre_alpha_positive()), uncertain());
}

#[test]
fn the_pre_alpha_without_any_other_single_proof_yields_uncertain_never_pass() {
    for base in [pre_alpha_positive(), all_positive()] {
        for (index, mutate) in NON_MOVED_PROOFS.into_iter().enumerate() {
            let mut observations = base;
            mutate(&mut observations);
            assert_eq!(
                derive_csp(Stage::PreAlpha, observations),
                uncertain(),
                "mutator {index} must leave the row uncertain"
            );
        }
    }
}

#[test]
fn the_alpha_without_any_single_proof_yields_uncertain_never_pass() {
    let mut mutators = NON_MOVED_PROOFS.to_vec();
    mutators.push(|o| o.third_party_surface_exercised = false);
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_positive();
        mutate(&mut observations);
        assert_eq!(
            derive_csp(Stage::Alpha, observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn the_inline_script_running_always_yields_fail() {
    for stage in STAGES {
        for base in [pre_alpha_positive(), all_positive()] {
            let observations = CspObservations {
                inline_script_ran: true,
                ..base
            };
            assert_eq!(
                derive_csp(stage, observations),
                (Outcome::Fail, CspObservedState::Bypassed)
            );
        }
    }
}

#[test]
fn a_dispatched_external_fetch_always_yields_fail() {
    for stage in STAGES {
        for base in [pre_alpha_positive(), all_positive()] {
            let observations = CspObservations {
                external_fetch_resolved: true,
                ..base
            };
            assert_eq!(
                derive_csp(stage, observations),
                (Outcome::Fail, CspObservedState::Bypassed)
            );
        }
    }
}

#[test]
fn default_observations_with_no_proof_yield_uncertain() {
    for stage in STAGES {
        assert_eq!(derive_csp(stage, CspObservations::default()), uncertain());
    }
}
