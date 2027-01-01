//! Typed IPC surface for the Tauri shell: wire data shapes (`dto`) and the
//! commands that produce and consume them (`commands`).

pub mod catalog_repair;
pub mod commands;
pub mod definition;
pub mod dto;
pub mod guidance;
pub mod handoff;
pub mod memory;
pub mod provider;
pub mod publication;
pub mod recovery;
pub mod rich_text;
pub mod switch;
pub mod vault;
pub mod wrong_root;
