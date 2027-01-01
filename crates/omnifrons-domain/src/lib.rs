//! Framework-independent domain core for Omnifrons.
//!
//! This crate depends on `std` and `thiserror` only (see
//! `docs/repository-layout.md` § Crate map). It never depends on Tauri,
//! Tokio, or any adapter, so that domain, scope, and process-terminal-state
//! contracts run and test without a desktop shell or an async runtime.

pub mod adapter;
pub mod definition;
pub mod definition_create;
pub mod definition_plan;
pub mod executable;
mod fences;
pub mod guidance;
pub mod handoff;
pub mod hosts;
pub mod memory_sync;
pub mod nesting;
pub mod outbox;
pub mod output;
pub mod publication;
pub mod redaction;
pub mod rich_text;
pub mod scope;
pub mod skills_index;
pub mod skills_safety;
pub mod switch_brief;
pub mod switch_check;
pub mod switch_checkpoint;
pub mod terminal;
pub mod terminal_input;
pub mod vault;
pub mod warnings;
pub mod wrong_root;
