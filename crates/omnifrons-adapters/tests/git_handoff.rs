//! The handoff coordinators end to end over the real `GitCli` port and
//! `FsHandoffStore` (S2, S5-S10 of `odd/tasks/portable-work-handoff.md`):
//! `prepare`, `approve`, consent and `publish` on one repository whose
//! upstream is a bare repository, then `list_remote`, `receive_preview`
//! and `claim` on a second clone. Neither checkout's branch, index or
//! `HEAD` moves, and the remote ref is gone after the claim.
//!
//! The remote URL policy allows only https and ssh, so the bare upstream
//! is reached over `ssh://example.invalid/<path>` through a fake
//! `core.sshCommand` that runs Git's remote command locally: Unix only,
//! like the `git_cli` tests that need a script.

#![cfg(unix)]

// The `git_cli` tests' sandbox and test-side `git`, reused as they are.
#[allow(dead_code)]
#[path = "git_cli/support.rs"]
mod support;

#[path = "git_handoff/flow.rs"]
mod flow;

#[path = "git_handoff/probes.rs"]
mod probes;
