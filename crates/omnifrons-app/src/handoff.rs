//! The portable-work handoff as application services (S1-S10 of
//! `odd/tasks/portable-work-handoff.md`; HTP-001; target architecture §
//! Initial portable-work contract): pure orchestration over the
//! [`HandoffGit`] and [`HandoffStore`] ports, the hasher and the clock.

pub mod git_port;
pub mod message;
pub mod record;
pub mod store;

pub use git_port::{ConfigFindingView, GitPortError, HandoffGit, RemoteRejection};
pub use record::UncertainReason;
pub use store::{HandoffStore, HandoffStoreError, Role, Terminal};
