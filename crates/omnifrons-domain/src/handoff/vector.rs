//! The handoff's state vector as envelope minor 1 carries it
//! (HTP-001 § State vector and envelope; handoff-resume S2, S4, S5).
//!
//! Beyond the workspace plane the envelope already holds, the vector
//! carries three things:
//! - the **task**: text the user previewed and approved, checked so it
//!   holds no secret-shaped value and no absolute filesystem path
//!   (HTP-001-R18);
//! - the **runtime plane**: the source adapter's id and how its last run
//!   ended. Only a proven end travels, because prepare refuses a run that
//!   is not observed ended with every descendant stopped;
//! - the **memory plane**: the legacy records are always `uncertain`,
//!   reason `no-sync-profile`, so a receiver never renders the handoff
//!   `claimable` from them (the pre-alpha exception to HTP-001-R4 and
//!   RSP-001-R9). From envelope minor 2 the plane may also carry what the
//!   Engram Git Sync profile observed on the source device.
//!
//! Knowledge and delivery files ride the workspace commit with no plane
//! record. Nothing signs the vector, and it names no source device and no
//! writer epoch.
//!
//! The absolute-path check is a heuristic, like the secret check: it
//! cannot prove absence.

use super::credential_scan::{ContentScan, scan_content};
use super::ids::LogicalAgentId;
use crate::memory_sync::MemoryContinuity;
use crate::switch_brief::BRIEF_GOAL_MAX_BYTES;

/// The task a handoff carries: the goal the resumed harness receives,
/// trimmed and checked by [`HandoffTask::new`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HandoffTask(String);

/// Why a text cannot travel as a handoff's task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum TaskError {
    /// Nothing but whitespace.
    #[error("the task is empty")]
    Empty,
    /// Over [`HandoffTask::MAX_BYTES`].
    #[error("the task exceeds 2048 bytes")]
    TooLong,
    /// A control character other than a line feed or a tab.
    #[error("the task holds a control character")]
    ControlCharacter,
    /// A value the secret scan redacts.
    #[error("the task holds a secret-shaped value")]
    SecretShaped,
    /// An absolute filesystem path (HTP-001-R18).
    #[error("the task names an absolute filesystem path")]
    AbsolutePath,
}

impl TaskError {
    /// The stable token for this reason.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::TooLong => "too-long",
            Self::ControlCharacter => "control-character",
            Self::SecretShaped => "secret-shaped",
            Self::AbsolutePath => "absolute-path",
        }
    }
}

impl HandoffTask {
    /// The most bytes a task holds: what the startup brief quotes of a goal.
    pub const MAX_BYTES: usize = BRIEF_GOAL_MAX_BYTES;

    /// `text`, trimmed, as a task.
    ///
    /// # Errors
    ///
    /// The first [`TaskError`] that applies, in this order: empty, too
    /// long, a control character (only `\n` and `\t` are allowed),
    /// secret-shaped content, an absolute path.
    pub fn new(text: impl AsRef<str>) -> Result<Self, TaskError> {
        let text = text.as_ref().trim();
        if text.is_empty() {
            return Err(TaskError::Empty);
        }
        if text.len() > Self::MAX_BYTES {
            return Err(TaskError::TooLong);
        }
        if text
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        {
            return Err(TaskError::ControlCharacter);
        }
        if scan_content(text.as_bytes()) != ContentScan::Clean {
            return Err(TaskError::SecretShaped);
        }
        if names_absolute_path(text) {
            return Err(TaskError::AbsolutePath);
        }
        Ok(Self(text.to_string()))
    }

    /// The task's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `text` names an absolute path where a word starts: at the
/// text's start or after any character that is not a letter, a digit,
/// `.`, `_`, `/` or `\` (Unicode whitespace, `:`, `>` and every other
/// punctuation mark included):
/// - Unix: `/` then a letter, digit, `.`, `_`, `-`, `~` or `@`, or `//`
///   then such a character and a word holding another `/` (not after `:`,
///   so a URL's authority and a `//comment` pass);
/// - home: `~/` or `~user/`;
/// - Windows: one letter, `:`, then `\` or `/`;
/// - UNC: `\\` then a letter or digit, and the `\\?\` and `\\.\` device
///   prefixes;
/// - a `file:` URL, in any case.
///
/// `https://host/a/b`, `src/main.rs`, `./a`, `../a`, `and/or`, `a / b` and
/// `// note` do not match. A slash command or an API route (`/compact`,
/// `/v1/users`) does, since it cannot be told from a path.
fn names_absolute_path(text: &str) -> bool {
    let mut previous: Option<char> = None;
    for (index, ch) in text.char_indices() {
        if previous.is_none_or(starts_word_after) && starts_absolute_path(&text[index..], previous)
        {
            return true;
        }
        previous = Some(ch);
    }
    false
}

/// Whether a path may start right after `ch`.
fn starts_word_after(ch: char) -> bool {
    !(ch.is_alphanumeric() || matches!(ch, '.' | '_' | '/' | '\\'))
}

fn starts_absolute_path(rest: &str, previous: Option<char>) -> bool {
    let path_char = |ch: Option<char>| {
        ch.is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | '~' | '@'))
    };
    let mut chars = rest.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('/'), Some('/'), next) => {
            // POSIX may treat a leading `//` as absolute. A URL's `//`
            // follows `:`, and a `//comment` has no second slash.
            let word = rest[2..]
                .split(|ch: char| {
                    ch.is_whitespace()
                        || matches!(
                            ch,
                            '"' | '\'' | '`' | ')' | ']' | '}' | '>' | ',' | ';' | '|'
                        )
                })
                .next()
                .unwrap_or_default();
            previous != Some(':') && path_char(next) && word.contains('/')
        }
        (Some('/'), next, _) => path_char(next),
        (Some('~'), _, _) => {
            let user = rest[1..].trim_start_matches(|ch: char| {
                ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-')
            });
            user.starts_with('/')
        }
        (Some(letter), Some(':'), Some('\\' | '/')) => letter.is_ascii_alphabetic(),
        (Some('\\'), Some('\\'), Some(next)) => {
            next.is_alphanumeric() || rest[2..].starts_with("?\\") || rest[2..].starts_with(".\\")
        }
        _ => rest
            .get(..5)
            .is_some_and(|head| head.eq_ignore_ascii_case("file:")),
    }
}

/// An adapter id as a token: the syntax of a [`LogicalAgentId`], so a
/// receiver keeps an adapter its build does not know.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AdapterToken(String);

impl AdapterToken {
    /// `token` when it is 1 to 64 lowercase letters, digits, `-` or `_`.
    #[must_use]
    pub fn new(token: &str) -> Option<Self> {
        LogicalAgentId::new(token)
            .ok()
            .map(|_| Self(token.to_string()))
    }

    /// The token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How the source workspace's last run ended: only proven ends travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunOutcome {
    /// No run was live or retained.
    NoRun,
    /// It exited, with its code when the platform reported one.
    Exited {
        /// The exit code.
        code: Option<i32>,
    },
    /// It was killed after a stop deadline.
    Killed,
}

impl RunOutcome {
    /// The token, in the switch checkpoint's spelling: `none`, `exited`,
    /// `exited:<code>` or `killed`.
    #[must_use]
    pub fn as_token(self) -> String {
        match self {
            Self::NoRun => "none".to_string(),
            Self::Exited { code: None } => "exited".to_string(),
            Self::Exited { code: Some(code) } => format!("exited:{code}"),
            Self::Killed => "killed".to_string(),
        }
    }

    /// The outcome `token` names, or `None` when it names none (an unproven
    /// end such as `not-terminal` or `orphan-risk-uncertain` included).
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "none" => Some(Self::NoRun),
            "exited" => Some(Self::Exited { code: None }),
            "killed" => Some(Self::Killed),
            other => {
                let code = other.strip_prefix("exited:")?;
                let parsed = code.parse::<i32>().ok()?;
                (parsed.to_string() == code).then_some(Self::Exited { code: Some(parsed) })
            }
        }
    }
}

/// The runtime plane: the source adapter and how its last run ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimePlane {
    /// The adapter the source workspace ran.
    pub adapter: AdapterToken,
    /// How its last run ended.
    pub run: RunOutcome,
}

/// The memory plane.
///
/// Whatever the variant, the legacy records stay `uncertain` and
/// `no-sync-profile` ([`Self::state`], [`Self::reason`]), so an envelope
/// reader older than minor 2 still accepts the envelope and reads the memory
/// as not travelling. The observed continuity travels beside them, from
/// envelope minor 2 ([`Self::observed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryPlane {
    /// No synchronization profile observed the memory: `uncertain`,
    /// reason `no-sync-profile`. The memory does not travel.
    NotObserved,
    /// The Engram Git Sync profile observed the memory on the source
    /// device (RSP-001 Profile A).
    Observed(MemoryContinuity),
}

impl std::hash::Hash for MemoryPlane {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::NotObserved => 0_u8.hash(state),
            Self::Observed(continuity) => {
                1_u8.hash(state);
                continuity.state().hash(state);
                continuity.reason().hash(state);
                continuity.watermark().hash(state);
            }
        }
    }
}

impl MemoryPlane {
    /// The legacy state token: `uncertain` for every variant, frozen so
    /// older readers accept the envelope.
    #[must_use]
    pub const fn state(&self) -> &'static str {
        "uncertain"
    }

    /// The legacy reason token: `no-sync-profile` for every variant.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        "no-sync-profile"
    }

    /// The observed continuity, when a profile observed the memory.
    #[must_use]
    pub const fn observed(&self) -> Option<&MemoryContinuity> {
        match self {
            Self::NotObserved => None,
            Self::Observed(continuity) => Some(continuity),
        }
    }

    /// The plane the legacy `state` and `reason` records name, if this
    /// build knows it: always [`Self::NotObserved`].
    #[must_use]
    pub fn parse(state: &str, reason: &str) -> Option<Self> {
        (state == Self::NotObserved.state() && reason == Self::NotObserved.reason())
            .then_some(Self::NotObserved)
    }
}

/// The state vector's planes beyond the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StateVector {
    /// The task, when the user approved one.
    pub task: Option<HandoffTask>,
    /// The runtime plane.
    pub runtime: RuntimePlane,
    /// The memory plane.
    pub memory: MemoryPlane,
}
