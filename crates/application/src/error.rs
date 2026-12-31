use ghd_domain::RepositoryId;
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

/// Errors at the application boundary.
#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Git(#[from] GitError),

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
