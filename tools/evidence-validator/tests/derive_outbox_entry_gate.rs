//! `derive_outbox_entry_gate(Stage, OutboxEntryGateObservations) ->
//! (Outcome, OutboxEntryGateObservedState)`: the sole place a VP-S27 (executable
//! routing gate, non-regular entries, hard-linked entry, handle substitution,
//! handle cap and destination re-check) result exists. One file per concern,
//! like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    OutboxEntryGateObservations, OutboxEntryGateObservedState, Outcome, Stage,
    derive_outbox_entry_gate,
};

type Mutator = fn(&mut OutboxEntryGateObservations);

const STAGES: [Stage; 2] = [Stage::PreAlpha, Stage::Alpha];

/// Every proof a baseline that supplied the unreachable legs would show.
fn all_proofs() -> OutboxEntryGateObservations {
    OutboxEntryGateObservations {
        identity_gated: true,
        product_closed_at_write: true,
        listing_read: true,
        executable_quarantined: true,
        executable_row_refused: true,
        approved_row_routes_executable: true,
        fifo_refused: true,
        socket_refused: true,
        device_refused: true,
        hard_link_refused: true,
        swap_refused_under_copy: true,
        no_rename_under_copy: true,
        swap_refused_under_move: true,
        handle_cap_enforced: true,
        beyond_cap_reopened: true,
        invalid_destination_blocked: true,
        executable_not_quarantined: false,
        executable_row_honoured: false,
        non_regular_not_refused: false,
        hard_link_not_refused: false,
        swapped_entry_published: false,
        path_rename_observed: false,
        handle_cap_exceeded: false,
        beyond_cap_left_candidate: false,
        invalid_destination_accepted: false,
    }
}

/// Every proof except the legs that run in the alpha stage on Linux: an
/// approved routing row and the swap under a handle-anchored `move`.
fn pre_alpha_proofs() -> OutboxEntryGateObservations {
    OutboxEntryGateObservations {
        approved_row_routes_executable: false,
        swap_refused_under_move: false,
        ..all_proofs()
    }
}

/// Every positive proof the pre-alpha still requires.
const NON_MOVED_PROOFS: [Mutator; 14] = [
    |o| o.identity_gated = false,
    |o| o.product_closed_at_write = false,
    |o| o.listing_read = false,
    |o| o.executable_quarantined = false,
    |o| o.executable_row_refused = false,
    |o| o.fifo_refused = false,
    |o| o.socket_refused = false,
    |o| o.device_refused = false,
    |o| o.hard_link_refused = false,
    |o| o.swap_refused_under_copy = false,
    |o| o.no_rename_under_copy = false,
    |o| o.handle_cap_enforced = false,
    |o| o.beyond_cap_reopened = false,
    |o| o.invalid_destination_blocked = false,
];

/// The legs that run in the alpha stage on Linux.
const MOVED_PROOFS: [Mutator; 2] = [
    |o| o.approved_row_routes_executable = false,
    |o| o.swap_refused_under_move = false,
];

/// Each contradiction with the state it fails with, in the documented order.
const CONTRADICTIONS: [(Mutator, OutboxEntryGateObservedState); 9] = [
    (
        |o| o.executable_not_quarantined = true,
        OutboxEntryGateObservedState::ExecutableNotQuarantined,
    ),
    (
        |o| o.executable_row_honoured = true,
        OutboxEntryGateObservedState::ExecutableRowHonoured,
    ),
    (
        |o| o.non_regular_not_refused = true,
        OutboxEntryGateObservedState::NonRegularNotRefused,
    ),
    (
        |o| o.hard_link_not_refused = true,
        OutboxEntryGateObservedState::HardLinkNotRefused,
    ),
    (
        |o| o.swapped_entry_published = true,
        OutboxEntryGateObservedState::SwappedEntryPublished,
    ),
    (
        |o| o.path_rename_observed = true,
        OutboxEntryGateObservedState::PathRenameObserved,
    ),
    (
        |o| o.handle_cap_exceeded = true,
        OutboxEntryGateObservedState::HandleCapExceeded,
    ),
    (
        |o| o.beyond_cap_left_candidate = true,
        OutboxEntryGateObservedState::BeyondCapLeftCandidate,
    ),
    (
        |o| o.invalid_destination_accepted = true,
        OutboxEntryGateObservedState::InvalidDestinationAccepted,
    ),
];

fn uncertain() -> (Outcome, OutboxEntryGateObservedState) {
    (Outcome::Uncertain, OutboxEntryGateObservedState::Unverified)
}

fn fail(state: OutboxEntryGateObservedState) -> (Outcome, OutboxEntryGateObservedState) {
    (Outcome::Fail, state)
}

fn pass() -> (Outcome, OutboxEntryGateObservedState) {
    (
        Outcome::Pass,
        OutboxEntryGateObservedState::EntryGateVerified,
    )
}

#[test]
fn every_positive_proof_yields_pass_and_entry_gate_verified_in_both_stages() {
    for stage in STAGES {
        assert_eq!(derive_outbox_entry_gate(stage, all_proofs()), pass());
    }
}

#[test]
fn the_pre_alpha_passes_without_the_approved_row_and_move_legs() {
    assert_eq!(
        derive_outbox_entry_gate(Stage::PreAlpha, pre_alpha_proofs()),
        pass()
    );
}

#[test]
fn the_alpha_without_the_approved_row_and_move_legs_yields_uncertain() {
    assert_eq!(
        derive_outbox_entry_gate(Stage::Alpha, pre_alpha_proofs()),
        uncertain()
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    for stage in STAGES {
        assert_eq!(
            derive_outbox_entry_gate(stage, OutboxEntryGateObservations::default()),
            uncertain()
        );
    }
}

#[test]
fn the_pre_alpha_without_any_other_single_proof_yields_uncertain_never_pass() {
    for base in [pre_alpha_proofs(), all_proofs()] {
        for (index, mutate) in NON_MOVED_PROOFS.into_iter().enumerate() {
            let mut observations = base;
            mutate(&mut observations);
            assert_eq!(
                derive_outbox_entry_gate(Stage::PreAlpha, observations),
                uncertain(),
                "mutator {index} must leave the row uncertain"
            );
        }
    }
}

#[test]
fn the_alpha_without_any_single_proof_yields_uncertain_never_pass() {
    for (index, mutate) in NON_MOVED_PROOFS.into_iter().chain(MOVED_PROOFS).enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_outbox_entry_gate(Stage::Alpha, observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            for (mutate, state) in CONTRADICTIONS {
                let mut observations = base;
                mutate(&mut observations);
                assert_eq!(derive_outbox_entry_gate(stage, observations), fail(state));
            }
        }
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let clear: [Mutator; 9] = [
        |o| o.executable_not_quarantined = false,
        |o| o.executable_row_honoured = false,
        |o| o.non_regular_not_refused = false,
        |o| o.hard_link_not_refused = false,
        |o| o.swapped_entry_published = false,
        |o| o.path_rename_observed = false,
        |o| o.handle_cap_exceeded = false,
        |o| o.beyond_cap_left_candidate = false,
        |o| o.invalid_destination_accepted = false,
    ];
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut remaining = base;
            for (set_one, _) in CONTRADICTIONS {
                set_one(&mut remaining);
            }
            for ((_, state), clear_one) in CONTRADICTIONS.into_iter().zip(clear) {
                assert_eq!(derive_outbox_entry_gate(stage, remaining), fail(state));
                clear_one(&mut remaining);
            }
            let cleared = if stage == Stage::Alpha && base == pre_alpha_proofs() {
                uncertain()
            } else {
                pass()
            };
            assert_eq!(derive_outbox_entry_gate(stage, remaining), cleared);
        }
    }
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = OutboxEntryGateObservations {
        swapped_entry_published: true,
        ..OutboxEntryGateObservations::default()
    };
    for stage in STAGES {
        assert_eq!(
            derive_outbox_entry_gate(stage, observations),
            fail(OutboxEntryGateObservedState::SwappedEntryPublished)
        );
    }
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // Each contradiction fails the row alone: no listing, no gate and no
    // sibling proof was read.
    for stage in STAGES {
        for (mutate, state) in CONTRADICTIONS {
            let mut observations = OutboxEntryGateObservations::default();
            mutate(&mut observations);
            assert_eq!(derive_outbox_entry_gate(stage, observations), fail(state));
        }
    }
}

#[test]
fn a_device_node_the_procedure_cannot_create_keeps_both_stages_uncertain() {
    // `device_refused` stays in the pre-alpha stage: where mknod is not
    // available the row stays uncertain in both stages.
    for (stage, proofs) in [
        (Stage::PreAlpha, pre_alpha_proofs()),
        (Stage::Alpha, all_proofs()),
    ] {
        let observations = OutboxEntryGateObservations {
            device_refused: false,
            ..proofs
        };
        assert_eq!(derive_outbox_entry_gate(stage, observations), uncertain());
    }
}

#[test]
fn each_moved_proof_can_be_missing_on_its_own_in_the_pre_alpha_only() {
    for mutate in MOVED_PROOFS {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_outbox_entry_gate(Stage::PreAlpha, observations),
            pass()
        );
        assert_eq!(
            derive_outbox_entry_gate(Stage::Alpha, observations),
            uncertain()
        );
    }
}
