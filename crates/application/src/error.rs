use ghd_contracts::{RemoteFailureKindView, RemoteFailureView, RemoteOperationView};
use ghd_domain::{RemoteFailureKind, RemoteOperation, RepositoryId};
use std::path::PathBuf;
use thiserror::Error;

/// Errors raised by a Git engine adapter. The application layer classifies
/// them for recovery and presentation; it does not inspect raw stderr again.
#[derive(Debug, Error)]
pub enum GitError {
    #[error("not a Git repository: {path}")]
    NotARepository { path: PathBuf, detail: String },

    #[error("could not run Git for {operation}: {source}")]
    Spawn {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("could not complete {operation}: {source}")]
    Io {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("Git {operation} failed (exit {exit_code:?}): {stderr}")]
    CommandFailed {
        operation: &'static str,
        exit_code: Option<i32>,
        stderr: String,
    },

    #[error("could not parse {operation} output: {message}")]
    Parse {
        operation: &'static str,
        message: String,
    },
}

/// A remote Git operation failed on its single adapter attempt.
///
/// `GitError` remains the local-operation error. Remote failures carry a
/// structured category so callers can show authentication, rejection, and
/// reachability problems differently without parsing stderr. `message` is the
/// credential-redacted, bounded Git stderr; it never contains a value supplied
/// to Git through our argv (credentials are rejected in remote URLs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSyncError {
    pub operation: RemoteOperation,
    pub kind: RemoteFailureKind,
    /// Exit status of the failed Git process; `None` when Git did not run.
    pub exit_code: Option<i32>,
    /// Credential-redacted Git stderr or a short adapter message.
    pub message: String,
}

impl RemoteSyncError {
    /// Error for a GitEngine implementation that leaves a remote port method
    /// at its default. The application never retries it.
    pub fn unsupported(operation: RemoteOperation) -> Self {
        Self {
            operation,
            kind: RemoteFailureKind::Other,
            exit_code: None,
            message: format!("this Git engine does not implement remote {operation}"),
        }
    }

    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Suggested user action. Localized presentation happens in the UI.
    pub fn recovery(&self) -> &'static str {
        match self.kind {
            RemoteFailureKind::Authentication => {
                "Check that your SSH key or credential is available to Git, then try again."
            }
            RemoteFailureKind::Rejected => {
                "Fetch and integrate the remote changes, or refresh the branch, before trying again."
            }
            RemoteFailureKind::Unreachable => {
                "Check the remote URL and your network connection, then try again."
            }
            RemoteFailureKind::Other => {
                "Read the Git message, refresh the repository, and try again."
            }
        }
    }

    /// Serializable view for callers that want the structured category in
    /// addition to the `CommandError` code/message/recovery shape.
    pub fn to_view(&self) -> RemoteFailureView {
        RemoteFailureView {
            operation: RemoteOperationView::from(self.operation),
            kind: RemoteFailureKindView::from(self.kind),
            exit_code: self.exit_code,
            message: self.message.clone(),
        }
    }
}

impl std::fmt::Display for RemoteSyncError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Git {} failed", self.operation.label())?;
        if let Some(exit_code) = self.exit_code {
            write!(formatter, " (exit {exit_code})")?;
        }
        if !self.message.is_empty() {
            write!(formatter, ": {}", self.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for RemoteSyncError {}

/// Errors at the application boundary.
#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Git(#[from] GitError),

    /// A remote command failed. It is returned after exactly one attempt; the
    /// caller refreshes the repository view instead of replaying the command.
    #[error(transparent)]
    Remote(#[from] RemoteSyncError),

    #[error("not a readable repository path: {path}")]
    InvalidPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("repository is not open: {0}")]
    RepositoryNotFound(RepositoryId),

    #[error("repository state is stale (expected revision {expected}, current revision {actual})")]
    StaleState { expected: u32, actual: u32 },

    #[error("there are no staged changes to commit")]
    NothingToCommit,

    #[error("repository has {count} conflicted file(s); resolve conflicts before committing")]
    ConflictedChanges { count: usize },

    #[error("invalid {field}: {message}")]
    InvalidInput {
        field: &'static str,
        message: String,
    },

    #[error("internal state error: {message}")]
    Internal { message: String },
}

impl AppError {
    /// Stable machine-readable code for the shell/UI error mapper.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Git(error) => match error {
                GitError::NotARepository { .. } => "not_a_repository",
                GitError::Spawn { .. } => "git_unavailable",
                GitError::Io { .. } => "git_io_failed",
                GitError::CommandFailed { .. } => "git_command_failed",
                GitError::Parse { .. } => "git_parse_failed",
            },
            Self::Remote(error) => error.code(),
            Self::InvalidPath { .. } => "invalid_path",
            Self::RepositoryNotFound(_) => "repository_not_found",
            Self::StaleState { .. } => "stale_state",
            Self::NothingToCommit => "nothing_to_commit",
            Self::ConflictedChanges { .. } => "conflicted_changes",
            Self::InvalidInput { .. } => "invalid_input",
            Self::Internal { .. } => "internal_error",
        }
    }

    /// Suggested user action. Localized presentation happens in the UI.
    pub fn recovery(&self) -> Option<&'static str> {
        match self {
            Self::Git(GitError::NotARepository { .. }) => {
                Some("Choose a folder inside a Git working tree.")
            }
            Self::Git(GitError::Spawn { .. }) => {
                Some("Install Git or configure the Git executable path.")
            }
            Self::Git(
                GitError::Io { .. } | GitError::CommandFailed { .. } | GitError::Parse { .. },
            ) => Some("Refresh the repository and try again."),
            Self::Remote(error) => Some(error.recovery()),
            Self::InvalidPath { .. } => Some("Check that the path exists and is readable."),
            Self::RepositoryNotFound(_) => Some("Open the repository again."),
            Self::StaleState { .. } => Some("Refresh the repository and try again."),
            Self::NothingToCommit => Some("Stage at least one change before committing."),
            Self::ConflictedChanges { .. } => {
                Some("Resolve every conflicted file, stage it, and try again.")
            }
            Self::InvalidInput { .. } => Some("Refresh the repository and try again."),
            Self::Internal { .. } => Some("Restart the application and report the issue."),
        }
    }
}
