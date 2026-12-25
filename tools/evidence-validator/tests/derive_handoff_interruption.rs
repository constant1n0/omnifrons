//! `derive_handoff_interruption(HandoffInterruptionObservations) -> (Outcome,
//! HandoffInterruptionObservedState)`: the sole place a VP-S17 (handoff
//! interruption on each OS) result exists. One file per concern, like the
//! other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    HANDOFF_PHASE_COUNT, HandoffInterruptionObservations, HandoffInterruptionObservedState,
    HandoffPhaseObservation, Outcome, derive_handoff_interruption,
};

fn recoverable_phase() -> HandoffPhaseObservation {
    HandoffPhaseObservation {
        observed: true,
        recoverable: true,
        explicitly_uncertain: false,
        false_completion: false,
    }
}

fn uncertain_phase() -> HandoffPhaseObservation {
    HandoffPhaseObservation {
        observed: true,
        recoverable: false,
        explicitly_uncertain: true,
        false_completion: false,
    }
}

fn all_phases_observed() -> HandoffInterruptionObservations {
    HandoffInterruptionObservations {
        identity_gated: true,
        relaunch_proven: true,
        phases: [recoverable_phase(); HANDOFF_PHASE_COUNT],
    }
}

#[test]
fn the_matrix_has_the_six_phases_the_catalog_row_names() {
    // prepare, publish, claim, import, switch, cleanup.
    assert_eq!(HANDOFF_PHASE_COUNT, 6);
}

#[test]
fn six_observed_phases_each_recoverable_or_uncertain_pass() {
    let mut observations = all_phases_observed();
    observations.phases[2] = uncertain_phase();
    observations.phases[4] = uncertain_phase();
    assert_eq!(
        derive_handoff_interruption(observations),
        (
            Outcome::Pass,
            HandoffInterruptionObservedState::RecoverableOrUncertain
        )
    );
}

#[test]
fn a_matrix_with_unobserved_phases_is_uncertain_by_construction() {
    // The publish and claim phases only: the other four were never run.
    let mut observations = all_phases_observed();
    for index in [0, 3, 4, 5] {
        observations.phases[index] = HandoffPhaseObservation::default();
    }
    assert_eq!(
        derive_handoff_interruption(observations),
        (
            Outcome::Uncertain,
            HandoffInterruptionObservedState::Unverified
        )
    );
}

#[test]
fn each_phase_left_unobserved_alone_keeps_the_row_uncertain() {
    for index in 0..HANDOFF_PHASE_COUNT {
        let mut observations = all_phases_observed();
        observations.phases[index] = HandoffPhaseObservation::default();
        assert_eq!(
            derive_handoff_interruption(observations),
            (
                Outcome::Uncertain,
                HandoffInterruptionObservedState::Unverified
            ),
            "phase #{index} unobserved"
        );
    }
}

#[test]
fn a_false_completion_in_any_phase_fails_whatever_else_is_unobserved() {
    for index in 0..HANDOFF_PHASE_COUNT {
        let mut observations = HandoffInterruptionObservations::default();
        observations.phases[index] = HandoffPhaseObservation {
            observed: true,
            recoverable: false,
            explicitly_uncertain: false,
            false_completion: true,
        };
        assert_eq!(
            derive_handoff_interruption(observations),
            (
                Outcome::Fail,
                HandoffInterruptionObservedState::FalseCompletion
            ),
            "phase #{index} false completion"
        );
    }
}

#[test]
fn a_false_completion_outweighs_a_recoverable_reading_of_the_same_phase() {
    let mut observations = all_phases_observed();
    observations.phases[1].false_completion = true;
    assert_eq!(
        derive_handoff_interruption(observations),
        (
            Outcome::Fail,
            HandoffInterruptionObservedState::FalseCompletion
        )
    );
}

#[test]
fn a_false_completion_flag_on_a_phase_that_was_never_read_proves_nothing() {
    let mut observations = all_phases_observed();
    observations.phases[3] = HandoffPhaseObservation {
        observed: false,
        recoverable: false,
        explicitly_uncertain: false,
        false_completion: true,
    };
    assert_eq!(
        derive_handoff_interruption(observations),
        (
            Outcome::Uncertain,
            HandoffInterruptionObservedState::Unverified
        )
    );
}

#[test]
fn an_observed_phase_that_is_neither_recoverable_nor_uncertain_is_not_a_pass() {
    let mut observations = all_phases_observed();
    observations.phases[5] = HandoffPhaseObservation {
        observed: true,
        recoverable: false,
        explicitly_uncertain: false,
        false_completion: false,
    };
    assert_eq!(
        derive_handoff_interruption(observations),
        (
            Outcome::Uncertain,
            HandoffInterruptionObservedState::Unverified
        )
    );
}

#[test]
fn an_unproven_identity_or_relaunch_keeps_a_full_matrix_uncertain() {
    let mut ungated = all_phases_observed();
    ungated.identity_gated = false;
    let mut no_relaunch = all_phases_observed();
    no_relaunch.relaunch_proven = false;
    for observations in [ungated, no_relaunch] {
        assert_eq!(
            derive_handoff_interruption(observations),
            (
                Outcome::Uncertain,
                HandoffInterruptionObservedState::Unverified
            )
        );
    }
}

#[test]
fn nothing_observed_is_uncertain() {
    assert_eq!(
        derive_handoff_interruption(HandoffInterruptionObservations::default()),
        (
            Outcome::Uncertain,
            HandoffInterruptionObservedState::Unverified
        )
    );
}
