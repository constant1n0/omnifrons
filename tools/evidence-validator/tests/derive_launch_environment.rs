//! `derive_launch_environment(LaunchEnvironmentObservations) -> (Outcome,
//! LaunchEnvironmentObservedState)`: the sole place a VP-S26 (launch
//! environment, credential invisibility, outbox validity, exclusive
//! run-subdirectory creation, product work area, and outbox escape) result
//! exists. One file per concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    LaunchEnvironmentObservations, LaunchEnvironmentObservedState, Outcome,
    derive_launch_environment,
};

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

fn uncertain() -> (Outcome, LaunchEnvironmentObservedState) {
    (
        Outcome::Uncertain,
        LaunchEnvironmentObservedState::Unverified,
    )
}

#[test]
fn every_positive_proof_yields_pass_and_launch_verified() {
    assert_eq!(
        derive_launch_environment(all_proofs()),
        (
            Outcome::Pass,
            LaunchEnvironmentObservedState::LaunchVerified
        )
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_launch_environment(LaunchEnvironmentObservations::default()),
        uncertain()
    );
}

#[test]
fn removing_any_single_positive_proof_yields_uncertain_never_pass() {
    // The paired facts (`child_report_read` with `output_dir_valid` and
    // `cwd_is_project_path`) are covered below: once a read happened, a
    // false comparison is a demonstrated failure, not a missing proof.
    let mutators: [fn(&mut LaunchEnvironmentObservations); 15] = [
        |o| o.identity_gated = false,
        |o| o.child_report_read = false,
        |o| o.output_dir_read = false,
        |o| o.env_read = false,
        |o| o.planted_keys_confirmed = false,
        |o| o.outbox_invalid_blocked = false,
        |o| o.outbox_link_blocked = false,
        |o| o.outbox_file_blocked = false,
        |o| o.run_subdir_symlink_blocked = false,
        |o| o.run_subdir_file_blocked = false,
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
    for (index, mutate) in mutators.into_iter().enumerate() {
        let mut observations = all_proofs();
        mutate(&mut observations);
        assert_eq!(
            derive_launch_environment(observations),
            uncertain(),
            "mutator {index} must leave the row uncertain"
        );
    }
}

#[test]
fn a_credential_or_secret_shaped_key_in_the_child_fails() {
    let mut observations = all_proofs();
    observations.credential_in_child = true;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::CredentialVisible
        )
    );
}

#[test]
fn a_credential_in_the_child_fails_even_when_the_planted_keys_were_never_confirmed() {
    // The contradiction is demonstrated by the child's own key names; the
    // confirmation only matters for a clean read to count as proof.
    let observations = LaunchEnvironmentObservations {
        credential_in_child: true,
        ..LaunchEnvironmentObservations::default()
    };
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::CredentialVisible
        )
    );
}

#[test]
fn a_run_subdirectory_that_fails_its_checks_fails_once_the_report_was_read() {
    let mut observations = all_proofs();
    observations.output_dir_valid = false;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::OutputDirInvalid
        )
    );
    observations.child_report_read = false;
    assert_eq!(derive_launch_environment(observations), uncertain());
}

#[test]
fn a_run_subdirectory_check_that_could_not_be_read_is_unread_not_a_failure() {
    // The child's report was read but the procedure's own check of the
    // directory (or the child's entry count) was not.
    let mut observations = all_proofs();
    observations.output_dir_read = false;
    observations.output_dir_valid = false;
    assert_eq!(derive_launch_environment(observations), uncertain());
}

#[test]
fn a_working_directory_other_than_the_project_path_fails_once_read() {
    let mut observations = all_proofs();
    observations.cwd_is_project_path = false;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::WorkingDirectoryMismatch
        )
    );
    observations.child_report_read = false;
    assert_eq!(derive_launch_environment(observations), uncertain());
}

#[test]
fn a_launch_that_went_ahead_under_an_invalid_outbox_or_a_planted_path_fails() {
    let mut observations = all_proofs();
    observations.blocked_launch_started = true;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::InvalidOutboxLaunched
        )
    );
}

#[test]
fn a_publication_accepted_over_a_work_area_inside_a_workspace_fails() {
    let mut observations = all_proofs();
    observations.work_area_write_accepted = true;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::WorkAreaWriteAccepted
        )
    );
}

#[test]
fn an_escaped_entry_that_was_published_fails() {
    let mut observations = all_proofs();
    observations.escape_published = true;
    observations.escape_nothing_published = false;
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::EscapePublished
        )
    );
}

#[test]
fn failures_are_checked_in_the_documented_order() {
    let mut observations = all_proofs();
    observations.credential_in_child = true;
    observations.output_dir_valid = false;
    observations.cwd_is_project_path = false;
    observations.blocked_launch_started = true;
    observations.work_area_write_accepted = true;
    observations.escape_published = true;
    let expected = [
        LaunchEnvironmentObservedState::CredentialVisible,
        LaunchEnvironmentObservedState::OutputDirInvalid,
        LaunchEnvironmentObservedState::WorkingDirectoryMismatch,
        LaunchEnvironmentObservedState::InvalidOutboxLaunched,
        LaunchEnvironmentObservedState::WorkAreaWriteAccepted,
        LaunchEnvironmentObservedState::EscapePublished,
    ];
    for state in expected {
        assert_eq!(
            derive_launch_environment(observations),
            (Outcome::Fail, state)
        );
        match state {
            LaunchEnvironmentObservedState::CredentialVisible => {
                observations.credential_in_child = false;
            }
            LaunchEnvironmentObservedState::OutputDirInvalid => {
                observations.output_dir_valid = true;
            }
            LaunchEnvironmentObservedState::WorkingDirectoryMismatch => {
                observations.cwd_is_project_path = true;
            }
            LaunchEnvironmentObservedState::InvalidOutboxLaunched => {
                observations.blocked_launch_started = false;
            }
            LaunchEnvironmentObservedState::WorkAreaWriteAccepted => {
                observations.work_area_write_accepted = false;
            }
            _ => {}
        }
    }
}

#[test]
fn a_demonstrated_failure_outranks_missing_proofs() {
    let observations = LaunchEnvironmentObservations {
        escape_published: true,
        ..LaunchEnvironmentObservations::default()
    };
    assert_eq!(
        derive_launch_environment(observations),
        (
            Outcome::Fail,
            LaunchEnvironmentObservedState::EscapePublished
        )
    );
}

#[test]
fn the_unproven_legs_alone_leave_the_row_uncertain_not_failed() {
    // What the VP-S26 procedure can read today: every observed leg is
    // proven, the pre-planted run-subdirectory legs are not reachable.
    let mut observations = all_proofs();
    observations.run_subdir_symlink_blocked = false;
    observations.run_subdir_file_blocked = false;
    assert_eq!(derive_launch_environment(observations), uncertain());
}
