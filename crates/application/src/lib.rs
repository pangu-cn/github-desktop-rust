//! Business use cases, ports, and application orchestration.
//!
//! This crate has no dependency on GPUI or another UI toolkit. The desktop
//! shell is a thin adapter over [`RepositoryService`].

mod coordinator;
mod error;
mod ports;
mod service;

pub use coordinator::{RepositoryCoordinator, RepositoryWriteGuard};
pub use error::{AppError, GitError, RemoteSyncError};
pub use ports::GitEngine;
pub use service::RepositoryService;
