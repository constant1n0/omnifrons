//! The portable-work handoff coordinators (`omnifrons_app::handoff`; S2,
//! S5, S7-S10 of `odd/tasks/portable-work-handoff.md`, task T4) through
//! their public API, over an in-memory Git model and store.
//!
//! Only compiled with `--features contract-tests`: the fake hasher and the
//! fixed clock live behind that feature.

#![cfg(feature = "contract-tests")]

// A test target's root resolves `mod x;` beside itself, so each module
// names its file under `tests/handoff/` explicitly.
#[path = "handoff/support.rs"]
mod support;

#[path = "handoff/consent.rs"]
mod consent;
#[path = "handoff/prepare.rs"]
mod prepare;
#[path = "handoff/publish.rs"]
mod publish;
#[path = "handoff/receive.rs"]
mod receive;
#[path = "handoff/resume.rs"]
mod resume;
#[path = "handoff/vector.rs"]
mod vector;
