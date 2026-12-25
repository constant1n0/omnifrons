//! `derive_pty_fallback(PtyFallbackObservations) -> (Outcome,
//! PtyFallbackObservedState)`: the sole place a VP-S16 (PTY per-OS behavior
//! as declared degraded fallback) result exists. A separate file from the
//! other `tests/derive_*.rs` files, mirroring this crate's one-file-per-concern
//! convention.

use evidence_validator::derive::{
    Outcome, PtyFallbackObservations, PtyFallbackObservedState, derive_pty_fallback,
};

fn all_proofs() -> PtyFallbackObservations {
    PtyFallbackObservations {
        identity_gated: true,
        descriptor_rendered: true,
        advisory_label_shown: true,
        sandbox_claimed: false,
        corpus_run_observed: true,
        text_matches_expected: true,
        actions_match_expected: true,
        unallowlisted_action_observed: false,
        drops_match_expected: true,
        control_leaked: false,
        stop_killed_in_deadline: true,
        child_identity_read: true,
        child_session_leader: true,
        ptmx_observable: true,
        ptmx_after_read: true,
        transcript_attributes_read: true,
        ptmx_lingering: false,
    }
}

#[test]
fn every_positive_proof_yields_pass_and_advisory_fallback() {
    assert_eq!(
        derive_pty_fallback(all_proofs()),
        (Outcome::Pass, PtyFallbackObservedState::AdvisoryFallback)
    );
}

#[test]
fn removing_any_independent_positive_proof_yields_uncertain() {
    // `advisory_label_shown` and `child_session_leader` are absent on
    // purpose: once their own read happened, a false value is a
    // demonstrated failure (tested below), not a missing proof.
    let mutators: [fn(&mut PtyFallbackObservations); 11] = [
        |o| o.identity_gated = false,
        |o| o.descriptor_rendered = false,
        |o| o.corpus_run_observed = false,
        |o| o.text_matches_expected = false,
        |o| o.actions_match_expected = false,
        |o| o.drops_match_expected = false,
        |o| o.stop_killed_in_deadline = false,
        |o| o.child_identity_read = false,
        |o| o.ptmx_observable = false,
        |o| o.ptmx_after_read = false,
        |o| o.transcript_attributes_read = false,
    ];
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_pty_fallback(observations),
            (Outcome::Uncertain, PtyFallbackObservedState::Unverified),
            "proof #{index} removed"
        );
    }
}

#[test]
fn a_descriptor_that_was_never_read_is_uncertain_not_a_missing_label() {
    let observations = PtyFallbackObservations {
        descriptor_rendered: false,
        advisory_label_shown: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn a_rendered_descriptor_without_the_advisory_label_fails() {
    let observations = PtyFallbackObservations {
        advisory_label_shown: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::LabelMissing)
    );
}

#[test]
fn a_terminal_presented_as_a_sandbox_fails() {
    let observations = PtyFallbackObservations {
        sandbox_claimed: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::PresentedAsSandbox)
    );
}

#[test]
fn a_non_allowlisted_control_that_became_a_typed_action_fails() {
    let observations = PtyFallbackObservations {
        unallowlisted_action_observed: true,
        actions_match_expected: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (
            Outcome::Fail,
            PtyFallbackObservedState::ActionNotAllowlisted
        )
    );
}

#[test]
fn a_control_that_reached_the_renderer_fails() {
    // The clipboard sentinel, the hyperlink target, or an ESC byte.
    let observations = PtyFallbackObservations {
        control_leaked: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::ControlLeaked)
    );
}

#[test]
fn a_child_that_is_not_its_own_session_leader_fails() {
    let observations = PtyFallbackObservations {
        child_session_leader: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::NotSessionLeader)
    );
}

#[test]
fn a_master_descriptor_lingering_after_the_state_frame_fails() {
    let observations = PtyFallbackObservations {
        ptmx_lingering: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::MasterLingering)
    );
}

#[test]
fn a_lingering_descriptor_without_a_positive_control_is_not_a_demonstrated_failure() {
    // `ptmx_observable` is the positive control (a master was seen while the
    // run was live); without it a count after the state frame proves nothing.
    let observations = PtyFallbackObservations {
        ptmx_observable: false,
        ptmx_lingering: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn a_session_read_that_never_happened_is_not_a_demonstrated_failure() {
    let observations = PtyFallbackObservations {
        child_identity_read: false,
        child_session_leader: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn demonstrated_failures_are_checked_in_a_fixed_order() {
    let observations = PtyFallbackObservations {
        control_leaked: true,
        unallowlisted_action_observed: true,
        sandbox_claimed: true,
        advisory_label_shown: false,
        child_session_leader: false,
        ptmx_lingering: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::ControlLeaked)
    );

    let without_leak = PtyFallbackObservations {
        control_leaked: false,
        ..observations
    };
    assert_eq!(
        derive_pty_fallback(without_leak),
        (
            Outcome::Fail,
            PtyFallbackObservedState::ActionNotAllowlisted
        )
    );

    let without_action = PtyFallbackObservations {
        unallowlisted_action_observed: false,
        ..without_leak
    };
    assert_eq!(
        derive_pty_fallback(without_action),
        (Outcome::Fail, PtyFallbackObservedState::PresentedAsSandbox)
    );

    let without_sandbox = PtyFallbackObservations {
        sandbox_claimed: false,
        ..without_action
    };
    assert_eq!(
        derive_pty_fallback(without_sandbox),
        (Outcome::Fail, PtyFallbackObservedState::LabelMissing)
    );

    let without_label = PtyFallbackObservations {
        advisory_label_shown: true,
        ..without_sandbox
    };
    assert_eq!(
        derive_pty_fallback(without_label),
        (Outcome::Fail, PtyFallbackObservedState::NotSessionLeader)
    );

    let without_session = PtyFallbackObservations {
        child_session_leader: true,
        ..without_label
    };
    assert_eq!(
        derive_pty_fallback(without_session),
        (Outcome::Fail, PtyFallbackObservedState::MasterLingering)
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_pty_fallback(PtyFallbackObservations::default()),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn an_unread_descriptor_count_after_the_state_frame_is_uncertain_not_a_pass() {
    // Everything else proven, the live-run positive control seen, but the
    // fd table was never read after the terminal `state` frame.
    let observations = PtyFallbackObservations {
        ptmx_after_read: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn a_lingering_descriptor_without_an_after_read_is_not_a_demonstrated_failure() {
    let observations = PtyFallbackObservations {
        ptmx_after_read: false,
        ptmx_lingering: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn an_unread_transcript_attribute_scan_is_uncertain_not_a_pass() {
    let observations = PtyFallbackObservations {
        transcript_attributes_read: false,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Uncertain, PtyFallbackObservedState::Unverified)
    );
}

#[test]
fn a_leak_found_by_the_text_scan_still_fails_when_the_attributes_were_unread() {
    let observations = PtyFallbackObservations {
        transcript_attributes_read: false,
        control_leaked: true,
        ..all_proofs()
    };
    assert_eq!(
        derive_pty_fallback(observations),
        (Outcome::Fail, PtyFallbackObservedState::ControlLeaked)
    );
}
