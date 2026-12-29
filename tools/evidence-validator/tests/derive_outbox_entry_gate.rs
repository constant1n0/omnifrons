//! `derive_outbox_entry_gate(OutboxEntryGateObservations) -> (Outcome,
//! OutboxEntryGateObservedState)`: the sole place a VP-S27 (executable
//! routing gate, non-regular entries, hard-linked entry, handle substitution,
//! handle cap and destination re-check) result exists. One file per concern,
//! like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    OutboxEntryGateObservations, OutboxEntryGateObservedState, Outcome, derive_outbox_entry_gate,
};

type Mutator = fn(&mut OutboxEntryGateObservations);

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

fn uncertain() -> (Outcome, OutboxEntryGateObservedState) {
    (Outcome::Uncertain, OutboxEntryGateObservedState::Unverified)
}

fn fail(state: OutboxEntryGateObservedState) -> (Outcome, OutboxEntryGateObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_entry_gate_verified() {
    assert_eq!(
        derive_outbox_entry_gate(all_proofs()),
        (
            Outcome::Pass,
            OutboxEntryGateObservedState::EntryGateVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_outbox_entry_gate(OutboxEntryGateObservations::default()),
        uncertain()
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    let mutators: [Mutator; 16] = [
        |o| o.identity_gated = false,
        |o| o.product_closed_at_write = false,
        |o| o.listing_read = false,
        |o| o.executable_quarantined = false,
        |o| o.executable_row_refused = false,
        |o| o.approved_row_routes_executable = false,
        |o| o.fifo_refused = false,
        |o| o.socket_refused = false,
        |o| o.device_refused = false,
        |o| o.hard_link_refused = false,
        |o| o.swap_refused_under_copy = false,
        |o| o.no_rename_under_copy = false,
        |o| o.swap_refused_under_move = false,
        |o| o.handle_cap_enforced = false,
        |o| o.beyond_cap_reopened = false,
        |o| o.invalid_destination_blocked = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_outbox_entry_gate(observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    use OutboxEntryGateObservedState as State;
    let cases: [(Mutator, State); 9] = [
        (
            |o| o.executable_not_quarantined = true,
            State::ExecutableNotQuarantined,
        ),
        (
            |o| o.executable_row_honoured = true,
            State::ExecutableRowHonoured,
        ),
        (
            |o| o.non_regular_not_refused = true,
            State::NonRegularNotRefused,
        ),
        (
            |o| o.hard_link_not_refused = true,
            State::HardLinkNotRefused,
        ),
        (
            |o| o.swapped_entry_published = true,
            State::SwappedEntryPublished,
        ),
        (|o| o.path_rename_observed = true, State::PathRenameObserved),
        (|o| o.handle_cap_exceeded = true, State::HandleCapExceeded),
        (
            |o| o.beyond_cap_left_candidate = true,
            State::BeyondCapLeftCandidate,
        ),
        (
            |o| o.invalid_destination_accepted = true,
            State::InvalidDestinationAccepted,
        ),
    ];
    for (mutate, state) in cases {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(derive_outbox_entry_gate(observations), fail(state));
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    use OutboxEntryGateObservedState as State;
    let mut remaining = OutboxEntryGateObservations {
        executable_not_quarantined: true,
        executable_row_honoured: true,
        non_regular_not_refused: true,
        hard_link_not_refused: true,
        swapped_entry_published: true,
        path_rename_observed: true,
        handle_cap_exceeded: true,
        beyond_cap_left_candidate: true,
        invalid_destination_accepted: true,
        ..all_proofs()
    };
    let expected = [
        State::ExecutableNotQuarantined,
        State::ExecutableRowHonoured,
        State::NonRegularNotRefused,
        State::HardLinkNotRefused,
        State::SwappedEntryPublished,
        State::PathRenameObserved,
        State::HandleCapExceeded,
        State::BeyondCapLeftCandidate,
        State::InvalidDestinationAccepted,
    ];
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
    for (state, clear_one) in expected.into_iter().zip(clear) {
        assert_eq!(derive_outbox_entry_gate(remaining), fail(state));
        clear_one(&mut remaining);
    }
    assert_eq!(
        derive_outbox_entry_gate(remaining),
        (
            Outcome::Pass,
            OutboxEntryGateObservedState::EntryGateVerified
        )
    );
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = OutboxEntryGateObservations {
        swapped_entry_published: true,
        ..OutboxEntryGateObservations::default()
    };
    assert_eq!(
        derive_outbox_entry_gate(observations),
        fail(OutboxEntryGateObservedState::SwappedEntryPublished)
    );
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // Each contradiction fails the row alone: no listing, no gate and no
    // sibling proof was read.
    use OutboxEntryGateObservedState as State;
    let cases: [(Mutator, State); 9] = [
        (
            |o| o.executable_not_quarantined = true,
            State::ExecutableNotQuarantined,
        ),
        (
            |o| o.executable_row_honoured = true,
            State::ExecutableRowHonoured,
        ),
        (
            |o| o.non_regular_not_refused = true,
            State::NonRegularNotRefused,
        ),
        (
            |o| o.hard_link_not_refused = true,
            State::HardLinkNotRefused,
        ),
        (
            |o| o.swapped_entry_published = true,
            State::SwappedEntryPublished,
        ),
        (|o| o.path_rename_observed = true, State::PathRenameObserved),
        (|o| o.handle_cap_exceeded = true, State::HandleCapExceeded),
        (
            |o| o.beyond_cap_left_candidate = true,
            State::BeyondCapLeftCandidate,
        ),
        (
            |o| o.invalid_destination_accepted = true,
            State::InvalidDestinationAccepted,
        ),
    ];
    for (mutate, state) in cases {
        let mut observations = OutboxEntryGateObservations::default();
        mutate(&mut observations);
        assert_eq!(derive_outbox_entry_gate(observations), fail(state));
    }
}

#[test]
fn the_legs_the_baseline_cannot_show_keep_the_row_uncertain_with_every_other_proof() {
    // An approved routing row (every executable row is refused when the
    // policy is built), a handle-anchored `move` (no adapter declares one)
    // and, where mknod is not available, a device node have no executable
    // path on the Linux baseline: with them unproven and nothing
    // contradicted, the row stays uncertain.
    let reachable_only = OutboxEntryGateObservations {
        approved_row_routes_executable: false,
        swap_refused_under_move: false,
        device_refused: false,
        ..all_proofs()
    };
    assert_eq!(derive_outbox_entry_gate(reachable_only), uncertain());
}
