//! The handoff store port: one record per handoff and role, replaced
//! atomically at every journaled step, its terminal state written once,
//! and the per-remote consent digests (S5, S6, S10).
//!
//! Records are opaque texts the coordinators encode
//! ([`super::record`]); the store keeps them device-local and never under
//! a project. A record names no secret: consent is kept as a digest.

use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::ids::HandoffId;
use omnifrons_domain::handoff::state::HandoffState;

/// Which side of a handoff a record belongs to. One device can be both
/// (two clones), so the two never share a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The device that prepared and published the handoff.
    Sender,
    /// The device that previewed and claims it.
    Receiver,
}

impl Role {
    /// The role's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sender => "sent",
            Self::Receiver => "received",
        }
    }
}

/// A terminal handoff state: no transition leaves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Terminal {
    /// A receiver claimed the handoff.
    Claimed,
    /// The user cancelled before `claimed`.
    Aborted,
}

impl Terminal {
    /// Both terminal states.
    pub const ALL: [Self; 2] = [Self::Claimed, Self::Aborted];

    /// The HTP-001-R1 token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.state().as_str()
    }

    /// The state this terminal is.
    #[must_use]
    pub const fn state(self) -> HandoffState {
        match self {
            Self::Claimed => HandoffState::Claimed,
            Self::Aborted => HandoffState::Aborted,
        }
    }

    /// The terminal `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|terminal| terminal.as_str() == token)
    }
}

/// The key a remote's consent is kept under: 64 lowercase hex digits, a
/// digest of the project and the remote name, never the name itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConsentKey(String);

impl ConsentKey {
    /// The key of `digest`.
    #[must_use]
    pub fn from_digest(digest: &Sha256Digest) -> Self {
        Self(digest.to_hex())
    }

    /// The key's hex digits, safe as a file name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why the store could not do what was asked. No message carries a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HandoffStoreError {
    /// No record is stored under the id and role.
    #[error("no handoff record is stored under that id")]
    NotFound,
    /// The store could not be read or written.
    #[error("the handoff store is unavailable")]
    Unavailable,
    /// The stored file was read, but its content is not valid for this
    /// version: a record that is not UTF-8 or is over the size cap, or a
    /// terminal marker that names no known state. Unlike
    /// [`Self::Unavailable`], reading it again gives the same answer.
    #[error("the stored handoff content is malformed")]
    Malformed,
    /// The handoff already ended in this other terminal state.
    #[error("the handoff already ended as `{}`", .0.as_str())]
    Concluded(Terminal),
}

/// Device-local handoff records, their terminal states, and consent.
pub trait HandoffStore {
    /// Store `record` under `role` and `id`, replacing any earlier one
    /// atomically: a reader sees the old text or the new, never a mix.
    ///
    /// # Errors
    /// [`HandoffStoreError::Unavailable`].
    fn save(&self, role: Role, id: &HandoffId, record: &str) -> Result<(), HandoffStoreError>;

    /// The record stored under `role` and `id`.
    ///
    /// # Errors
    /// [`HandoffStoreError::NotFound`], [`HandoffStoreError::Malformed`]
    /// for a stored file that is not valid text for this version, or
    /// [`HandoffStoreError::Unavailable`] for an I/O failure.
    fn load(&self, role: Role, id: &HandoffId) -> Result<String, HandoffStoreError>;

    /// Every id stored under `role`, ascending.
    ///
    /// # Errors
    /// [`HandoffStoreError::Unavailable`].
    fn list(&self, role: Role) -> Result<Vec<HandoffId>, HandoffStoreError>;

    /// The terminal state recorded for `id`, or `None`.
    ///
    /// # Errors
    /// As [`Self::load`]; a marker naming no known state is
    /// [`HandoffStoreError::Malformed`].
    fn terminal(&self, role: Role, id: &HandoffId) -> Result<Option<Terminal>, HandoffStoreError>;

    /// Record `terminal` for `id`, first-wins and atomically: the same
    /// state again is acknowledged, another one is refused and nothing
    /// changes.
    ///
    /// # Errors
    /// As [`Self::load`], and [`HandoffStoreError::Concluded`] with the
    /// state already recorded when it is not `terminal`.
    fn record_terminal(
        &self,
        role: Role,
        id: &HandoffId,
        terminal: Terminal,
    ) -> Result<(), HandoffStoreError>;

    /// Set one handoff aside: its record and its terminal marker leave
    /// `role`'s listing for a `discarded` folder beside them, where they
    /// stay recoverable by hand.
    ///
    /// Guaranteed: both files are linked into the folder before either
    /// is unlinked, so a failure to link anything leaves the store as it
    /// was (a link already made is removed again). A name already taken
    /// there is never overwritten, and no fallback replaces a link by a
    /// rename. A file already gone is not an error, so the call is
    /// idempotent. The record is unlinked first, because a marker left
    /// without its record is invisible to [`Self::list`], while a record
    /// left without its marker would look unclaimed.
    ///
    /// Not guaranteed: if unlinking the marker fails after the record
    /// was unlinked, the call fails with [`HandoffStoreError::Unavailable`]
    /// and the marker stays stranded in the listing's folder. It is
    /// invisible to the list, a later prune removes it once it falls outside
    /// the retained count, and no data is lost: the
    /// moved copies are complete.
    ///
    /// # Errors
    /// [`HandoffStoreError::Unavailable`].
    fn discard(&self, role: Role, id: &HandoffId) -> Result<(), HandoffStoreError>;

    /// The consent digest granted under `key`, or `None`.
    ///
    /// # Errors
    /// [`HandoffStoreError::Unavailable`].
    fn consent(&self, key: &ConsentKey) -> Result<Option<Sha256Digest>, HandoffStoreError>;

    /// Grant consent under `key` for `digest`, replacing an earlier one.
    ///
    /// # Errors
    /// [`HandoffStoreError::Unavailable`].
    fn save_consent(
        &self,
        key: &ConsentKey,
        digest: &Sha256Digest,
    ) -> Result<(), HandoffStoreError>;
}
