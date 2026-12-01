//! `GitCli` against real temporary repositories (S2, S4-S9 of
//! `odd/tasks/portable-work-handoff.md`, task T1).
//!
//! Every fixture lives in its own sandbox under the system temporary
//! directory with its own `HOME` and XDG config directory, so neither the
//! adapter nor the test-side `git` reads the user's global configuration.
//! Tests that need a shell script (hooks, filters, an SSH command) are
//! Unix-only; the rest run on every platform.

// A test target's root resolves `mod x;` beside itself, so each module
// names its file under `tests/git_cli/` explicitly.
#[path = "git_cli/support.rs"]
mod support;

#[path = "git_cli/config.rs"]
mod config;
#[path = "git_cli/exec.rs"]
mod exec;
#[path = "git_cli/remote.rs"]
mod remote;
#[path = "git_cli/repo.rs"]
mod repo;
#[path = "git_cli/status.rs"]
mod status;
#[path = "git_cli/tree.rs"]
mod tree;
