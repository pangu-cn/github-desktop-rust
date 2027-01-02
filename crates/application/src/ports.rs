use async_trait::async_trait;
use ghd_domain::{
    BranchRef, CommitOutcome, CommitSummary, ConflictDetails, ConflictStage, DiffLineSelection,
    FileDiff, GitPath, RebaseEmptyMode, RebasePause, RebaseTodoInstruction, RemoteOperation,
    RemoteSyncOutcome, RepositoryKey, RepositoryOperation, RepositoryRoot, WorkingDirectoryStatus,
};
use std::path::Path;

use crate::{GitError, RemoteSyncError};

/// Outbound boundary for local Git behavior.
///
/// The first implementation uses the Git CLI. A later `gix` adapter may
/// implement only proven read-only subsets behind the same port.
#[async_trait]
pub trait GitEngine: Send + Sync {
    /// Resolve an arbitrary path to a Git working tree root.
    async fn discover(&self, path: &Path) -> Result<RepositoryRoot, GitError>;

    /// Read the working tree status for an opened repository root.
    async fn status(&self, root: &RepositoryRoot) -> Result<WorkingDirectoryStatus, GitError>;

    /// List local and remote branch refs. Symbolic refs such as `origin/HEAD`
    /// are excluded by the adapter.
    async fn branches(&self, root: &RepositoryRoot) -> Result<Vec<BranchRef>, GitError>;

    /// Read a bounded list of commits reachable from `revision`.
    async fn history(
        &self,
        root: &RepositoryRoot,
        revision: &str,
        limit: u32,
    ) -> Result<Vec<CommitSummary>, GitError>;

    /// Read a unified diff for one working-tree file. If `old_path` is set,
    /// both paths are passed so Git can detect renames/copies.
    async fn diff(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        staged: bool,
    ) -> Result<FileDiff, GitError>;

    /// Read the unmerged index stages for one path. Returns `None` when Git has
    /// no unmerged entries for that path. Stage contents are raw blob bytes;
    /// presentation converts them to display text.
    async fn conflict_details(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
    ) -> Result<Option<ConflictDetails>, GitError>;

    /// Replace the working-tree file with the selected unmerged stage's
    /// content. The index stays unmerged; a separate Mark resolved is required.
    async fn take_conflict_side(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        stage: ConflictStage,
    ) -> Result<(), GitError>;

    /// Replace one conflicted working-tree file with UTF-8 text. The index
    /// stays unmerged and the caller must validate revision, conflict and
    /// current-content guards before invoking this write.
    async fn write_conflict_worktree_file(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        content: &str,
    ) -> Result<(), GitError>;

    /// Identify the Git state shared by this repository and its worktrees.
    async fn repository_key(&self, root: &RepositoryRoot) -> Result<RepositoryKey, GitError>;

    /// Stage the current working-tree state for the given paths.
    async fn stage(&self, root: &RepositoryRoot, paths: &[GitPath]) -> Result<(), GitError>;

    /// Remove staged entries for the given paths while keeping the worktree.
    async fn unstage(
        &self,
        root: &RepositoryRoot,
        paths: &[GitPath],
        unborn: bool,
    ) -> Result<(), GitError>;

    /// Apply one or more selected hunks to the index in one patch, leaving the
    /// working tree untouched.
    ///
    /// `source_staged == false` uses the index-to-worktree diff and applies the
    /// selected hunk forward, staging only that hunk. `source_staged == true`
    /// uses the HEAD-to-index diff with the same path/old_path and applies the
    /// selected hunk in reverse, unstaging only that hunk. The adapter must
    /// build the patch from fresh raw Git diff bytes so context, CRLF endings,
    /// and no-newline notes are preserved. Indices are hunk positions in the
    /// same diff side, in any order; repeated indices must not duplicate patch
    /// content.
    async fn apply_hunks(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        source_staged: bool,
        hunk_indices: &[usize],
    ) -> Result<(), GitError>;

    /// Apply only selected added/removed lines to the index in one patch,
    /// leaving the working tree untouched.
    ///
    /// The adapter builds the patch from fresh raw Git diff bytes. When
    /// `source_staged == false`, it stages the selected lines from the
    /// index-to-worktree diff. When `source_staged == true`, it builds a
    /// patch from the current index back toward HEAD and applies it forward,
    /// so only the selected staged lines are unstaged. The caller validates
    /// the fingerprint, hunk/line bounds, and change-line kinds.
    async fn apply_lines(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        source_staged: bool,
        line_selections: &[DiffLineSelection],
    ) -> Result<(), GitError>;

    /// Discard the unstaged working-tree changes for the given paths while
    /// keeping the index (and therefore any staged content) unchanged.
    ///
    /// When `untracked` is true, the named untracked files are removed instead.
    async fn discard_worktree(
        &self,
        root: &RepositoryRoot,
        paths: &[GitPath],
        untracked: bool,
    ) -> Result<(), GitError>;

    /// Create a local branch at HEAD and make it the current branch.
    async fn create_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError>;

    /// Switch to an existing local branch.
    async fn switch_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError>;

    /// Safely delete a local branch. Git must refuse unmerged or checked-out
    /// branches rather than force-deleting them.
    async fn delete_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError>;

    /// Detect a paused merge, rebase, cherry-pick, or revert in the worktree.
    async fn operation_state(
        &self,
        root: &RepositoryRoot,
    ) -> Result<Option<RepositoryOperation>, GitError>;

    /// Merge a validated local branch name into the current branch. Git leaves
    /// conflict state behind and returns a command failure when it cannot
    /// complete automatically.
    async fn merge_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError>;

    /// Rebase the current branch onto a validated local branch name. Git leaves
    /// the rebase state behind and returns a command failure when it pauses on
    /// a conflict or (in Stop mode) on a commit that becomes empty. Implementors
    /// must pass the selected `--empty` mode and reapply clean cherry-picks so
    /// that the mode applies consistently to commits that are already upstream.
    async fn rebase_branch(
        &self,
        root: &RepositoryRoot,
        name: &str,
        empty_mode: RebaseEmptyMode,
    ) -> Result<(), GitError>;

    /// List the commits in `target..HEAD` from oldest to newest for an
    /// interactive rebase plan, capped at `limit`. Implementations must not
    /// filter by patch equivalence because the interactive path reapplies
    /// clean cherry-picks. The application rejects merge commits and
    /// non-linear histories before presenting or executing a plan.
    async fn rebase_todo_commits(
        &self,
        root: &RepositoryRoot,
        name: &str,
        limit: u32,
    ) -> Result<Vec<CommitSummary>, GitError>;

    /// Run `git rebase --interactive` using the app-provided ordered plan.
    ///
    /// The adapter installs the plan through `GIT_SEQUENCE_EDITOR`, passes the
    /// selected `--empty` mode with `--reapply-cherry-picks`, and preserves
    /// Git's normal conflict/edit/reword/squash stops. Reword and Squash steps
    /// must pause for the application's message editor instead of
    /// auto-accepting Git's prepared message.
    async fn rebase_interactive(
        &self,
        root: &RepositoryRoot,
        name: &str,
        empty_mode: RebaseEmptyMode,
        todo: &[RebaseTodoInstruction],
    ) -> Result<(), GitError>;

    /// Best-effort classification of a paused rebase from Git's state files.
    /// Returns `None` when no rebase state is present. Conflict precedence is
    /// applied by the application, which has the fresh status.
    async fn rebase_pause_state(
        &self,
        root: &RepositoryRoot,
    ) -> Result<Option<RebasePause>, GitError>;

    /// At an empty-commit rebase stop, create the empty commit reusing the
    /// stopped commit's message and author, then continue. The application
    /// verifies that Git is actually stopped at an empty pick before calling.
    async fn keep_empty_rebase_commit(&self, root: &RepositoryRoot) -> Result<(), GitError>;

    /// Replace only the message of the commit at a paused reword step. The
    /// implementation must not change the commit's tree or author and must
    /// leave the rebase paused for a subsequent Continue. The application
    /// validates that Git is stopped at a reword pause and that the message is
    /// non-empty before calling this method.
    async fn amend_reword_commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
    ) -> Result<(), GitError>;

    /// Complete a paused combined-message stop (`squash` or `fixup -c`):
    /// replace HEAD (the first commit of the combination) with a commit
    /// containing the staged result and the edited combined message, preserving
    /// HEAD's author, then leave the rebase paused for the subsequent Continue.
    /// The application validates the pause kind and that the message is
    /// non-empty before calling this method.
    async fn complete_combined_commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
    ) -> Result<(), GitError>;

    /// Cherry-pick validated commits in oldest-to-newest order. When
    /// `allow_empty` is true, initially empty commits are preserved with
    /// Git's `--allow-empty` behavior instead of failing. The application
    /// validates the chain, options, and operation state before invoking Git.
    async fn cherry_pick_commits(
        &self,
        root: &RepositoryRoot,
        oids: &[String],
        allow_empty: bool,
    ) -> Result<(), GitError>;

    /// Revert one validated commit on the current branch, using Git's default
    /// revert message without opening an editor.
    async fn revert_commit(&self, root: &RepositoryRoot, oid: &str) -> Result<(), GitError>;

    /// Continue the named in-progress operation using Git's prepared message.
    /// The application checks that the state still exists, that no conflicts
    /// remain, and only then calls this method.
    async fn continue_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError>;

    /// Abort the named in-progress operation and restore the pre-operation
    /// worktree and HEAD.
    async fn abort_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError>;

    /// Skip the current step of a paused rebase, cherry-pick, or revert.
    /// Merge has no skip operation and must be rejected by the adapter.
    async fn skip_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError>;

    /// Clear a paused operation's Git state without restoring the pre-operation
    /// index or working tree. Merge, rebase, cherry-pick, and revert support this.
    async fn quit_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError>;

    /// Commit the staged index. `message` is passed on stdin, not argv.
    async fn commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
        amend: bool,
    ) -> Result<CommitOutcome, GitError>;

    /// Fetch from a remote, optionally limiting the fetch to one branch.
    ///
    /// `remote` is a remote name or URL and is passed as one argv entry, never
    /// through a shell. Implementations must run at most one Git command, must
    /// not retry on failure, and must classify failures into
    /// [`RemoteSyncError`]. The default implementation returns an unsupported
    /// `Other` failure so existing local-only engines remain source compatible.
    async fn fetch(
        &self,
        _root: &RepositoryRoot,
        _remote: &str,
        _branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        Err(RemoteSyncError::unsupported(RemoteOperation::Fetch))
    }

    /// Pull into the current branch with fast-forward only.
    ///
    /// `(Some(remote), Some(branch))` selects an explicit remote branch;
    /// `(None, None)` asks Git to use the current branch's configured upstream.
    /// Any other combination is invalid. Implementations must never create a
    /// merge commit, must run at most one Git command, and must not retry.
    async fn pull(
        &self,
        _root: &RepositoryRoot,
        _remote: Option<&str>,
        _branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        Err(RemoteSyncError::unsupported(RemoteOperation::Pull))
    }

    /// Push a local branch to a remote branch.
    ///
    /// `(Some(remote), Some(branch))` pushes the named local branch to the
    /// same-named remote branch; `(None, None)` asks Git to push the current
    /// branch to its configured upstream. Any other combination is invalid.
    /// Implementations must never force-push and must run at most one Git
    /// command without retrying a failure.
    async fn push(
        &self,
        _root: &RepositoryRoot,
        _remote: Option<&str>,
        _branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        Err(RemoteSyncError::unsupported(RemoteOperation::Push))
    }
}
