//! Managed state for the portable-work handoff (`crate::ipc::handoff`):
//! the installed Git, located on first use and kept once found, and the
//! handoff store at `<app local data dir>/handoffs`, beside the switch's
//! checkpoints. The hasher and clock are the real ones every handoff port
//! set shares.
//!
//! Git is located lazily so a device without Git starts, and every
//! handoff command answers `git-unavailable` until Git is installed: a
//! failed lookup is not kept, the next command looks again.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use omnifrons_adapters::git_cli::{GitCliOptions, GitError, MINIMUM_GIT_VERSION};
use omnifrons_adapters::{FsHandoffStore, GitCli, Sha2Hasher};
use omnifrons_app::handoff::HandoffPorts;

use crate::executable_state::SystemClock;
use crate::ipc::dto::{ShellError, ShellErrorCode, ShellErrorDetail};

/// The handoff's managed state.
pub struct HandoffShellState {
    git: OnceLock<GitCli>,
    /// Held for each handoff step, so two steps never interleave (a
    /// double-clicked publish, a cancel during a slow push).
    steps: Mutex<()>,
    store: FsHandoffStore,
    hasher: Sha2Hasher,
    clock: SystemClock,
}

impl HandoffShellState {
    /// The state whose store is under `app_local_data_dir`; nothing is
    /// created until a handoff is recorded, and Git is not looked up yet.
    #[must_use]
    pub fn under(app_local_data_dir: &Path) -> Self {
        Self {
            git: OnceLock::new(),
            steps: Mutex::new(()),
            store: FsHandoffStore::under(app_local_data_dir),
            hasher: Sha2Hasher::new(),
            clock: SystemClock,
        }
    }

    /// The installed Git, located now if it was not yet. Runs `git
    /// --version`, so call it off the async runtime.
    ///
    /// # Errors
    ///
    /// `git-unavailable` ([`git_unavailable`]) when Git cannot be located
    /// or is too old.
    pub fn git(&self) -> Result<&GitCli, ShellError> {
        if let Some(git) = self.git.get() {
            return Ok(git);
        }
        let located = GitCli::locate(GitCliOptions::default()).map_err(|error| {
            tracing::warn!(
                reason = git_unavailable_reason(&error),
                "git is unavailable"
            );
            git_unavailable(&error)
        })?;
        // Two first uses may race: one located Git is kept, the other is
        // dropped with its own scratch directory.
        Ok(self.git.get_or_init(|| located))
    }

    /// Run one handoff step over the ports, after every other step has
    /// ended: steps run one at a time in this process, so a double-clicked
    /// publish or a cancel during a slow push cannot interleave their
    /// journal, ref and remote updates.
    ///
    /// # Errors
    ///
    /// As [`Self::git`], and `work`'s own errors.
    pub fn step<T>(
        &self,
        work: impl FnOnce(&HandoffPorts<'_>) -> Result<T, ShellError>,
    ) -> Result<T, ShellError> {
        let _step = crate::lock_recovery::lock(&self.steps, "handoff_steps");
        work(&self.ports()?)
    }

    /// The ports one handoff command runs over.
    ///
    /// # Errors
    ///
    /// As [`Self::git`].
    pub fn ports(&self) -> Result<HandoffPorts<'_>, ShellError> {
        Ok(HandoffPorts {
            git: self.git()?,
            store: &self.store,
            hasher: &self.hasher,
            clock: &self.clock,
        })
    }
}

/// The fixed reason token of a failed lookup: `not-found`,
/// `unsupported-version`, or `failed` (`git --version` did not answer as
/// documented).
fn git_unavailable_reason(error: &GitError) -> &'static str {
    match error {
        GitError::GitNotFound => "not-found",
        GitError::UnsupportedVersion { .. } => "unsupported-version",
        _ => "failed",
    }
}

/// The `git-unavailable` refusal for a failed lookup. The message names no
/// path: the reason token says which case it was.
pub(crate) fn git_unavailable(error: &GitError) -> ShellError {
    let reason = git_unavailable_reason(error);
    let (major, minor, patch) = MINIMUM_GIT_VERSION;
    let message = match reason {
        "not-found" => {
            "Git is not installed or not on the PATH; install Git to hand off work".to_string()
        }
        "unsupported-version" => {
            format!(
                "the installed Git is older than {major}.{minor}.{patch}, the minimum supported"
            )
        }
        _ => "the installed Git did not answer as expected".to_string(),
    };
    ShellError::with_detail(
        ShellErrorCode::GitUnavailable,
        &message,
        ShellErrorDetail::HandoffReason { reason },
    )
}

#[cfg(test)]
mod tests {
    use omnifrons_adapters::git_cli::{GitError, GitVersion, MINIMUM_GIT_VERSION};

    use super::{HandoffShellState, git_unavailable};
    use crate::ipc::dto::{ShellErrorCode, ShellErrorDetail};

    /// Two handoff steps never overlap: a double-clicked publish, or a
    /// cancel during a slow push, runs one step after the other.
    #[test]
    fn two_handoff_steps_never_overlap() {
        let dir =
            std::env::temp_dir().join(format!("omnifrons-handoff-steps-{}", std::process::id()));
        let state = HandoffShellState::under(&dir);
        let state = &state;
        std::thread::scope(|scope| {
            let (entered, first_inside) = std::sync::mpsc::channel();
            let (release, held) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                state
                    .step(move |_| {
                        entered.send(()).expect("entered");
                        held.recv().expect("released");
                        Ok(())
                    })
                    .expect("first step");
            });
            first_inside.recv().expect("the first step started");
            let (done, second) = std::sync::mpsc::channel();
            scope.spawn(move || {
                state.step(|_| Ok(())).expect("second step");
                done.send(()).expect("done");
            });
            let overlapped = second
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_ok();
            // Released before any assertion, so a failure never leaves the
            // first step waiting.
            release.send(()).expect("release");
            assert!(
                !overlapped,
                "the second step ran while the first held the steps"
            );
            second
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the second step runs once the first ends");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failed lookup answers `git-unavailable` with its reason token and
    /// a fixed message.
    #[test]
    fn a_failed_git_lookup_is_git_unavailable_with_its_reason() {
        let old = GitVersion::parse("git version 2.20.1").expect("version");
        let cases = [
            (GitError::GitNotFound, "not-found"),
            (
                GitError::UnsupportedVersion {
                    found: old,
                    minimum: MINIMUM_GIT_VERSION,
                },
                "unsupported-version",
            ),
            (
                GitError::Malformed {
                    operation: "version",
                    detail: "/home/someone/.config".to_string(),
                },
                "failed",
            ),
        ];
        for (error, reason) in cases {
            let refused = git_unavailable(&error);
            assert_eq!(refused.code, ShellErrorCode::GitUnavailable);
            assert_eq!(
                serde_json::to_value(&refused).expect("json")["code"],
                serde_json::json!("git-unavailable")
            );
            assert_eq!(
                refused.detail,
                Some(ShellErrorDetail::HandoffReason { reason })
            );
            assert!(!refused.message.contains('/'), "{}", refused.message);
        }
    }
}
