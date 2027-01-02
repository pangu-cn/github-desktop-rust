//! Pure domain types and invariants.
//!
//! This crate deliberately has no I/O, serialization, async runtime, or UI
//! framework dependencies. Git command parsing and IPC presentation live in
//! the outer layers.

mod branch;
mod conflict;
mod diff;
mod history;
mod rebase;
mod remote;
mod repository;
mod status;

pub use branch::{BranchKind, BranchRef};
pub use conflict::{
    CombinedConflictDiff, CombinedConflictHunk, CombinedConflictLine, ConflictDetails,
    ConflictStage, ConflictStageContent, contains_conflict_markers,
};
pub use diff::{DiffHunk, DiffLine, DiffLineKind, DiffLineSelection, FileDiff};
pub use history::{CommitOutcome, CommitSummary};
pub use rebase::{RebaseTodoAction, RebaseTodoInstruction};
pub use remote::{
    RemoteFailureKind, RemoteOperation, RemoteProgress, RemoteProgressPhase, RemoteSyncOutcome,
    is_safe_remote_argument, is_safe_remote_branch_argument, remote_embeds_url_credentials,
};
pub use repository::{GitPath, RepositoryId, RepositoryKey, RepositoryRoot};
pub use status::{
    AheadBehind, BranchState, FileChange, FileChangeKind, RebaseEmptyMode, RebasePause,
    RebasePauseKind, RepositoryOperation, WorkingDirectoryStatus,
};
