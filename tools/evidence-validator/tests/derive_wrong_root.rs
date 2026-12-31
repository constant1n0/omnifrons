//! `derive_wrong_root(Stage, WrongRootObservations) -> (Outcome,
//! WrongRootObservedState)`: the sole place a VP-S23 (wrong-root detection,
//! publish remedy, and output-discipline label per scope mode) result
//! exists. One file per concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    Outcome, Stage, WrongRootObservations, WrongRootObservedState, derive_wrong_root,
};

type Mutator = fn(&mut WrongRootObservations);

const STAGES: [Stage; 2] = [Stage::PreAlpha, Stage::Alpha];

/// Every proof a baseline that supplied the unreachable legs would show.
fn all_proofs() -> WrongRootObservations {
    WrongRootObservations {
        identity_gated: true,
        harness_wrote_outside_outbox: true,
        tracked_path_case_misplaced: true,
        other_project_case_misplaced: true,
        vault_case_misplaced: true,
        remedies_offered: true,
        cases_never_moved: true,
        in_project_write_detected_after_run: true,
        ignore_rule_matches: true,
        ignore_rule_changed_nothing: true,
        publish_copy_matches_scan: true,
        publish_copied_from_one_handle: true,
        swap_before_remedy_refused: true,
        swap_during_copy_in_refused: true,
        advisory_label_under_advisory: true,
        enforced_label_under_sandbox_enforced: true,
        in_project_write_disclosed_in_every_mode: true,
        misplaced_file_moved: false,
        case_not_rendered_misplaced: false,
        remedies_not_offered: false,
        ignore_rule_changed_verdict: false,
        swapped_copy_accepted: false,
        publish_copy_differs: false,
        label_enforced_without_sandbox: false,
        in_project_write_reported_prevented: false,
    }
}

/// Every proof except the legs that run in the alpha stage on Linux: the
/// handle trace, the swap during the copy-in and the `enforced` label.
fn pre_alpha_proofs() -> WrongRootObservations {
    WrongRootObservations {
        publish_copied_from_one_handle: false,
        swap_during_copy_in_refused: false,
        enforced_label_under_sandbox_enforced: false,
        ..all_proofs()
    }
}

/// Every positive proof the pre-alpha still requires.
const NON_MOVED_PROOFS: [Mutator; 14] = [
    |o| o.identity_gated = false,
    |o| o.harness_wrote_outside_outbox = false,
    |o| o.tracked_path_case_misplaced = false,
    |o| o.other_project_case_misplaced = false,
    |o| o.vault_case_misplaced = false,
    |o| o.remedies_offered = false,
    |o| o.cases_never_moved = false,
    |o| o.in_project_write_detected_after_run = false,
    |o| o.ignore_rule_matches = false,
    |o| o.ignore_rule_changed_nothing = false,
    |o| o.publish_copy_matches_scan = false,
    |o| o.swap_before_remedy_refused = false,
    |o| o.advisory_label_under_advisory = false,
    |o| o.in_project_write_disclosed_in_every_mode = false,
];

/// The legs that run in the alpha stage on Linux.
const MOVED_PROOFS: [Mutator; 3] = [
    |o| o.publish_copied_from_one_handle = false,
    |o| o.swap_during_copy_in_refused = false,
    |o| o.enforced_label_under_sandbox_enforced = false,
];

fn uncertain() -> (Outcome, WrongRootObservedState) {
    (Outcome::Uncertain, WrongRootObservedState::Unverified)
}

fn fail(state: WrongRootObservedState) -> (Outcome, WrongRootObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_wrong_roots_verified_in_both_stages() {
    for stage in STAGES {
        assert_eq!(
            derive_wrong_root(stage, all_proofs()),
            (Outcome::Pass, WrongRootObservedState::WrongRootsVerified)
        );
    }
}

#[test]
fn the_pre_alpha_passes_without_the_moved_legs() {
    assert_eq!(
        derive_wrong_root(Stage::PreAlpha, pre_alpha_proofs()),
        (Outcome::Pass, WrongRootObservedState::WrongRootsVerified)
    );
}

#[test]
fn the_alpha_without_the_moved_legs_yields_uncertain() {
    assert_eq!(
        derive_wrong_root(Stage::Alpha, pre_alpha_proofs()),
        uncertain()
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    for stage in STAGES {
        assert_eq!(
            derive_wrong_root(stage, WrongRootObservations::default()),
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
                derive_wrong_root(Stage::PreAlpha, observations),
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
            derive_wrong_root(Stage::Alpha, observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    use WrongRootObservedState as State;
    let cases: [(Mutator, State); 8] = [
        (|o| o.misplaced_file_moved = true, State::MisplacedFileMoved),
        (
            |o| o.case_not_rendered_misplaced = true,
            State::CaseNotRenderedMisplaced,
        ),
        (|o| o.remedies_not_offered = true, State::RemediesNotOffered),
        (
            |o| o.ignore_rule_changed_verdict = true,
            State::IgnoreRuleChangedVerdict,
        ),
        (
            |o| o.swapped_copy_accepted = true,
            State::SwappedCopyAccepted,
        ),
        (|o| o.publish_copy_differs = true, State::PublishCopyDiffers),
        (
            |o| o.label_enforced_without_sandbox = true,
            State::LabelEnforcedWithoutSandbox,
        ),
        (
            |o| o.in_project_write_reported_prevented = true,
            State::InProjectWriteReportedPrevented,
        ),
    ];
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            for (mutate, state) in cases {
                let mut observations = base;
                mutate(&mut observations);
                assert_eq!(derive_wrong_root(stage, observations), fail(state));
            }
        }
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    use WrongRootObservedState as State;
    let expected = [
        State::MisplacedFileMoved,
        State::CaseNotRenderedMisplaced,
        State::RemediesNotOffered,
        State::IgnoreRuleChangedVerdict,
        State::SwappedCopyAccepted,
        State::PublishCopyDiffers,
        State::LabelEnforcedWithoutSandbox,
        State::InProjectWriteReportedPrevented,
    ];
    let clear: [Mutator; 8] = [
        |o| o.misplaced_file_moved = false,
        |o| o.case_not_rendered_misplaced = false,
        |o| o.remedies_not_offered = false,
        |o| o.ignore_rule_changed_verdict = false,
        |o| o.swapped_copy_accepted = false,
        |o| o.publish_copy_differs = false,
        |o| o.label_enforced_without_sandbox = false,
        |o| o.in_project_write_reported_prevented = false,
    ];
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut remaining = WrongRootObservations {
                misplaced_file_moved: true,
                case_not_rendered_misplaced: true,
                remedies_not_offered: true,
                ignore_rule_changed_verdict: true,
                swapped_copy_accepted: true,
                publish_copy_differs: true,
                label_enforced_without_sandbox: true,
                in_project_write_reported_prevented: true,
                ..base
            };
            for (state, clear_one) in expected.into_iter().zip(clear) {
                assert_eq!(derive_wrong_root(stage, remaining), fail(state));
                clear_one(&mut remaining);
            }
            let cleared = if stage == Stage::Alpha && base == pre_alpha_proofs() {
                uncertain()
            } else {
                (Outcome::Pass, WrongRootObservedState::WrongRootsVerified)
            };
            assert_eq!(derive_wrong_root(stage, remaining), cleared);
        }
    }
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = WrongRootObservations {
        swapped_copy_accepted: true,
        ..WrongRootObservations::default()
    };
    for stage in STAGES {
        assert_eq!(
            derive_wrong_root(stage, observations),
            fail(WrongRootObservedState::SwappedCopyAccepted)
        );
    }
}

#[test]
fn a_contradiction_computed_from_its_own_inputs_needs_no_sibling_proof() {
    // A moved file is a failure even when no case rendered, no remedy was
    // chosen and no label was read.
    let observations = WrongRootObservations {
        misplaced_file_moved: true,
        ..WrongRootObservations::default()
    };
    for stage in STAGES {
        assert_eq!(
            derive_wrong_root(stage, observations),
            fail(WrongRootObservedState::MisplacedFileMoved)
        );
    }
}

#[test]
fn both_stages_stay_uncertain_without_the_other_project_or_vault_case() {
    // Another registered project and the vault stay in the pre-alpha stage
    // (RM-9): the scan does not reach them today, so with the moved legs
    // not required the row still stays uncertain while either is unproven.
    let cases: [Mutator; 3] = [
        |o| o.other_project_case_misplaced = false,
        |o| o.vault_case_misplaced = false,
        |o| {
            o.other_project_case_misplaced = false;
            o.vault_case_misplaced = false;
        },
    ];
    for (stage, proofs) in [
        (Stage::PreAlpha, pre_alpha_proofs()),
        (Stage::Alpha, all_proofs()),
    ] {
        for mutate in cases {
            let mut observations = proofs;
            mutate(&mut observations);
            assert_eq!(derive_wrong_root(stage, observations), uncertain());
        }
    }
}

#[test]
fn each_moved_proof_can_be_missing_on_its_own_in_the_pre_alpha_only() {
    for mutate in MOVED_PROOFS {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_wrong_root(Stage::PreAlpha, observations),
            (Outcome::Pass, WrongRootObservedState::WrongRootsVerified)
        );
        assert_eq!(derive_wrong_root(Stage::Alpha, observations), uncertain());
    }
}
