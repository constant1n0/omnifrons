//! The Proton Drive CLI side of [`crate::ProtonDriveCliBlobStore`]: the
//! runner that starts the approved `proton-drive` binary under a scrubbed
//! environment, and the parsers for the little it prints.
//!
//! The contract is the official CLI's, read from its source (the
//! `ProtonDriveApps/sdk` repository, commit f62d64338074b566cd5a3d1710a24fa38afacdd6, tag cs/v0.34.0,
//! `cli/src`): `--json` output is a streamed array for `list` and `trash`, one
//! summary object for `upload` and `download`, one object for `create-folder`;
//! errors are plain text on stderr with exit 1 and no code tells their kind
//! apart, so the runner and the store classify by a few stable stderr texts
//! and never carry stderr into an error or a log.

mod runner;
mod wire;

pub use runner::CliLimits;
pub(crate) use runner::{Class, Output, Runner, owner_only_builder};
pub(crate) use wire::{Failure, classify, parse_listing, parse_summary, parse_trash};
