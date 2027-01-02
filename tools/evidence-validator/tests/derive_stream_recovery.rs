//! `derive_stream_recovery(StreamRecoveryObservations) -> (Outcome,
//! StreamRecoveryObservedState)`: the sole place a VP-S15 (stream
//! degradation, replay and cancellation) result exists. It takes no
//! `Stage`: no VP-S15 leg moves to the alpha. Any contradiction fails, in a
//! fixed order; any missing proof leaves the row uncertain. One file per
//! concern, like the other `tests/derive_*.rs` files.

use evidence_validator::derive::{
    Outcome, StreamRecoveryObservations, StreamRecoveryObservedState, derive_stream_recovery,
};

type Mutator = fn(&mut StreamRecoveryObservations);
type State = StreamRecoveryObservedState;

/// Every positive proof, and no contradiction.
fn all_proofs() -> StreamRecoveryObservations {
    StreamRecoveryObservations {
        identity_gated: true,
        fixture_identified: true,
        malformed_read: true,
        malformed_each_shown: true,
        flood_read: true,
        flood_accounted: true,
        flood_bounded: true,
        flood_drops_reported: true,
        flood_recovered_accounted: true,
        reload_recovered: true,
        reload_continued: true,
        reload_accounted: true,
        reload_stopped: true,
        kill_target_checked: true,
        kill_came_back: true,
        kill_recovered: true,
        kill_continued: true,
        kill_accounted: true,
        kill_stopped: true,
        cancel_stopped: true,
        cancel_accounted: true,
        no_fixture_left: true,
        foreign_entry: false,
        silent_gap: false,
        entry_repeated: false,
        entry_reordered: false,
        bound_exceeded: false,
        malformed_line_lost: false,
        malformed_line_misshown: false,
        run_not_recovered: false,
        written_after_stop: false,
        fixture_alive_after_end: false,
    }
}

/// Every positive proof, each removed on its own.
const PROOFS: [(&str, Mutator); 22] = [
    ("identity_gated", |o| o.identity_gated = false),
    ("fixture_identified", |o| o.fixture_identified = false),
    ("malformed_read", |o| o.malformed_read = false),
    ("malformed_each_shown", |o| o.malformed_each_shown = false),
    ("flood_read", |o| o.flood_read = false),
    ("flood_accounted", |o| o.flood_accounted = false),
    ("flood_bounded", |o| o.flood_bounded = false),
    ("flood_drops_reported", |o| o.flood_drops_reported = false),
    ("flood_recovered_accounted", |o| {
        o.flood_recovered_accounted = false;
    }),
    ("reload_recovered", |o| o.reload_recovered = false),
    ("reload_continued", |o| o.reload_continued = false),
    ("reload_accounted", |o| o.reload_accounted = false),
    ("reload_stopped", |o| o.reload_stopped = false),
    ("kill_target_checked", |o| o.kill_target_checked = false),
    ("kill_came_back", |o| o.kill_came_back = false),
    ("kill_recovered", |o| o.kill_recovered = false),
    ("kill_continued", |o| o.kill_continued = false),
    ("kill_accounted", |o| o.kill_accounted = false),
    ("kill_stopped", |o| o.kill_stopped = false),
    ("cancel_stopped", |o| o.cancel_stopped = false),
    ("cancel_accounted", |o| o.cancel_accounted = false),
    ("no_fixture_left", |o| o.no_fixture_left = false),
];

/// Each contradiction with the state it fails with, in the documented order.
const CONTRADICTIONS: [(Mutator, State); 10] = [
    (|o| o.foreign_entry = true, State::ForeignEntry),
    (|o| o.silent_gap = true, State::SilentGap),
    (|o| o.entry_repeated = true, State::EntryRepeated),
    (|o| o.entry_reordered = true, State::EntryReordered),
    (|o| o.bound_exceeded = true, State::BoundExceeded),
    (|o| o.malformed_line_lost = true, State::MalformedLineLost),
    (
        |o| o.malformed_line_misshown = true,
        State::MalformedLineMisshown,
    ),
    (|o| o.run_not_recovered = true, State::RunNotRecovered),
    (|o| o.written_after_stop = true, State::WrittenAfterStop),
    (
        |o| o.fixture_alive_after_end = true,
        State::FixtureAliveAfterEnd,
    ),
];

fn with(mutators: &[Mutator]) -> StreamRecoveryObservations {
    let mut observations = all_proofs();
    for mutate in mutators {
        mutate(&mut observations);
    }
    observations
}

#[test]
fn every_positive_proof_yields_pass_and_stream_recovery_verified() {
    assert_eq!(
        derive_stream_recovery(all_proofs()),
        (Outcome::Pass, State::StreamRecoveryVerified)
    );
}

#[test]
fn the_default_observations_prove_nothing() {
    assert_eq!(
        derive_stream_recovery(StreamRecoveryObservations::default()),
        (Outcome::Uncertain, State::Unverified)
    );
}

#[test]
fn without_any_single_proof_the_row_is_uncertain_never_pass() {
    for (name, remove) in PROOFS {
        assert_eq!(
            derive_stream_recovery(with(&[remove])),
            (Outcome::Uncertain, State::Unverified),
            "{name}"
        );
    }
}

#[test]
fn each_demonstrated_contradiction_fails_with_its_own_state() {
    for (add, state) in CONTRADICTIONS {
        assert_eq!(derive_stream_recovery(with(&[add])), (Outcome::Fail, state));
    }
}

#[test]
fn every_state_is_distinct() {
    let mut states: Vec<State> = CONTRADICTIONS.iter().map(|(_, state)| *state).collect();
    states.push(State::StreamRecoveryVerified);
    states.push(State::Unverified);
    for (index, state) in states.iter().enumerate() {
        assert!(!states[index + 1..].contains(state), "{state:?} repeats");
    }
}

#[test]
fn each_later_contradiction_is_outranked_by_every_earlier_one() {
    for (later, (add_later, _)) in CONTRADICTIONS.iter().enumerate() {
        for (add_earlier, earlier_state) in &CONTRADICTIONS[..later] {
            assert_eq!(
                derive_stream_recovery(with(&[*add_later, *add_earlier])),
                (Outcome::Fail, *earlier_state)
            );
        }
    }
}

#[test]
fn every_contradiction_together_fails_with_the_first() {
    let all: Vec<Mutator> = CONTRADICTIONS.iter().map(|(add, _)| *add).collect();
    assert_eq!(
        derive_stream_recovery(with(&all)),
        (Outcome::Fail, State::ForeignEntry)
    );
}

#[test]
fn a_contradiction_needs_no_sibling_proof() {
    for (add, state) in CONTRADICTIONS {
        let mut observations = StreamRecoveryObservations::default();
        add(&mut observations);
        assert_eq!(derive_stream_recovery(observations), (Outcome::Fail, state));
    }
}

#[test]
fn a_contradiction_outranks_any_missing_proof() {
    for (_, remove) in PROOFS {
        for (add, state) in CONTRADICTIONS {
            assert_eq!(
                derive_stream_recovery(with(&[remove, add])),
                (Outcome::Fail, state)
            );
        }
    }
}

#[test]
fn a_leg_read_but_not_proven_leaves_the_row_uncertain() {
    // Read whole, but the equation did not close (a shell entry hidden in the
    // trimmed region, say): not a pass, and no contradiction either.
    assert_eq!(
        derive_stream_recovery(with(&[|o| o.flood_accounted = false])),
        (Outcome::Uncertain, State::Unverified)
    );
    // The web process kill could not be tied to the app under test: the kill
    // leg proves nothing, whatever else was read.
    assert_eq!(
        derive_stream_recovery(with(&[
            |o| o.kill_target_checked = false,
            |o| o.kill_came_back = false,
            |o| o.kill_recovered = false,
        ])),
        (Outcome::Uncertain, State::Unverified)
    );
}
