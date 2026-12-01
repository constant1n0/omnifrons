//! The HTP-001-R1 handoff state machine.

use omnifrons_domain::handoff::state::{HandoffState, IllegalTransition};

use HandoffState::{
    Aborted, Claimable, Claimed, Prepared, PublicationPending, PublishedUnverified, Uncertain,
};

#[test]
fn the_states_are_exactly_the_htp_r1_list_with_its_tokens() {
    assert_eq!(
        HandoffState::ALL,
        [
            Prepared,
            PublicationPending,
            PublishedUnverified,
            Claimable,
            Claimed,
            Aborted,
            Uncertain
        ]
    );
    let tokens: Vec<&str> = HandoffState::ALL
        .iter()
        .map(|state| state.as_str())
        .collect();
    assert_eq!(
        tokens,
        [
            "prepared",
            "publication-pending",
            "published-unverified",
            "claimable",
            "claimed",
            "aborted",
            "uncertain"
        ]
    );
    for state in HandoffState::ALL {
        assert_eq!(HandoffState::parse(state.as_str()), Some(state));
        assert_eq!(state.to_string(), state.as_str());
    }
    for token in ["", "Prepared", "stale", "conflicted", "local", "failed"] {
        assert_eq!(HandoffState::parse(token), None, "{token:?}");
    }
    assert_eq!(HandoffState::INITIAL, Prepared);
}

/// Every allowed transition (HTP-001 § Lifecycle, exit transitions; the
/// `aborted` entry condition, "explicit user cancellation before
/// `claimed`"; `uncertain` re-enters by re-prepare or resolves to
/// `aborted`; the manual claim of an unsigned first-contact handoff,
/// which never becomes `claimable`: S1 of the feature).
const ALLOWED: [(HandoffState, HandoffState); 13] = [
    (Prepared, PublicationPending),
    (Prepared, Aborted),
    (Prepared, Uncertain),
    (PublicationPending, PublishedUnverified),
    (PublicationPending, Uncertain),
    (PublicationPending, Aborted),
    (PublishedUnverified, Claimable),
    (PublishedUnverified, Claimed),
    (PublishedUnverified, Uncertain),
    (PublishedUnverified, Aborted),
    (Claimable, Claimed),
    (Claimable, Uncertain),
    (Claimable, Aborted),
];

const FROM_UNCERTAIN: [(HandoffState, HandoffState); 2] =
    [(Uncertain, Prepared), (Uncertain, Aborted)];

#[test]
fn exactly_the_allowed_transitions_succeed_and_every_other_is_a_typed_error() {
    for from in HandoffState::ALL {
        for to in HandoffState::ALL {
            let allowed = ALLOWED.contains(&(from, to)) || FROM_UNCERTAIN.contains(&(from, to));
            assert_eq!(from.can_transition_to(to), allowed, "{from} -> {to}");
            if allowed {
                assert_eq!(from.transition(to), Ok(to), "{from} -> {to}");
            } else {
                let error = from.transition(to).expect_err("an illegal transition");
                assert_eq!(error, IllegalTransition { from, to });
                assert_eq!(
                    error.to_string(),
                    format!("a handoff cannot move from `{from}` to `{to}`")
                );
            }
        }
    }
}

#[test]
fn claimed_and_aborted_are_terminal_and_nothing_else_is() {
    for state in HandoffState::ALL {
        assert_eq!(
            state.is_terminal(),
            matches!(state, Claimed | Aborted),
            "{state}"
        );
        if state.is_terminal() {
            assert!(
                HandoffState::ALL
                    .iter()
                    .all(|to| !state.can_transition_to(*to))
            );
        }
    }
}
