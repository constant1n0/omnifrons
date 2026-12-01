//! What a [`super::GitCli`] call can fail with.

use std::fmt;
use std::time::Duration;

use super::types::GitPath;
use super::version::GitVersion;

/// A failed Git adapter call. Every `stderr` here already went through
/// `omnifrons_domain::redaction::scrub_secrets` (and is capped), so a log
/// or the UI can show it as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitError {
    /// No `git` executable on the configured `PATH`.
    GitNotFound,
    /// The installed Git is older than the adapter's flags need.
    UnsupportedVersion {
        found: GitVersion,
        minimum: (u32, u32, u32),
    },
    /// Spawning Git, or reading/writing a local file around it, failed.
    Io {
        operation: &'static str,
        kind: std::io::ErrorKind,
        message: String,
    },
    /// Git ran past its deadline and was killed (with its process group on
    /// Unix).
    TimedOut {
        operation: &'static str,
        after: Duration,
    },
    /// The remote refused the credentials, or none were available without
    /// a prompt (prompts are disabled).
    AuthenticationFailed {
        operation: &'static str,
        stderr: String,
    },
    /// The remote could not be reached or does not exist.
    RemoteUnavailable {
        operation: &'static str,
        stderr: String,
    },
    /// Git exited unsuccessfully for any other reason.
    Failed {
        operation: &'static str,
        code: Option<i32>,
        stderr: String,
    },
    /// Git wrote more to `stream` (`stdout` or `stderr`) than the call
    /// allows (`limit` bytes): the adapter stopped reading and killed the
    /// call (with its process group on Unix) rather than buffer it all.
    /// A remote that advertises a huge ref list, an oversized object, or a
    /// helper flooding stderr ends here.
    OutputTooLarge {
        operation: &'static str,
        stream: &'static str,
        limit: usize,
    },
    /// Git's output did not have the documented shape.
    Malformed {
        operation: &'static str,
        detail: String,
    },
    /// An argument the adapter refuses to pass to Git (a remote or ref
    /// that would read as an option, a relative worktree path, ...).
    InvalidArgument {
        operation: &'static str,
        detail: String,
    },
    /// A candidate path the adapter cannot turn into a tree entry.
    UnsupportedPath { path: GitPath, problem: PathProblem },
    /// A configured filter driver whose name no `-c` option can address
    /// (Git splits `-c` at the first `=`; an `=`, a newline, or bytes that
    /// are not UTF-8 in the name), so the adapter cannot turn it off. A
    /// call that would run it (a status, a worktree checkout) is refused
    /// instead. `driver` is redacted for display.
    UnsupportedFilterDriver { driver: String },
}

/// Why [`GitError::UnsupportedPath`] refused a candidate path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathProblem {
    /// Not a plain relative path (`..`, `.git`, empty component, ...).
    Unsafe,
    /// A parent directory is a symbolic link, so reading the path would
    /// follow it.
    BehindSymlink,
    /// Nothing exists at the path, yet it was selected for inclusion.
    Missing,
    /// Neither a regular file nor a symbolic link (directory, socket,
    /// device, ...).
    NotAFileOrSymlink,
    /// Larger than the request's byte limit.
    TooLarge,
    /// A submodule pointer in the base tree, which a candidate cannot
    /// overwrite with file bytes.
    Gitlink,
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitNotFound => f.write_str("no git executable found on PATH"),
            Self::UnsupportedVersion { found, minimum } => write!(
                f,
                "git {found} is older than the minimum {}.{}.{}",
                minimum.0, minimum.1, minimum.2
            ),
            Self::Io {
                operation, message, ..
            } => write!(f, "git {operation}: {message}"),
            Self::TimedOut { operation, after } => {
                write!(f, "git {operation} timed out after {after:?}")
            }
            Self::AuthenticationFailed { operation, stderr } => {
                write!(f, "git {operation}: authentication failed: {stderr}")
            }
            Self::RemoteUnavailable { operation, stderr } => {
                write!(f, "git {operation}: remote unavailable: {stderr}")
            }
            Self::Failed {
                operation,
                code,
                stderr,
            } => write!(f, "git {operation} failed ({code:?}): {stderr}"),
            Self::OutputTooLarge {
                operation,
                stream,
                limit,
            } => write!(
                f,
                "git {operation}: {stream} exceeded its limit of {limit} bytes; the call was stopped"
            ),
            Self::Malformed { operation, detail } => {
                write!(f, "git {operation}: unexpected output: {detail}")
            }
            Self::InvalidArgument { operation, detail } => {
                write!(f, "git {operation}: refused argument: {detail}")
            }
            Self::UnsupportedPath { path, problem } => {
                write!(f, "candidate path {path} refused: {problem:?}")
            }
            Self::UnsupportedFilterDriver { driver } => write!(
                f,
                "filter driver {driver:?} cannot be turned off for this call, so it was refused"
            ),
        }
    }
}

impl std::error::Error for GitError {}

impl GitError {
    pub(super) fn io(operation: &'static str, error: &std::io::Error) -> Self {
        Self::Io {
            operation,
            kind: error.kind(),
            message: omnifrons_domain::redaction::scrub_secrets(&error.to_string()),
        }
    }

    pub(super) fn malformed(operation: &'static str, detail: impl Into<String>) -> Self {
        Self::Malformed {
            operation,
            detail: detail.into(),
        }
    }

    pub(super) fn invalid(operation: &'static str, detail: impl Into<String>) -> Self {
        Self::InvalidArgument {
            operation,
            detail: detail.into(),
        }
    }
}
