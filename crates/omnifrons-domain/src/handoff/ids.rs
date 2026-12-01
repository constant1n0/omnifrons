//! Handoff identifiers and their text forms.
//!
//! Every text form here round-trips: `parse(x.to_string()) == x`, and a
//! parser accepts only the form its formatter writes.

use std::fmt::{self, Write as _};

use crate::executable::Sha256Digest;
use crate::publication::is_reserved_device_name;

/// A handoff's id: the UTC time it was prepared and a caller-supplied
/// suffix that keeps ids prepared in the same second apart (the app
/// derives it from a SHA-256 over the time, process id and a counter),
/// `YYYYMMDDTHHMMSSZ-<16 lowercase hex>` (for example
/// `20261201T103000Z-0123456789abcdef`).
///
/// This form is the feature document's assumption until RSP-001's writer
/// epochs exist. The domain only formats and validates: the caller hands in
/// the time and the random bytes. Ids order chronologically, then by
/// suffix, because every field is fixed-width (HTP-001-R10 compares ids);
/// [`HandoffId::after`] mints one that sorts after every id a device
/// already issued. Every character is valid in a Git ref-name component.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HandoffId(String);

/// Why a handoff id could not be made or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandoffIdError {
    /// The time falls after 9999-12-31T23:59:59Z, which four year digits
    /// cannot write.
    #[error("the handoff time is past the year 9999")]
    OutOfRange,
    /// The text is not `YYYYMMDDTHHMMSSZ-<16 lowercase hex>` with a real
    /// calendar date and time.
    #[error("the handoff id is not a UTC timestamp and a 16-digit hex suffix")]
    Malformed,
}

const SECONDS_PER_DAY: u64 = 86_400;
/// 9999-12-31T23:59:59Z.
const MAX_UNIX_SECONDS: u64 = 253_402_300_799;
const HANDOFF_ID_LEN: usize = 33;

impl HandoffId {
    /// The id for `unix_seconds` (UTC) and the caller's random `suffix`.
    ///
    /// # Errors
    ///
    /// [`HandoffIdError::OutOfRange`] past the year 9999.
    pub fn new(unix_seconds: u64, suffix: [u8; 8]) -> Result<Self, HandoffIdError> {
        if unix_seconds > MAX_UNIX_SECONDS {
            return Err(HandoffIdError::OutOfRange);
        }
        let (year, month, day) = civil_from_days(unix_seconds / SECONDS_PER_DAY);
        let rest = unix_seconds % SECONDS_PER_DAY;
        let (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
        let mut text = format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z-");
        for byte in suffix {
            // `write!` into a `String` never fails.
            let _ = write!(text, "{byte:02x}");
        }
        Ok(Self(text))
    }

    /// A new id that sorts strictly after `floor`, the greatest id this
    /// device already issued, so a later handoff never gets a smaller id
    /// than an earlier one (HTP-001-R10 compares them), even in the same
    /// second or after the clock went back. The form is [`Self::new`]'s:
    ///
    /// - without a floor, or when it already sorts after it, the id of
    ///   `unix_seconds` and `suffix`;
    /// - else `floor`'s second with a larger suffix: `floor`'s plus one
    ///   plus the new suffix's high 32 bits, so ids stay hard to guess;
    /// - else, when that second has no larger suffix left, the next second
    ///   with `suffix`.
    ///
    /// # Errors
    ///
    /// [`HandoffIdError::OutOfRange`] when that id would fall past the year
    /// 9999.
    pub fn after(
        floor: Option<&Self>,
        unix_seconds: u64,
        suffix: [u8; 8],
    ) -> Result<Self, HandoffIdError> {
        let id = Self::new(unix_seconds, suffix)?;
        let Some(floor) = floor.filter(|floor| id <= **floor) else {
            return Ok(id);
        };
        let step = 1 + (u64::from_be_bytes(suffix) >> 32);
        match floor.suffix().checked_add(step) {
            Some(larger) => Self::new(floor.unix_seconds(), larger.to_be_bytes()),
            None => Self::new(floor.unix_seconds() + 1, suffix),
        }
    }

    /// The suffix, as the number its 16 hex digits write.
    fn suffix(&self) -> u64 {
        // The text was validated on the way in.
        u64::from_str_radix(&self.0[17..], 16).unwrap_or(u64::MAX)
    }

    /// Read the form [`Self::new`] writes.
    ///
    /// # Errors
    ///
    /// [`HandoffIdError::Malformed`] for any other text, an impossible
    /// date (`20260230...`) or time included.
    pub fn parse(text: &str) -> Result<Self, HandoffIdError> {
        let malformed = HandoffIdError::Malformed;
        let bytes = text.as_bytes();
        if !text.is_ascii()
            || bytes.len() != HANDOFF_ID_LEN
            || &bytes[8..9] != b"T"
            || &bytes[15..17] != b"Z-"
        {
            return Err(malformed);
        }
        let number = |range: std::ops::Range<usize>| -> Result<u64, HandoffIdError> {
            let digits = &text[range];
            if digits.bytes().all(|byte| byte.is_ascii_digit()) {
                digits.parse().map_err(|_| HandoffIdError::Malformed)
            } else {
                Err(HandoffIdError::Malformed)
            }
        };
        let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
        let (hour, minute, second) = (number(9..11)?, number(11..13)?, number(13..15)?);
        if !(1970..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return Err(malformed);
        }
        let mut suffix = [0u8; 8];
        for (index, byte) in suffix.iter_mut().enumerate() {
            let start = 17 + index * 2;
            *byte = lowercase_hex_byte(&text[start..start + 2]).ok_or(HandoffIdError::Malformed)?;
        }
        let seconds = days_from_civil(year, month, day) * SECONDS_PER_DAY
            + hour * 3600
            + minute * 60
            + second;
        // A day past the month's end lands in the next month: the
        // re-formatted id then differs from the text.
        Self::new(seconds, suffix)
            .ok()
            .filter(|id| id.0 == text)
            .ok_or(malformed)
    }

    /// The id's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The UTC time the id names, in seconds since the Unix epoch.
    #[must_use]
    pub fn unix_seconds(&self) -> u64 {
        // The text was validated on the way in, so every field reads.
        let field = |range: std::ops::Range<usize>| self.0[range].parse::<u64>().unwrap_or(0);
        days_from_civil(field(0..4), field(4..6), field(6..8)) * SECONDS_PER_DAY
            + field(9..11) * 3600
            + field(11..13) * 60
            + field(13..15)
    }
}

impl fmt::Display for HandoffId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The proleptic Gregorian `(year, month, day)` of `days` since
/// 1970-01-01 (Howard Hinnant's `civil_from_days`, unsigned).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// Days since 1970-01-01 of a date from 1970 on (`days_from_civil`).
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The byte two lowercase hex digits write, or `None`.
fn lowercase_hex_byte(pair: &str) -> Option<u8> {
    pair.bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        .then(|| u8::from_str_radix(pair, 16).ok())
        .flatten()
}

/// A logical agent's id (target architecture § Shared terminology: the
/// Omnifrons-owned durable identity a handoff moves), as the managed ref's
/// `<logical-agent-id>` component.
///
/// The domain has no agent-definition id yet (ADR-0005 names none), so
/// this is a validated token: 1 to 64 characters of `[a-z0-9_-]`,
/// starting with a letter or digit. Lowercase only, because a loose ref is
/// a file and two ids that differ only in case would collide on a
/// case-insensitive file system; the Windows device names (`con`, `nul`,
/// `com1`...) are refused for the same reason. Every such token is a valid
/// Git ref-name component (no `.`, `..`, `.lock`, `@{`, `~^:?*[\`, space
/// or control character).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalAgentId(String);

/// Why a token is not a logical agent id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LogicalAgentIdError {
    /// The token is empty.
    #[error("the logical agent id is empty")]
    Empty,
    /// The token exceeds [`LogicalAgentId::MAX_CHARS`] characters.
    #[error("the logical agent id exceeds 64 characters")]
    TooLong,
    /// The token holds a character outside `[a-z0-9_-]`.
    #[error("the logical agent id must contain only lowercase ASCII letters, digits, - and _")]
    InvalidCharacter,
    /// The token starts with `-` or `_`.
    #[error("the logical agent id must start with a letter or digit")]
    InvalidStart,
    /// The token is a Windows device name.
    #[error("the logical agent id is a reserved device name")]
    ReservedName,
}

impl LogicalAgentId {
    /// The maximum length of a logical agent id, inclusive.
    pub const MAX_CHARS: usize = 64;

    /// Validate `token` as a logical agent id.
    ///
    /// # Errors
    ///
    /// The [`LogicalAgentIdError`] naming the rule `token` breaks.
    pub fn new(token: impl Into<String>) -> Result<Self, LogicalAgentIdError> {
        let token = token.into();
        if token.is_empty() {
            return Err(LogicalAgentIdError::Empty);
        }
        if token.len() > Self::MAX_CHARS {
            return Err(LogicalAgentIdError::TooLong);
        }
        if !token.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        }) {
            return Err(LogicalAgentIdError::InvalidCharacter);
        }
        if token.starts_with(['-', '_']) {
            return Err(LogicalAgentIdError::InvalidStart);
        }
        if is_reserved_device_name(&token) {
            return Err(LogicalAgentIdError::ReservedName);
        }
        Ok(Self(token))
    }

    /// The id's token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LogicalAgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A repository's object format, from its object ids' length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectFormat {
    /// 40 hex digits.
    Sha1,
    /// 64 hex digits.
    Sha256,
}

/// A Git object id (commit, tree or blob): 40 or 64 lowercase hex digits,
/// as Git prints them, never the all-zero null id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitObjectId(String);

/// Why a text is not a Git object id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitObjectIdError {
    /// The text is neither 40 nor 64 characters long.
    #[error("a Git object id has 40 or 64 hex digits")]
    Length,
    /// The text holds a character other than `0-9a-f`.
    #[error("a Git object id is lowercase hex")]
    NotLowercaseHex,
    /// Every digit is `0`: Git's null id, which names no object.
    #[error("the null object id names no object")]
    Null,
}

impl GitObjectId {
    /// Validate `text` as an object id.
    ///
    /// # Errors
    ///
    /// The [`GitObjectIdError`] naming the rule `text` breaks.
    pub fn parse(text: &str) -> Result<Self, GitObjectIdError> {
        if text.len() != 40 && text.len() != 64 {
            return Err(GitObjectIdError::Length);
        }
        if !text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(GitObjectIdError::NotLowercaseHex);
        }
        if text.bytes().all(|byte| byte == b'0') {
            return Err(GitObjectIdError::Null);
        }
        Ok(Self(text.to_string()))
    }

    /// The id's hex digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The object format this id belongs to.
    #[must_use]
    pub fn format(&self) -> ObjectFormat {
        if self.0.len() == 40 {
            ObjectFormat::Sha1
        } else {
            ObjectFormat::Sha256
        }
    }
}

impl fmt::Display for GitObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A project's identity across devices (S9): the root commits reachable
/// from the handoff's base commit, sorted and deduplicated.
///
/// Any clone that holds the base commit, under any remote, computes the
/// same identity, and nothing is written to the repository. A repository
/// can have several roots (an orphan history merged in), so the identity
/// is the set, never "the first". Forks of one project share their roots;
/// the receiver's preview shows the remote as well. The text form is the
/// roots' ids joined by `,` in ascending order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectIdentity(Vec<GitObjectId>);

/// Why roots do not make a project identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectIdentityError {
    /// No root commit was given.
    #[error("a project identity needs at least one root commit")]
    NoRoots,
    /// Roots of both object formats: no single repository has them.
    #[error("the root commits mix SHA-1 and SHA-256 ids")]
    MixedFormats,
    /// More than [`ProjectIdentity::MAX_ROOTS`] distinct roots.
    #[error("the project has more than 512 root commits")]
    TooManyRoots,
    /// The text is not ascending, comma-separated object ids.
    #[error("the project identity is not ascending comma-separated object ids")]
    Malformed,
}

impl ProjectIdentity {
    /// The most distinct roots an identity holds, so an envelope stays
    /// bounded.
    pub const MAX_ROOTS: usize = 512;

    /// The identity of `roots`, in any order, duplicates allowed.
    ///
    /// # Errors
    ///
    /// [`ProjectIdentityError::NoRoots`], [`ProjectIdentityError::MixedFormats`]
    /// or [`ProjectIdentityError::TooManyRoots`].
    pub fn from_roots(
        roots: impl IntoIterator<Item = GitObjectId>,
    ) -> Result<Self, ProjectIdentityError> {
        let mut roots: Vec<GitObjectId> = roots.into_iter().collect();
        roots.sort();
        roots.dedup();
        let first = roots.first().ok_or(ProjectIdentityError::NoRoots)?;
        if roots.iter().any(|root| root.format() != first.format()) {
            return Err(ProjectIdentityError::MixedFormats);
        }
        if roots.len() > Self::MAX_ROOTS {
            return Err(ProjectIdentityError::TooManyRoots);
        }
        Ok(Self(roots))
    }

    /// Read the text form [`fmt::Display`] writes.
    ///
    /// # Errors
    ///
    /// [`ProjectIdentityError::Malformed`] unless `text` is strictly
    /// ascending, comma-separated object ids; otherwise as
    /// [`Self::from_roots`].
    pub fn parse(text: &str) -> Result<Self, ProjectIdentityError> {
        let roots = text
            .split(',')
            .map(GitObjectId::parse)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ProjectIdentityError::Malformed)?;
        if roots.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(ProjectIdentityError::Malformed);
        }
        Self::from_roots(roots)
    }

    /// The roots, ascending.
    #[must_use]
    pub fn roots(&self) -> &[GitObjectId] {
        &self.0
    }

    /// The roots' object format.
    #[must_use]
    pub fn format(&self) -> ObjectFormat {
        self.0[0].format()
    }
}

impl fmt::Display for ProjectIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, root) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            f.write_str(root.as_str())?;
        }
        Ok(())
    }
}

/// The Omnifrons-managed ref a handoff commit is published on (HTP-001 §
/// Initiation and discovery):
/// `refs/omnifrons/handoffs/<logical-agent-id>/<handoff-id>`.
///
/// Both components are valid ref-name components by construction, so the
/// ref is always a valid Git ref name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManagedRef {
    agent: LogicalAgentId,
    handoff: HandoffId,
}

/// Why a text is not a managed ref.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManagedRefError {
    /// The text is not `refs/omnifrons/handoffs/<agent>/<handoff>`.
    #[error("the ref is not under refs/omnifrons/handoffs/<agent>/<handoff>")]
    NotManaged,
    /// The agent component is not a logical agent id.
    #[error("the ref's agent component is invalid: {0}")]
    Agent(LogicalAgentIdError),
    /// The handoff component is not a handoff id.
    #[error("the ref's handoff component is invalid: {0}")]
    Handoff(HandoffIdError),
}

impl ManagedRef {
    /// The managed namespace, with its trailing `/`.
    pub const PREFIX: &'static str = "refs/omnifrons/handoffs/";

    /// The managed ref of `handoff` for `agent`.
    #[must_use]
    pub const fn new(agent: LogicalAgentId, handoff: HandoffId) -> Self {
        Self { agent, handoff }
    }

    /// Read a full managed ref name.
    ///
    /// # Errors
    ///
    /// [`ManagedRefError::NotManaged`] outside the namespace or with other
    /// than exactly two non-empty components below it; otherwise the
    /// component's own error.
    pub fn parse(text: &str) -> Result<Self, ManagedRefError> {
        let rest = text
            .strip_prefix(Self::PREFIX)
            .ok_or(ManagedRefError::NotManaged)?;
        let (agent, handoff) = rest.split_once('/').ok_or(ManagedRefError::NotManaged)?;
        if agent.is_empty() || handoff.contains('/') {
            return Err(ManagedRefError::NotManaged);
        }
        Ok(Self {
            agent: LogicalAgentId::new(agent).map_err(ManagedRefError::Agent)?,
            handoff: HandoffId::parse(handoff).map_err(ManagedRefError::Handoff)?,
        })
    }

    /// The ref's logical agent.
    #[must_use]
    pub const fn agent(&self) -> &LogicalAgentId {
        &self.agent
    }

    /// The ref's handoff.
    #[must_use]
    pub const fn handoff(&self) -> &HandoffId {
        &self.handoff
    }

    /// The exact refspec that publishes or fetches this ref,
    /// `<ref>:<ref>`: never forced (no leading `+`), never a pattern.
    #[must_use]
    pub fn push_refspec(&self) -> String {
        format!("{self}:{self}")
    }
}

impl fmt::Display for ManagedRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}/{}", Self::PREFIX, self.agent, self.handoff)
    }
}

/// The SHA-256 digest of a manifest's canonical bytes
/// ([`super::manifest::Manifest::canonical_bytes`]), which the application
/// computes through its hasher port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ManifestDigest(Sha256Digest);

impl ManifestDigest {
    /// Wrap a digest the application computed.
    #[must_use]
    pub const fn from_sha256(digest: Sha256Digest) -> Self {
        Self(digest)
    }

    /// Read 64 lowercase hex digits, or `None`.
    #[must_use]
    pub fn from_hex(text: &str) -> Option<Self> {
        Sha256Digest::from_hex(text)
            .filter(|digest| digest.to_hex() == text)
            .map(Self)
    }

    /// The 64 lowercase hex digits.
    #[must_use]
    pub fn to_hex(&self) -> String {
        self.0.to_hex()
    }

    /// The raw digest.
    #[must_use]
    pub const fn as_sha256(&self) -> &Sha256Digest {
        &self.0
    }
}

impl fmt::Display for ManifestDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}
