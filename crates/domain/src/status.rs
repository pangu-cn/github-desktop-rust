use crate::repository::GitPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AheadBehind {
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchState {
    pub oid: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub detached: bool,
    pub unborn: bool,
    pub ahead_behind: Option<AheadBehind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: GitPath,
    pub original_path: Option<GitPath>,
    pub kind: FileChangeKind,
    pub staged: bool,
    pub unstaged: bool,
    pub conflicted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingDirectoryStatus {
    pub branch: BranchState,
    pub files: Vec<FileChange>,
}

/// A Git operation that is currently paused in the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl RepositoryOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }
}

/// How a rebase handles a commit that becomes empty while it is replayed.
///
/// Git's clean-cherry-pick prefilter is bypassed by the adapter so that the
/// selected mode also applies to commits Git recognizes as already upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseEmptyMode {
    Drop,
    Keep,
    Stop,
}

/// The reason Git has paused an in-progress rebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebasePauseKind {
    /// Unmerged paths remain; this takes precedence over the other reasons.
    Conflict,
    /// An interactive `edit` stop; `rebase-merge/amend` identifies the commit
    /// that has already been applied and may be amended.
    Edit,
    /// An interactive `reword` step whose message editor did not finish.
    Reword,
    /// An interactive `squash` step whose combined-message editor did not
    /// finish. The staged changes are ready to be folded into HEAD; the next
    /// commit must use the user's edited combined message.
    Squash,
    /// An interactive `fixup -c` step whose message editor did not finish.
    /// Like Squash, the staged changes must be folded into HEAD with the
    /// user's edited message, while the fixup message is the initial base.
    FixupMessage,
    /// An interactive `exec` command failed after its preceding picks were
    /// applied. Git leaves the rebase paused and expects Continue to resume at
    /// the next instruction; the command is not rerun automatically.
    ExecFailed,
    /// An interactive `break` instruction has been reached.
    Break,
    /// No conflicts or staged changes remain, but Git has not committed the
    /// current pick. Continuing drops this empty commit; it can instead be
    /// kept explicitly.
    EmptyCommit,
    /// Any other paused rebase step, including a resolved conflict whose
    /// staged result is ready for Continue.
    Other,
}

/// Details about the current rebase pause. Fields are best-effort metadata
/// from Git's rebase state files; `kind` is the authoritative classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebasePause {
    pub kind: RebasePauseKind,
    pub commit_oid: Option<String>,
    pub subject: Option<String>,
    /// Full prepared commit message from Git's rebase state, when available.
    /// Reword, Squash, and Fixup-message pauses use this as the editable
    /// initial message.
    pub message: Option<String>,
}
