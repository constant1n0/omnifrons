//! The handoff lifecycle (HTP-001-R1): `prepared -> publication-pending ->
//! published-unverified -> claimable -> claimed`, plus `aborted` and
//! `uncertain`, and no other state.
//!
//! The allowed transitions are HTP-001 § Lifecycle's exit transitions
//! between these states. `aborted` is also reachable from `claimable`, by
//! its entry condition ("explicit user cancellation before `claimed`").
//! `uncertain` re-enters by re-prepare (`-> prepared`) or resolves to
//! `aborted`. The public-vocabulary outcomes (`stale`, `conflicted`,
//! `forked`...) are not handoff states and have no transition here.
//! A state that stays put (a failed authenticity check keeps
//! `published-unverified`) makes no transition.
//!
//! The tokens are the ones the same-device switch already writes
//! (`omnifrons_app::switch::SwitchOutcome`: `claimed`, `uncertain`,
//! `aborted`).

use std::fmt;

/// One HTP-001-R1 handoff state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandoffState {
    /// Quiescence proven and the candidate approved; not yet publishing.
    Prepared,
    /// Publication barriers in progress.
    PublicationPending,
    /// The envelope is published; no receiver has validated it.
    PublishedUnverified,
    /// A receiver's validation passed; claim is offered.
    Claimable,
    /// A receiver claimed the handoff.
    Claimed,
    /// The user cancelled before `claimed`. Terminal.
    Aborted,
    /// Quiescence, integrity, authenticity or fencing is unproven.
    Uncertain,
}

/// A transition [`HandoffState`] does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a handoff cannot move from `{from}` to `{to}`")]
pub struct IllegalTransition {
    /// The state the handoff is in.
    pub from: HandoffState,
    /// The state that was asked for.
    pub to: HandoffState,
}

impl HandoffState {
    /// Every state, in lifecycle order.
    pub const ALL: [Self; 7] = [
        Self::Prepared,
        Self::PublicationPending,
        Self::PublishedUnverified,
        Self::Claimable,
        Self::Claimed,
        Self::Aborted,
        Self::Uncertain,
    ];

    /// The state a handoff starts in.
    pub const INITIAL: Self = Self::Prepared;

    /// The HTP-001-R1 token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::PublicationPending => "publication-pending",
            Self::PublishedUnverified => "published-unverified",
            Self::Claimable => "claimable",
            Self::Claimed => "claimed",
            Self::Aborted => "aborted",
            Self::Uncertain => "uncertain",
        }
    }

    /// The state `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == token)
    }

    /// Whether the lifecycle allows moving from `self` to `to`.
    #[must_use]
    pub const fn can_transition_to(self, to: Self) -> bool {
        use HandoffState::{
            Aborted, Claimable, Claimed, Prepared, PublicationPending, PublishedUnverified,
            Uncertain,
        };
        matches!(
            (self, to),
            (Prepared, PublicationPending | Aborted | Uncertain)
                | (
                    PublicationPending,
                    PublishedUnverified | Uncertain | Aborted
                )
                // `claimed` directly: the manual claim of an unsigned
                // first-contact handoff (HTP R5, R10), which never becomes
                // `claimable` while envelopes are unsigned (R9).
                | (
                    PublishedUnverified,
                    Claimable | Claimed | Uncertain | Aborted
                )
                | (Claimable, Claimed | Uncertain | Aborted)
                | (Uncertain, Prepared | Aborted)
        )
    }

    /// Move from `self` to `to`.
    ///
    /// # Errors
    ///
    /// [`IllegalTransition`] when the lifecycle does not allow it.
    pub const fn transition(self, to: Self) -> Result<Self, IllegalTransition> {
        if self.can_transition_to(to) {
            Ok(to)
        } else {
            Err(IllegalTransition { from: self, to })
        }
    }

    /// Whether no transition leaves this state: `claimed` and `aborted`.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Claimed | Self::Aborted)
    }
}

impl fmt::Display for HandoffState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
