//! `derive_launch_environment(Stage, LaunchEnvironmentObservations) ->
//! (Outcome, LaunchEnvironmentObservedState)`: the sole place a VP-S26 (launch
//! environment, credential invisibility, outbox validity, exclusive
//! run-subdirectory creation, product work area, and outbox escape) result
//! exists. One file per concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    LaunchEnvironmentObservations, LaunchEnvironmentObservedState, Outcome, Stage,
    derive_launch_environment,
};

type Mutator = fn(&mut LaunchEnvironmentObservations);

const STAGES: [Stage; 2] = [Stage::PreAlpha, Stage::Alpha];

fn all_proofs() -> LaunchEnvironmentObservations {
    LaunchEnvironmentObservations {
        identity_gated: true,
        child_report_read: true,
        output_dir_read: true,
        output_dir_valid: true,
        cwd_is_project_path: true,
        env_read: true,
        planted_keys_confirmed: true,
        credential_in_child: false,
        outbox_invalid_blocked: true,
        outbox_link_blocked: true,
        outbox_file_blocked: true,
        run_subdir_symlink_blocked: true,
        run_subdir_file_blocked: true,
        blocked_launch_started: false,
        work_area_inside_refused: true,
        work_area_midsession_refused: true,
        work_area_write_accepted: false,
        escape_rendered: true,
        escape_nothing_published: true,
        escape_published: false,
    }
}

/// Every proof except the legs that run in the alpha stage on Linux: a link,
/// then a file, pre-planted at the run subdirectory's path.
fn pre_alpha_proofs() -> LaunchEnvironmentObservations {
    LaunchEnvironmentObservations {
        run_subdir_symlink_blocked: false,
        run_subdir_file_blocked: false,
        ..all_proofs()
    }
}

/// Every positive proof the pre-alpha still requires. The paired facts
/// (`child_report_read` with `output_dir_valid` and `cwd_is_project_path`)
/// are covered below: once a read happened, a false comparison is a
/// demonstrated failure, not a missing proof.
const NON_MOVED_PROOFS: [Mutator; 13] = [
    |o| o.identity_gated = false,
    |o| o.child_report_read = false,
    |o| o.output_dir_read = false,
    |o| o.env_read = false,
    |o| o.planted_keys_confirmed = false,
    |o| o.outbox_invalid_blocked = false,
    |o| o.outbox_link_blocked = false,
    |o| o.outbox_file_blocked = false,
    |o| o.work_area_inside_refused = false,
    |o| o.work_area_midsession_refused = false,
    |o| o.escape_rendered = false,
    |o| o.escape_nothing_published = false,
    // An unread report leaves the paired comparisons unproven too.
    |o| {
        o.child_report_read = false;
        o.output_dir_read = false;
        o.output_dir_valid = false;
        o.cwd_is_project_path = false;
    },
];

/// The legs that run in the alpha stage on Linux.
const MOVED_PROOFS: [Mutator; 2] = [
    |o| o.run_subdir_symlink_blocked = false,
    |o| o.run_subdir_file_blocked = false,
];

fn uncertain() -> (Outcome, LaunchEnvironmentObservedState) {
    (
        Outcome::Uncertain,
        LaunchEnvironmentObservedState::Unverified,
    )
}

fn pass() -> (Outcome, LaunchEnvironmentObservedState) {
    (
        Outcome::Pass,
        LaunchEnvironmentObservedState::LaunchVerified,
    )
}

fn fail(state: LaunchEnvironmentObservedState) -> (Outcome, LaunchEnvironmentObservedState) {
    (Outcome::Fail, state)
}

#[test]
fn every_positive_proof_yields_pass_and_launch_verified_in_both_stages() {
    for stage in STAGES {
        assert_eq!(derive_launch_environment(stage, all_proofs()), pass());
    }
}

#[test]
fn the_pre_alpha_passes_without_the_pre_planted_run_subdirectory_legs() {
    assert_eq!(
        derive_launch_environment(Stage::PreAlpha, pre_alpha_proofs()),
        pass()
    );
}

#[test]
fn the_alpha_without_the_pre_planted_run_subdirectory_legs_yields_uncertain() {
    // What the VP-S26 procedure can read today: every observed leg is
    // proven, the pre-planted run-subdirectory legs are not reachable.
    assert_eq!(
        derive_launch_environment(Stage::Alpha, pre_alpha_proofs()),
        uncertain()
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    for stage in STAGES {
        assert_eq!(
            derive_launch_environment(stage, LaunchEnvironmentObservations::default()),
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
                derive_launch_environment(Stage::PreAlpha, observations),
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
            derive_launch_environment(Stage::Alpha, observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn a_credential_or_secret_shaped_key_in_the_child_fails() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.credential_in_child = true;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::CredentialVisible)
            );
        }
    }
}

#[test]
fn a_credential_in_the_child_fails_even_when_the_planted_keys_were_never_confirmed() {
    // The contradiction is demonstrated by the child's own key names; the
    // confirmation only matters for a clean read to count as proof.
    let observations = LaunchEnvironmentObservations {
        credential_in_child: true,
        ..LaunchEnvironmentObservations::default()
    };
    for stage in STAGES {
        assert_eq!(
            derive_launch_environment(stage, observations),
            fail(LaunchEnvironmentObservedState::CredentialVisible)
        );
    }
}

#[test]
fn a_run_subdirectory_that_fails_its_checks_fails_once_the_report_was_read() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.output_dir_valid = false;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::OutputDirInvalid)
            );
            observations.child_report_read = false;
            assert_eq!(derive_launch_environment(stage, observations), uncertain());
        }
    }
}

#[test]
fn a_run_subdirectory_check_that_could_not_be_read_is_unread_not_a_failure() {
    // The child's report was read but the procedure's own check of the
    // directory (or the child's entry count) was not.
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.output_dir_read = false;
            observations.output_dir_valid = false;
            assert_eq!(derive_launch_environment(stage, observations), uncertain());
        }
    }
}

#[test]
fn a_working_directory_other_than_the_project_path_fails_once_read() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.cwd_is_project_path = false;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::WorkingDirectoryMismatch)
            );
            observations.child_report_read = false;
            assert_eq!(derive_launch_environment(stage, observations), uncertain());
        }
    }
}

#[test]
fn a_launch_that_went_ahead_under_an_invalid_outbox_or_a_planted_path_fails() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.blocked_launch_started = true;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::InvalidOutboxLaunched)
            );
        }
    }
}

#[test]
fn a_publication_accepted_over_a_work_area_inside_a_workspace_fails() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.work_area_write_accepted = true;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::WorkAreaWriteAccepted)
            );
        }
    }
}

#[test]
fn an_escaped_entry_that_was_published_fails() {
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.escape_published = true;
            observations.escape_nothing_published = false;
            assert_eq!(
                derive_launch_environment(stage, observations),
                fail(LaunchEnvironmentObservedState::EscapePublished)
            );
        }
    }
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let expected = [
        LaunchEnvironmentObservedState::CredentialVisible,
        LaunchEnvironmentObservedState::OutputDirInvalid,
        LaunchEnvironmentObservedState::WorkingDirectoryMismatch,
        LaunchEnvironmentObservedState::InvalidOutboxLaunched,
        LaunchEnvironmentObservedState::WorkAreaWriteAccepted,
        LaunchEnvironmentObservedState::EscapePublished,
    ];
    let clear: [Mutator; 6] = [
        |o| o.credential_in_child = false,
        |o| o.output_dir_valid = true,
        |o| o.cwd_is_project_path = true,
        |o| o.blocked_launch_started = false,
        |o| o.work_area_write_accepted = false,
        |o| o.escape_published = false,
    ];
    for stage in STAGES {
        for base in [pre_alpha_proofs(), all_proofs()] {
            let mut observations = base;
            observations.credential_in_child = true;
            observations.output_dir_valid = false;
            observations.cwd_is_project_path = false;
            observations.blocked_launch_started = true;
            observations.work_area_write_accepted = true;
            observations.escape_published = true;
            for (state, clear_one) in expected.into_iter().zip(clear) {
                assert_eq!(derive_launch_environment(stage, observations), fail(state));
                clear_one(&mut observations);
            }
            let cleared = if stage == Stage::Alpha && base == pre_alpha_proofs() {
                uncertain()
            } else {
                pass()
            };
            assert_eq!(derive_launch_environment(stage, observations), cleared);
        }
    }
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = LaunchEnvironmentObservations {
        escape_published: true,
        ..LaunchEnvironmentObservations::default()
    };
    for stage in STAGES {
        assert_eq!(
            derive_launch_environment(stage, observations),
            fail(LaunchEnvironmentObservedState::EscapePublished)
        );
    }
}

#[test]
fn each_moved_proof_can_be_missing_on_its_own_in_the_pre_alpha_only() {
    for mutate in MOVED_PROOFS {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_launch_environment(Stage::PreAlpha, observations),
            pass()
        );
        assert_eq!(
            derive_launch_environment(Stage::Alpha, observations),
            uncertain()
        );
    }
}
