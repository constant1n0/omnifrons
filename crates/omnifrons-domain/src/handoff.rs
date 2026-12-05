//! The portable-work handoff, workspace plane (pre-alpha contract,
//! `docs/target-architecture.md` § Initial portable-work contract;
//! `docs/handoff-transaction-protocol.md`, HTP-001): pure shapes and
//! rules, no I/O.
//!
//! - [`ids`]: the handoff id, the logical agent id, Git object ids, the
//!   project identity from the repository's root commits, the managed ref
//!   `refs/omnifrons/handoffs/<logical-agent-id>/<handoff-id>` and the
//!   manifest digest.
//! - [`manifest`]: repository-relative paths, manifest entries and the
//!   manifest's canonical bytes, which the application hashes with
//!   SHA-256.
//! - [`candidate`]: what one path's facts make of it (included, excluded
//!   with its class, or blocked with its reasons), the preview, the
//!   approval binding and its drift check.
//! - [`credential_scan`]: credential path rules and the content check.
//! - [`state`]: the HTP-001-R1 state machine.
//! - [`envelope`]: the unsigned local envelope.
//! - [`vector`]: the state vector's task, runtime and memory planes.
//! - [`remote`]: the remote URL policy.
//!
//! Nothing here reads a file, runs Git or hashes: the application layer
//! gathers the facts through its ports and hands them in.

pub mod candidate;
pub mod credential_scan;
pub mod envelope;
pub mod ids;
pub mod manifest;
mod records;
pub mod remote;
pub mod state;
pub mod vector;

pub use records::FramingError;
