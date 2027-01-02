use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

use ghd_contracts::{
    BranchRefView, CommitResultView, CommitSummaryView, ConflictDetailsView, ConflictStageViewKind,
    DiffLineKindView, FileDiffView, RebasePauseView, RemoteSyncOutcomeView, RemoteSyncResultView,
    RepositoryOperationView, RepositoryView,
};
use ghd_domain::{
    BranchKind, BranchRef, CommitSummary, ConflictStage, DiffLineSelection, FileChange,
    FileChangeKind, GitPath, RebaseEmptyMode, RebasePause, RebasePauseKind, RebaseTodoAction,
    RebaseTodoInstruction, RemoteSyncOutcome, RepositoryId, RepositoryOperation, RepositoryRoot,
    WorkingDirectoryStatus,
};
use uuid::Uuid;

use crate::{AppError, GitEngine, GitError, RepositoryCoordinator, RepositoryWriteGuard};

const DEFAULT_HISTORY_LIMIT: u32 = 50;
const MAX_HISTORY_LIMIT: u32 = 200;
const MAX_CHERRY_PICK_RANGE: usize = 50;
const MAX_REBASE_TODO_COMMITS: usize = 50;

#[derive(Clone)]
struct RepositoryRecord {
    root: RepositoryRoot,
    revision: u32,
    status: WorkingDirectoryStatus,
}

struct WriteContext {
    id: RepositoryId,
    root: RepositoryRoot,
    status: WorkingDirectoryStatus,
    _guard: RepositoryWriteGuard,
}

/// Use cases for the repository workspace.
///
/// The registry is intentionally in-memory for the first walking skeleton.
/// SQLite-backed persistence replaces it in the M2 slice without changing the
/// command/contract shape.
#[derive(Clone)]
pub struct RepositoryService {
    engine: Arc<dyn GitEngine>,
    coordinator: RepositoryCoordinator,
    repositories: Arc<RwLock<HashMap<RepositoryId, RepositoryRecord>>>,
}

impl RepositoryService {
    pub fn new(engine: Arc<dyn GitEngine>) -> Self {
        Self {
            engine,
            coordinator: RepositoryCoordinator::default(),
            repositories: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Open a repository by path and return a fresh read model.
    ///
    /// Opening the same canonical root again reuses the repository id.
    pub async fn open_repository(&self, path: &Path) -> Result<RepositoryView, AppError> {
        let canonical_path =
            std::fs::canonicalize(path).map_err(|source| AppError::InvalidPath {
                path: path.to_path_buf(),
                source,
            })?;

        let root = self.engine.discover(&canonical_path).await?;
        let status = self.engine.status(&root).await?;
        let (repository_id, revision) = self.register_snapshot(root.clone(), status.clone())?;

        self.build_view(&repository_id, revision, &root, &status)
            .await
    }

    /// Refresh and return the view model for an already opened repository.
    pub async fn get_repository_view(
        &self,
        repository_id: &str,
    ) -> Result<RepositoryView, AppError> {
        let id = RepositoryId::new(repository_id);
        let root = self.repository_root(&id)?;
        let status = self.engine.status(&root).await?;
        let revision = self.update_snapshot(&id, &status)?;
        self.build_view(&id, revision, &root, &status).await
    }

    /// List local and remote branches for a registered repository.
    pub async fn list_branches(&self, repository_id: &str) -> Result<Vec<BranchRefView>, AppError> {
        let root = self.repository_root(&RepositoryId::new(repository_id))?;
        let branches = self.engine.branches(&root).await?;
        Ok(branches.iter().map(BranchRefView::from_ref).collect())
    }

    /// Read a bounded commit history. An absent revision means `HEAD`.
    pub async fn get_history(
        &self,
        repository_id: &str,
        revision: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<CommitSummaryView>, AppError> {
        let root = self.repository_root(&RepositoryId::new(repository_id))?;
        let revision = revision.unwrap_or("HEAD");
        validate_revision(revision)?;
        let limit = limit
            .unwrap_or(DEFAULT_HISTORY_LIMIT)
            .clamp(1, MAX_HISTORY_LIMIT);

        let commits = self.engine.history(&root, revision, limit).await?;
        Ok(commits.iter().map(CommitSummaryView::from_commit).collect())
    }

    /// Read a single-file diff from the staged index or working tree.
    pub async fn get_file_diff(
        &self,
        repository_id: &str,
        path: &str,
        old_path: Option<&str>,
        staged: bool,
    ) -> Result<FileDiffView, AppError> {
        let root = self.repository_root(&RepositoryId::new(repository_id))?;
        let path = parse_relative_git_path("path", path)?;
        let old_path = old_path
            .map(|value| parse_relative_git_path("old_path", value))
            .transpose()?;

        let diff = self
            .engine
            .diff(&root, &path, old_path.as_ref(), staged)
            .await?;
        Ok(FileDiffView::from_diff(&path, staged, &diff))
    }

    /// Read the base, ours, and theirs index stages for a conflicted file and
    /// an advisory check for leftover conflict markers in its worktree copy.
    pub async fn get_conflict_details(
        &self,
        repository_id: &str,
        path: &str,
    ) -> Result<ConflictDetailsView, AppError> {
        let root = self.repository_root(&RepositoryId::new(repository_id))?;
        let path = parse_relative_git_path("path", path)?;
        let details = self
            .engine
            .conflict_details(&root, &path)
            .await?
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict stages to inspect; refresh and try again"
                    .into(),
            })?;
        Ok(ConflictDetailsView::from_details(&path, &details))
    }

    /// Replace the working-tree conflict file with either the ours or theirs
    /// index stage. The Git index remains unmerged; the user must still review
    /// the result and explicitly mark the file resolved.
    pub async fn take_conflict_side(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        stage: ConflictStageViewKind,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        let stage = match stage {
            ConflictStageViewKind::Base => {
                return Err(AppError::InvalidInput {
                    field: "stage",
                    message: "only the ours or theirs stage can be taken".into(),
                });
            }
            ConflictStageViewKind::Ours => ConflictStage::Ours,
            ConflictStageViewKind::Theirs => ConflictStage::Theirs,
        };
        let stage_label = match stage {
            ConflictStage::Ours => "ours",
            ConflictStage::Theirs => "theirs",
            ConflictStage::Base => unreachable!("base was rejected above"),
        };
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if !context
            .status
            .files
            .iter()
            .any(|change| change.path == path && change.conflicted)
        {
            return Err(AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict to take a side for".into(),
            });
        }
        let details = self
            .engine
            .conflict_details(&context.root, &path)
            .await?
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict stages; refresh and try again".into(),
            })?;
        if !details.stages.iter().any(|entry| entry.stage == stage) {
            return Err(AppError::InvalidInput {
                field: "stage",
                message: format!("the {stage_label} stage is not present for this conflict"),
            });
        }
        self.engine
            .take_conflict_side(&context.root, &path, stage)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Save UTF-8 editor text into one conflicted working-tree file.
    ///
    /// This changes only the file on disk: the index stays unmerged and a
    /// separate Mark resolved is required. Before writing, the application
    /// verifies the optimistic revision, that the path is still conflicted,
    /// that its unmerged stages still exist, and that the worktree content
    /// still matches the text the editor originally loaded. The last check is
    /// needed because an external edit to a still-conflicted file does not
    /// change `git status`, so an unchanged revision alone cannot detect it.
    pub async fn save_conflict_worktree_file(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        expected_worktree_text: Option<&str>,
        text: &str,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        if text.contains('\0') {
            return Err(AppError::InvalidInput {
                field: "text",
                message: "conflict editor text must not contain NUL bytes".into(),
            });
        }
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if !context
            .status
            .files
            .iter()
            .any(|change| change.path == path && change.conflicted)
        {
            return Err(AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict to edit".into(),
            });
        }
        let details = self
            .engine
            .conflict_details(&context.root, &path)
            .await?
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict stages; refresh and try again".into(),
            })?;
        let expected_matches = match expected_worktree_text {
            Some(expected) => {
                details.worktree_present
                    && details.worktree_content.as_deref() == Some(expected.as_bytes())
            }
            None => !details.worktree_present,
        };
        if !expected_matches {
            let actual = self.update_snapshot(&context.id, &context.status)?;
            return Err(AppError::StaleState {
                expected: expected_revision,
                actual,
            });
        }
        self.engine
            .write_conflict_worktree_file(&context.root, &path, text)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Stage the current working-tree state for one change entry.
    ///
    /// This first write slice is file-level. It stages all current unstaged
    /// content for the path, including the old path of a rename. It does not
    /// preserve an older staged subset of the same file. Line-level selection
    /// arrives with the partial-staging slice.
    pub async fn stage_file(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let change = context
            .status
            .files
            .iter()
            .find(|change| change.path == path && change.unstaged && !change.conflicted)
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unstaged changes to stage".into(),
            })?;
        let paths = paths_for_change(change);

        self.engine.stage(&context.root, &paths).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Remove all staged entries for one change entry, keeping the worktree.
    pub async fn unstage_file(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let change = context
            .status
            .files
            .iter()
            .find(|change| change.path == path && change.staged && !change.conflicted)
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no staged changes to unstage".into(),
            })?;
        let paths = paths_for_change(change);
        let unborn = context.status.branch.unborn;

        self.engine.unstage(&context.root, &paths, unborn).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Stage one hunk from the unstaged diff of a modified text file.
    ///
    /// `expected_diff_fingerprint` is the token of the diff the user saw. The
    /// application re-reads the diff before applying anything and rejects a
    /// mismatch instead of selecting a different hunk from changed content.
    pub async fn stage_hunk(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        hunk_index: usize,
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.stage_hunks(
            repository_id,
            expected_revision,
            path,
            &[hunk_index],
            expected_diff_fingerprint,
        )
        .await
    }

    /// Stage several hunks from the unstaged diff of a modified text file in
    /// one patch. Indices may be supplied in any order; duplicates collapse.
    pub async fn stage_hunks(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        hunk_indices: &[usize],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_hunk_change(
            repository_id,
            expected_revision,
            path,
            false,
            hunk_indices,
            expected_diff_fingerprint,
        )
        .await
    }

    /// Unstage one hunk from the staged diff of a modified text file.
    ///
    /// This applies the selected staged hunk in reverse to the index and never
    /// changes the working-tree file.
    pub async fn unstage_hunk(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        hunk_index: usize,
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.unstage_hunks(
            repository_id,
            expected_revision,
            path,
            &[hunk_index],
            expected_diff_fingerprint,
        )
        .await
    }

    /// Unstage several hunks from the staged diff in one reverse patch.
    pub async fn unstage_hunks(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        hunk_indices: &[usize],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_hunk_change(
            repository_id,
            expected_revision,
            path,
            true,
            hunk_indices,
            expected_diff_fingerprint,
        )
        .await
    }

    /// Stage selected added/removed lines from the unstaged diff of a
    /// modified text file in one patch. Indices may be supplied in any order;
    /// duplicates collapse.
    pub async fn stage_lines(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        line_selections: &[DiffLineSelection],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_line_change(
            repository_id,
            expected_revision,
            path,
            false,
            line_selections,
            expected_diff_fingerprint,
        )
        .await
    }

    /// Unstage selected added/removed lines from the staged diff in one
    /// patch, leaving unselected staged lines and the working tree untouched.
    pub async fn unstage_lines(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        line_selections: &[DiffLineSelection],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_line_change(
            repository_id,
            expected_revision,
            path,
            true,
            line_selections,
            expected_diff_fingerprint,
        )
        .await
    }

    async fn apply_hunk_change(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        source_staged: bool,
        hunk_indices: &[usize],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        let mut hunk_indices = hunk_indices.to_vec();
        hunk_indices.sort_unstable();
        hunk_indices.dedup();
        if hunk_indices.is_empty() {
            return Err(AppError::InvalidInput {
                field: "hunk",
                message: "choose at least one hunk".into(),
            });
        }
        let (context, path, old_path, view) = self
            .prepare_partial_change(
                repository_id,
                expected_revision,
                path,
                source_staged,
                expected_diff_fingerprint,
                "hunk",
            )
            .await?;
        if let Some(index) = hunk_indices
            .iter()
            .find(|index| **index >= view.hunks.len())
        {
            return Err(AppError::InvalidInput {
                field: "hunk",
                message: format!(
                    "hunk {} is no longer available; refresh and try again",
                    index + 1
                ),
            });
        }
        self.engine
            .apply_hunks(
                &context.root,
                &path,
                old_path.as_ref(),
                source_staged,
                &hunk_indices,
            )
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    async fn apply_line_change(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        source_staged: bool,
        line_selections: &[DiffLineSelection],
        expected_diff_fingerprint: &str,
    ) -> Result<RepositoryView, AppError> {
        let mut selections = line_selections.to_vec();
        selections.sort_unstable();
        selections.dedup();
        if selections.is_empty() {
            return Err(AppError::InvalidInput {
                field: "line",
                message: "choose at least one added or removed line".into(),
            });
        }
        let (context, path, old_path, view) = self
            .prepare_partial_change(
                repository_id,
                expected_revision,
                path,
                source_staged,
                expected_diff_fingerprint,
                "line",
            )
            .await?;
        for selection in &selections {
            let Some(hunk) = view.hunks.get(selection.hunk_index) else {
                return Err(AppError::InvalidInput {
                    field: "line",
                    message: format!(
                        "hunk {} is no longer available; refresh and try again",
                        selection.hunk_index + 1
                    ),
                });
            };
            let Some(line) = hunk.lines.get(selection.line_index) else {
                return Err(AppError::InvalidInput {
                    field: "line",
                    message: format!(
                        "line {} in hunk {} is no longer available; refresh and try again",
                        selection.line_index + 1,
                        selection.hunk_index + 1
                    ),
                });
            };
            if !matches!(
                line.kind,
                DiffLineKindView::Addition | DiffLineKindView::Deletion
            ) {
                return Err(AppError::InvalidInput {
                    field: "line",
                    message:
                        "only added or removed lines can be selected; context lines and newline notes cannot be staged"
                            .into(),
                });
            }
        }
        if view
            .line_selection_changes_no_newline_boundary(source_staged, selections.iter().copied())
        {
            return Err(AppError::InvalidInput {
                field: "line",
                message:
                    "this line selection cannot be applied alone because it changes an unselected no-final-newline boundary; include the other change on that boundary or select the whole hunk"
                        .into(),
            });
        }
        self.engine
            .apply_lines(
                &context.root,
                &path,
                old_path.as_ref(),
                source_staged,
                &selections,
            )
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    async fn prepare_partial_change(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
        source_staged: bool,
        expected_diff_fingerprint: &str,
        selection_field: &'static str,
    ) -> Result<(WriteContext, GitPath, Option<GitPath>, FileDiffView), AppError> {
        let path = parse_relative_git_path("path", path)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let side = if source_staged { "staged" } else { "unstaged" };
        let change = context
            .status
            .files
            .iter()
            .find(|change| {
                change.path == path
                    && !change.conflicted
                    && if source_staged {
                        change.staged
                    } else {
                        change.unstaged
                    }
            })
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: format!("file has no {side} changes to select from"),
            })?;
        if change.kind != FileChangeKind::Modified {
            return Err(AppError::InvalidInput {
                field: "path",
                message: "hunk- and line-level staging are only available for modified text files"
                    .into(),
            });
        }
        let old_path = change.original_path.clone();
        let diff = self
            .engine
            .diff(&context.root, &path, old_path.as_ref(), source_staged)
            .await?;
        let view = FileDiffView::from_diff(&path, source_staged, &diff);
        if view.is_binary {
            return Err(AppError::InvalidInput {
                field: "path",
                message: "binary diffs do not support hunk- or line-level staging".into(),
            });
        }
        if view.diff_fingerprint() != expected_diff_fingerprint {
            return Err(AppError::InvalidInput {
                field: selection_field,
                message: format!(
                    "the file diff changed since it was loaded; refresh and select the {selection_field} again"
                ),
            });
        }
        Ok((context, path, old_path, view))
    }

    /// Discard unstaged working-tree changes for one change entry.
    ///
    /// This restores tracked content from the index, so any staged subset is
    /// preserved. An untracked file is removed. The operation is destructive
    /// only to unstaged content, requires the current revision and repository
    /// status, and always publishes a fresh snapshot afterwards. Renamed and
    /// copied entries are rejected in this slice because restoring both sides
    /// safely needs a dedicated design.
    pub async fn discard_unstaged_file(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let change = context
            .status
            .files
            .iter()
            .find(|change| change.path == path && change.unstaged && !change.conflicted)
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unstaged changes to discard".into(),
            })?;
        if change
            .original_path
            .as_ref()
            .is_some_and(|original_path| original_path != &change.path)
        {
            return Err(AppError::InvalidInput {
                field: "path",
                message:
                    "discarding unstaged changes for renamed or copied files is not supported yet"
                        .into(),
            });
        }
        let untracked = change.kind == FileChangeKind::Untracked;
        let paths = paths_for_change(change);

        self.engine
            .discard_worktree(&context.root, &paths, untracked)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Create a local branch at HEAD and switch to it.
    pub async fn create_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        branch_name: &str,
    ) -> Result<RepositoryView, AppError> {
        let branch_name = branch_name.trim();
        validate_branch_name(branch_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "create a first commit before creating another branch".into(),
            });
        }
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "change branches"));
        }
        let branches = self.engine.branches(&context.root).await?;
        if branches
            .iter()
            .any(|branch| branch.kind == BranchKind::Local && branch.name == branch_name)
        {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "a local branch with this name already exists".into(),
            });
        }
        self.engine
            .create_branch(&context.root, branch_name)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Switch to an existing local branch.
    ///
    /// Git decides whether uncommitted changes can be carried safely; a
    /// checkout conflict is returned as an ordinary Git failure and the write
    /// is never retried. Remote branches are read-only in this slice.
    pub async fn switch_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
    ) -> Result<RepositoryView, AppError> {
        let short_name = local_branch_short_name(full_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "change branches"));
        }
        let branches = self.engine.branches(&context.root).await?;
        let Some(branch) = branches.iter().find(|branch| branch.full_name == full_name) else {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "the local branch no longer exists; refresh and try again".into(),
            });
        };
        if branch.kind != BranchKind::Local {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "only local branches can be checked out".into(),
            });
        }
        if branch.is_head {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "this branch is already current".into(),
            });
        }
        self.engine.switch_branch(&context.root, short_name).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Safely delete a non-current local branch.
    ///
    /// `git branch -d` refuses branches that are not fully merged and branches
    /// checked out in another worktree. The former is reported as a Git failure;
    /// neither case is force-deleted.
    pub async fn delete_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
    ) -> Result<RepositoryView, AppError> {
        let short_name = local_branch_short_name(full_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "change branches"));
        }
        let branches = self.engine.branches(&context.root).await?;
        let Some(branch) = branches.iter().find(|branch| branch.full_name == full_name) else {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "the local branch no longer exists; refresh and try again".into(),
            });
        };
        if branch.kind != BranchKind::Local {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "only local branches can be deleted".into(),
            });
        }
        if branch.is_head
            || (!context.status.branch.detached
                && context.status.branch.head.as_deref() == Some(short_name))
        {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "cannot delete the current branch".into(),
            });
        }
        self.engine.delete_branch(&context.root, short_name).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Merge a local branch into the current branch.
    ///
    /// A conflict leaves Git's merge state in place and returns the Git command
    /// failure. The caller refreshes to see `operation == Merge` and the
    /// conflicted files before resolving, continuing, or aborting.
    pub async fn merge_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
    ) -> Result<RepositoryView, AppError> {
        let short_name = local_branch_short_name(full_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "create a first commit before merging branches".into(),
            });
        }
        if context.status.branch.detached {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "check out a branch before merging".into(),
            });
        }
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "start a merge"));
        }
        let branches = self.engine.branches(&context.root).await?;
        let Some(branch) = branches.iter().find(|branch| branch.full_name == full_name) else {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "the local branch no longer exists; refresh and try again".into(),
            });
        };
        if branch.kind != BranchKind::Local {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "only local branches can be merged".into(),
            });
        }
        if branch.is_head || context.status.branch.head.as_deref() == Some(short_name) {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "cannot merge a branch into itself".into(),
            });
        }
        self.engine.merge_branch(&context.root, short_name).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Start a rebase of the current branch onto another local branch.
    ///
    /// Git owns the rebase. A conflict is returned as a Git command failure
    /// after leaving the paused rebase state behind; the caller refreshes to
    /// show `operation == Rebase` and its Continue/Abort actions.
    pub async fn rebase_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
    ) -> Result<RepositoryView, AppError> {
        self.rebase_branch_with_empty_mode(
            repository_id,
            expected_revision,
            full_name,
            RebaseEmptyMode::Drop,
        )
        .await
    }

    /// Start a rebase with the selected handling for commits that become empty.
    /// `Keep` and `Stop` reapply clean cherry-picks so that the selected mode
    /// also covers commits Git recognizes as already upstream. A stop leaves a
    /// clean paused rebase that `keep_empty_rebase_commit` can preserve, while
    /// ordinary Continue drops the empty pick.
    pub async fn rebase_branch_with_empty_mode(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
        empty_mode: RebaseEmptyMode,
    ) -> Result<RepositoryView, AppError> {
        let short_name = local_branch_short_name(full_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "start a rebase"));
        }
        let branches = self.engine.branches(&context.root).await?;
        validate_rebase_target(&context.status, &branches, full_name, short_name)?;
        self.engine
            .rebase_branch(&context.root, short_name, empty_mode)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Read the pending commits for an in-app interactive rebase todo editor.
    pub async fn rebase_todo_plan(
        &self,
        repository_id: &str,
        full_name: &str,
    ) -> Result<Vec<CommitSummaryView>, AppError> {
        let short_name = local_branch_short_name(full_name)?;
        let root = self.repository_root(&RepositoryId::new(repository_id))?;
        let status = self.engine.status(&root).await?;
        if let Some(operation) = self.engine.operation_state(&root).await? {
            return Err(operation_in_progress_error(
                operation,
                "edit an interactive rebase plan",
            ));
        }
        let branches = self.engine.branches(&root).await?;
        validate_rebase_target(&status, &branches, full_name, short_name)?;
        let commits = self.load_rebase_todo_commits(&root, short_name).await?;
        Ok(commits.iter().map(CommitSummaryView::from_commit).collect())
    }

    /// Start an interactive rebase using an application-provided ordered plan.
    ///
    /// The OID set must match the fresh `target..HEAD` commit list exactly;
    /// order and actions are the user's choice. A Git stop for conflicts,
    /// `edit`, `reword`, or `--empty=stop` leaves a paused rebase and is
    /// published as the normal repository view instead of being reported as a
    /// failed start.
    pub async fn rebase_interactive(
        &self,
        repository_id: &str,
        expected_revision: u32,
        full_name: &str,
        empty_mode: RebaseEmptyMode,
        todo: &[RebaseTodoInstruction],
    ) -> Result<RepositoryView, AppError> {
        if todo.is_empty() {
            return Err(AppError::InvalidInput {
                field: "todo",
                message: "choose at least one commit for the interactive rebase".into(),
            });
        }
        let short_name = local_branch_short_name(full_name)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(
                operation,
                "start an interactive rebase",
            ));
        }
        let branches = self.engine.branches(&context.root).await?;
        validate_rebase_target(&context.status, &branches, full_name, short_name)?;
        let commits = self
            .load_rebase_todo_commits(&context.root, short_name)
            .await?;
        validate_rebase_todo_instructions(&commits, todo)?;
        let result = self
            .engine
            .rebase_interactive(&context.root, short_name, empty_mode, todo)
            .await;
        if let Err(error) = result
            && self.engine.operation_state(&context.root).await?
                != Some(RepositoryOperation::Rebase)
        {
            return Err(error.into());
        }
        self.publish_snapshot(&context.id, &context.root).await
    }

    async fn load_rebase_todo_commits(
        &self,
        root: &RepositoryRoot,
        short_name: &str,
    ) -> Result<Vec<CommitSummary>, AppError> {
        let limit = u32::try_from(MAX_REBASE_TODO_COMMITS + 1).unwrap_or(u32::MAX);
        let commits = self
            .engine
            .rebase_todo_commits(root, short_name, limit)
            .await?;
        if commits.len() > MAX_REBASE_TODO_COMMITS {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: format!(
                    "interactive rebase supports at most {MAX_REBASE_TODO_COMMITS} commits in one plan"
                ),
            });
        }
        validate_rebase_todo_commits(&commits)?;
        Ok(commits)
    }

    /// Start a cherry-pick of one existing commit onto the current branch.
    ///
    /// A conflict leaves Git's cherry-pick state behind and returns the Git
    /// failure. Merge commits need a mainline parent choice, which this slice
    /// does not offer, so they are rejected before invoking Git. With
    /// `allow_empty`, an initially empty commit is kept by Git instead of
    /// failing with its empty-commit guidance.
    pub async fn cherry_pick_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
        oid: &str,
        allow_empty: bool,
    ) -> Result<RepositoryView, AppError> {
        let oids = [oid.to_owned()];
        self.cherry_pick_commits(repository_id, expected_revision, &oids, allow_empty)
            .await
    }

    /// Cherry-pick a validated oldest-to-newest chain of commits.
    ///
    /// Every OID must be a full hexadecimal commit id, every commit must be a
    /// non-merge commit, and each following commit must have the previous one
    /// as its single parent. This is the exact contiguous range produced by
    /// the history range selection; arbitrary OID lists are not accepted.
    /// A conflict in any commit leaves Git's sequencer paused for the existing
    /// Continue/Skip/Quit/Abort controls.
    pub async fn cherry_pick_commits(
        &self,
        repository_id: &str,
        expected_revision: u32,
        oids: &[String],
        allow_empty: bool,
    ) -> Result<RepositoryView, AppError> {
        if oids.is_empty() {
            return Err(AppError::InvalidInput {
                field: "commits",
                message: "choose at least one commit to cherry-pick".into(),
            });
        }
        if oids.len() > MAX_CHERRY_PICK_RANGE {
            return Err(AppError::InvalidInput {
                field: "commits",
                message: format!(
                    "a cherry-pick range is limited to {MAX_CHERRY_PICK_RANGE} commits"
                ),
            });
        }
        for oid in oids {
            validate_commit_oid(oid)?;
        }
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "create a first commit before cherry-picking a commit".into(),
            });
        }
        if context.status.branch.detached {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "check out a branch before cherry-picking".into(),
            });
        }
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(
                operation,
                "start a cherry-pick",
            ));
        }
        let mut previous: Option<&str> = None;
        for oid in oids {
            let commits = self.engine.history(&context.root, oid, 1).await?;
            let Some(commit) = commits.first() else {
                return Err(AppError::InvalidInput {
                    field: "commit",
                    message: "the selected commit could not be resolved".into(),
                });
            };
            if commit.parent_oids.len() > 1 {
                return Err(AppError::InvalidInput {
                    field: "commit",
                    message:
                        "cherry-picking merge commits is not supported; choose a non-merge commit"
                            .into(),
                });
            }
            if let Some(previous_oid) = previous
                && (commit.parent_oids.len() != 1 || commit.parent_oids[0] != previous_oid)
            {
                return Err(AppError::InvalidInput {
                    field: "commits",
                    message: "the selected cherry-pick commits must form one contiguous oldest-to-newest chain".into(),
                });
            }
            previous = Some(oid.as_str());
        }
        self.engine
            .cherry_pick_commits(&context.root, oids, allow_empty)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Start a revert of one existing commit on the current branch.
    ///
    /// Merge commits need an explicit mainline parent and are rejected before
    /// invoking Git. A conflict leaves the ordinary paused revert state for
    /// Continue/Abort.
    pub async fn revert_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
        oid: &str,
    ) -> Result<RepositoryView, AppError> {
        validate_commit_oid(oid)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "create a first commit before reverting a commit".into(),
            });
        }
        if context.status.branch.detached {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "check out a branch before reverting".into(),
            });
        }
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "start a revert"));
        }
        let commits = self.engine.history(&context.root, oid, 1).await?;
        let Some(commit) = commits.first() else {
            return Err(AppError::InvalidInput {
                field: "commit",
                message: "the selected commit could not be resolved".into(),
            });
        };
        if commit.parent_oids.len() > 1 {
            return Err(AppError::InvalidInput {
                field: "commit",
                message: "reverting merge commits requires a mainline parent and is not supported"
                    .into(),
            });
        }
        self.engine.revert_commit(&context.root, oid).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Continue whichever Git operation is currently paused.
    ///
    /// All operation types share the conflict guard: while any conflicted file
    /// remains, Git is not invoked. A command failure (for example when a later
    /// commit in a rebase or cherry-pick sequence also conflicts) is returned
    /// as-is; the caller refreshes to observe the new state and never retries
    /// automatically.
    pub async fn continue_operation(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        self.continue_operation_checked(repository_id, expected_revision, None)
            .await
    }

    /// Continue only a paused merge. Kept as a narrow use case for callers that
    /// must not accidentally advance a rebase, cherry-pick, or revert sequence.
    pub async fn continue_merge(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        self.continue_operation_checked(
            repository_id,
            expected_revision,
            Some(RepositoryOperation::Merge),
        )
        .await
    }

    async fn continue_operation_checked(
        &self,
        repository_id: &str,
        expected_revision: u32,
        required: Option<RepositoryOperation>,
    ) -> Result<RepositoryView, AppError> {
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let operation = require_operation(
            self.engine.operation_state(&context.root).await?,
            required,
            "continue",
        )?;
        let conflict_count = context
            .status
            .files
            .iter()
            .filter(|change| change.conflicted)
            .count();
        if conflict_count > 0 {
            return Err(AppError::ConflictedChanges {
                count: conflict_count,
            });
        }
        let result = self
            .engine
            .continue_operation(&context.root, operation)
            .await;
        if operation == RepositoryOperation::Rebase {
            self.finish_rebase_continuation(&context, result).await?;
        } else {
            result?;
        }
        self.publish_snapshot(&context.id, &context.root).await
    }

    async fn finish_rebase_continuation(
        &self,
        context: &WriteContext,
        result: Result<(), GitError>,
    ) -> Result<(), AppError> {
        if let Err(error) = result {
            if self.engine.operation_state(&context.root).await?
                == Some(RepositoryOperation::Rebase)
            {
                let pause = self.engine.rebase_pause_state(&context.root).await?;
                if pause.as_ref().is_some_and(|pause| {
                    matches!(
                        pause.kind,
                        RebasePauseKind::Reword
                            | RebasePauseKind::Squash
                            | RebasePauseKind::FixupMessage
                            | RebasePauseKind::ExecFailed
                    )
                }) {
                    let status = self.engine.status(&context.root).await?;
                    if status.files.iter().all(|file| !file.conflicted) {
                        return Ok(());
                    }
                }
            }
            return Err(error.into());
        }
        Ok(())
    }

    /// Keep the commit at a clean empty-commit rebase stop, then continue.
    ///
    /// Git stops with the empty pick not yet committed. The adapter first
    /// creates an empty commit reusing the stopped commit's message and author,
    /// then runs the normal rebase Continue. This action is deliberately narrow: it is
    /// rejected unless Git is paused at an empty commit with no unresolved
    /// conflicts. A later conflict in the remaining sequence is returned as a
    /// normal Git command failure and observed by refreshing the view.
    pub async fn keep_empty_rebase_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        require_operation(
            self.engine.operation_state(&context.root).await?,
            Some(RepositoryOperation::Rebase),
            "keep the empty commit",
        )?;
        let pause = self.engine.rebase_pause_state(&context.root).await?;
        if pause.map(|pause| pause.kind) != Some(RebasePauseKind::EmptyCommit) {
            return Err(AppError::InvalidInput {
                field: "operation",
                message:
                    "keep empty commit is only available when the rebase is stopped at an empty commit"
                        .into(),
            });
        }
        let conflict_count = context
            .status
            .files
            .iter()
            .filter(|change| change.conflicted)
            .count();
        if conflict_count > 0 {
            return Err(AppError::ConflictedChanges {
                count: conflict_count,
            });
        }
        let result = self.engine.keep_empty_rebase_commit(&context.root).await;
        self.finish_rebase_continuation(&context, result).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Replace the commit message at a paused reword step, then continue.
    ///
    /// The message is trimmed and must not be empty. The use case is only
    /// available while Git is paused at `RebasePauseKind::Reword` with no
    /// unresolved conflicts; the adapter amends only the commit message (not
    /// its tree or author), then the normal Rebase Continue path resumes. A
    /// later conflict in the sequence is returned as a Git command failure and
    /// observed by refreshing the view, exactly like Continue.
    pub async fn reword_paused_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
        message: &str,
    ) -> Result<RepositoryView, AppError> {
        let message = message.trim();
        if message.is_empty() {
            return Err(AppError::InvalidInput {
                field: "message",
                message: "reword message must not be empty".into(),
            });
        }
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        require_operation(
            self.engine.operation_state(&context.root).await?,
            Some(RepositoryOperation::Rebase),
            "apply the reword message",
        )?;
        let pause = self.engine.rebase_pause_state(&context.root).await?;
        if pause.as_ref().map(|pause| pause.kind) != Some(RebasePauseKind::Reword) {
            return Err(AppError::InvalidInput {
                field: "operation",
                message: "a new message can only be applied at a paused reword step".into(),
            });
        }
        let conflict_count = context
            .status
            .files
            .iter()
            .filter(|change| change.conflicted)
            .count();
        if conflict_count > 0 {
            return Err(AppError::ConflictedChanges {
                count: conflict_count,
            });
        }
        self.engine
            .amend_reword_commit(&context.root, message)
            .await?;
        let result = self
            .engine
            .continue_operation(&context.root, RepositoryOperation::Rebase)
            .await;
        self.finish_rebase_continuation(&context, result).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Complete a paused squash step using the edited combined message, then
    /// continue the remaining rebase todo.
    ///
    /// The message is trimmed and must not be empty. This use case is only
    /// available while Git is paused at `RebasePauseKind::Squash` with no
    /// unresolved conflicts. Git has already applied the first commit of the
    /// combination and staged the squashed changes; the adapter folds that
    /// staged result and the message into HEAD while preserving HEAD's author.
    /// A later conflict or message-edit stop is returned as a normal paused
    /// step, otherwise the remaining todo completes.
    pub async fn squash_paused_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
        message: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_combined_pause_message(
            repository_id,
            expected_revision,
            message,
            RebasePauseKind::Squash,
            "squash",
            "apply the squash message",
        )
        .await
    }

    /// Complete a paused `fixup -c` step using the edited message, then
    /// continue the remaining rebase todo.
    ///
    /// `fixup -c` folds the current commit's changes into HEAD like Fixup, but
    /// Git prepares an editable message with the current fixup commit's
    /// message and the previous commit's message commented out. The adapter
    /// folds the staged result and the edited message into HEAD while
    /// preserving HEAD's author. This use case is only available while Git is
    /// paused at `RebasePauseKind::FixupMessage` with no unresolved conflicts.
    pub async fn fixup_message_paused_commit(
        &self,
        repository_id: &str,
        expected_revision: u32,
        message: &str,
    ) -> Result<RepositoryView, AppError> {
        self.apply_combined_pause_message(
            repository_id,
            expected_revision,
            message,
            RebasePauseKind::FixupMessage,
            "fixup -c",
            "apply the fixup -c message",
        )
        .await
    }

    async fn apply_combined_pause_message(
        &self,
        repository_id: &str,
        expected_revision: u32,
        message: &str,
        expected_kind: RebasePauseKind,
        message_label: &str,
        action: &str,
    ) -> Result<RepositoryView, AppError> {
        let message = message.trim();
        if message.is_empty() {
            return Err(AppError::InvalidInput {
                field: "message",
                message: format!("{message_label} message must not be empty"),
            });
        }
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        require_operation(
            self.engine.operation_state(&context.root).await?,
            Some(RepositoryOperation::Rebase),
            action,
        )?;
        let pause = self.engine.rebase_pause_state(&context.root).await?;
        if pause.as_ref().map(|pause| pause.kind) != Some(expected_kind) {
            return Err(AppError::InvalidInput {
                field: "operation",
                message: format!(
                    "a combined message can only be applied at a paused {message_label} step"
                ),
            });
        }
        let conflict_count = context
            .status
            .files
            .iter()
            .filter(|change| change.conflicted)
            .count();
        if conflict_count > 0 {
            return Err(AppError::ConflictedChanges {
                count: conflict_count,
            });
        }
        self.engine
            .complete_combined_commit(&context.root, message)
            .await?;
        let result = self
            .engine
            .continue_operation(&context.root, RepositoryOperation::Rebase)
            .await;
        self.finish_rebase_continuation(&context, result).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Abort whichever Git operation is currently paused and restore the
    /// pre-operation worktree and HEAD.
    pub async fn abort_operation(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        self.abort_operation_checked(repository_id, expected_revision, None)
            .await
    }

    /// Abort only a paused merge.
    pub async fn abort_merge(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        self.abort_operation_checked(
            repository_id,
            expected_revision,
            Some(RepositoryOperation::Merge),
        )
        .await
    }

    async fn abort_operation_checked(
        &self,
        repository_id: &str,
        expected_revision: u32,
        required: Option<RepositoryOperation>,
    ) -> Result<RepositoryView, AppError> {
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let operation = require_operation(
            self.engine.operation_state(&context.root).await?,
            required,
            "abort",
        )?;
        self.engine
            .abort_operation(&context.root, operation)
            .await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Skip the current step of a paused rebase, cherry-pick, or revert.
    ///
    /// Unlike Continue, this is allowed while conflicts remain: the purpose is
    /// to drop the current patch and let Git try the next step. Git may pause
    /// again on a later conflict; that error is returned after the normal view
    /// refresh path. Merge has no skip action and is rejected before Git runs.
    /// Edit, reword, and break rebase pauses also reject Skip: Git's `--skip`
    /// does not drop the commit there, so Continue or Abort are the accurate
    /// controls.
    pub async fn skip_operation(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let operation = require_operation(
            self.engine.operation_state(&context.root).await?,
            None,
            "skip",
        )?;
        if operation == RepositoryOperation::Merge {
            return Err(AppError::InvalidInput {
                field: "operation",
                message: "skip is only available for a paused rebase, cherry-pick, or revert"
                    .into(),
            });
        }
        if operation == RepositoryOperation::Rebase
            && self
                .engine
                .rebase_pause_state(&context.root)
                .await?
                .is_some_and(|pause| {
                    matches!(
                        pause.kind,
                        RebasePauseKind::Edit
                            | RebasePauseKind::Reword
                            | RebasePauseKind::Squash
                            | RebasePauseKind::FixupMessage
                            | RebasePauseKind::ExecFailed
                            | RebasePauseKind::Break
                    )
                })
        {
            return Err(AppError::InvalidInput {
                field: "operation",
                message: "skip is unavailable at an edit, reword, squash, fixup -c, exec failure, or break rebase pause because Git's --skip does not drop the current commit there; use Continue or Abort".into(),
            });
        }
        let result = self.engine.skip_operation(&context.root, operation).await;
        if operation == RepositoryOperation::Rebase {
            self.finish_rebase_continuation(&context, result).await?;
        } else {
            result?;
        }
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Clear the paused operation state without restoring the pre-operation
    /// index or working tree. Conflicts and staged changes remain in place;
    /// for a rebase HEAD also stays detached at its current commit.
    pub async fn quit_operation(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<RepositoryView, AppError> {
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let operation = require_operation(
            self.engine.operation_state(&context.root).await?,
            None,
            "quit",
        )?;
        self.engine.quit_operation(&context.root, operation).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Stage the current worktree content for one unresolved conflict entry.
    ///
    /// This is intentionally explicit: the UI must tell the user to remove
    /// conflict markers before marking a file resolved. Git's index is updated
    /// by `git add`; the in-progress operation is not committed automatically.
    pub async fn mark_conflict_resolved(
        &self,
        repository_id: &str,
        expected_revision: u32,
        path: &str,
    ) -> Result<RepositoryView, AppError> {
        let path = parse_relative_git_path("path", path)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let change = context
            .status
            .files
            .iter()
            .find(|change| change.path == path && change.conflicted)
            .ok_or_else(|| AppError::InvalidInput {
                field: "path",
                message: "file has no unresolved conflict to mark resolved".into(),
            })?;
        let paths = paths_for_change(change);
        self.engine.stage(&context.root, &paths).await?;
        self.publish_snapshot(&context.id, &context.root).await
    }

    /// Commit the currently staged index.
    ///
    /// The message is passed to Git via stdin. A conflicting, stale, empty, or
    /// no-op commit is rejected before spawning Git. A repository with a paused
    /// merge, rebase, cherry-pick, or revert is also rejected: that operation
    /// must use its explicit Continue path instead of a generic commit. This
    /// method never retries a failed commit; after any failure the shell should
    /// refresh the view and let the user decide what to do.
    pub async fn commit_changes(
        &self,
        repository_id: &str,
        expected_revision: u32,
        message: &str,
        amend: bool,
    ) -> Result<CommitResultView, AppError> {
        let message = message.trim();
        if message.is_empty() {
            return Err(AppError::InvalidInput {
                field: "message",
                message: "commit message must not be empty".into(),
            });
        }

        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "create a commit"));
        }
        let conflict_count = context
            .status
            .files
            .iter()
            .filter(|change| change.conflicted)
            .count();
        if conflict_count > 0 {
            return Err(AppError::ConflictedChanges {
                count: conflict_count,
            });
        }
        if amend && context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "amend",
                message: "cannot amend before the first commit".into(),
            });
        }
        if !amend && !context.status.files.iter().any(|change| change.staged) {
            return Err(AppError::NothingToCommit);
        }

        let outcome = self.engine.commit(&context.root, message, amend).await?;
        let repository = self.publish_snapshot(&context.id, &context.root).await?;
        Ok(CommitResultView::new(&outcome, repository))
    }

    /// Fetch from `remote`, optionally limiting the fetch to one remote branch.
    ///
    /// The guard rejects a stale revision before Git runs. The adapter makes
    /// exactly one attempt; a failure is returned as a structured
    /// [`crate::RemoteSyncError`] and never replayed. On success the returned
    /// repository view is a fresh snapshot with a new revision.
    pub async fn fetch_remote(
        &self,
        repository_id: &str,
        expected_revision: u32,
        remote: &str,
        branch: Option<&str>,
    ) -> Result<RemoteSyncResultView, AppError> {
        validate_remote_argument(remote)?;
        if let Some(branch) = branch {
            validate_branch_name(branch)?;
        }
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        let outcome = self.engine.fetch(&context.root, remote, branch).await?;
        self.finish_remote_sync(&context, outcome).await
    }

    /// Pull a remote branch into the current local branch using fast-forward
    /// only.
    ///
    /// `(Some(remote), Some(branch))` selects an explicit remote branch and
    /// `(None, None)` uses the current branch's configured upstream. A branch
    /// that has diverged fails with a `Rejected` remote error instead of
    /// creating a merge commit; the application never retries the command.
    /// A detached HEAD, an unborn branch, or a paused Git operation is
    /// rejected locally before Git runs.
    pub async fn pull_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<RemoteSyncResultView, AppError> {
        validate_remote_sync_target(remote, branch)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if context.status.branch.unborn {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "create a first commit before pulling".into(),
            });
        }
        if context.status.branch.detached {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "check out a local branch before pulling".into(),
            });
        }
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "pull"));
        }
        let outcome = self.engine.pull(&context.root, remote, branch).await?;
        self.finish_remote_sync(&context, outcome).await
    }

    /// Push a local branch to a remote branch without force.
    ///
    /// `(Some(remote), Some(branch))` pushes the named local branch to the
    /// same-named remote branch; `(None, None)` pushes the current branch to
    /// its configured upstream. A missing upstream, a non-fast-forward
    /// rejection, or an authentication failure is returned by Git as a
    /// structured remote error and the command is never replayed. The
    /// application never passes `--force` or `--force-with-lease`.
    pub async fn push_branch(
        &self,
        repository_id: &str,
        expected_revision: u32,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<RemoteSyncResultView, AppError> {
        validate_remote_sync_target(remote, branch)?;
        let context = self
            .lock_and_validate(repository_id, expected_revision)
            .await?;
        if let Some(operation) = self.engine.operation_state(&context.root).await? {
            return Err(operation_in_progress_error(operation, "push"));
        }
        match (remote, branch) {
            (Some(_), Some(branch)) => {
                let branches = self.engine.branches(&context.root).await?;
                if !branches.iter().any(|candidate| {
                    candidate.kind == BranchKind::Local && candidate.name == branch
                }) {
                    return Err(AppError::InvalidInput {
                        field: "branch",
                        message: "the local branch no longer exists; refresh and try again".into(),
                    });
                }
            }
            (None, None) => {
                if context.status.branch.unborn {
                    return Err(AppError::InvalidInput {
                        field: "branch",
                        message: "create a first commit before pushing".into(),
                    });
                }
                if context.status.branch.detached {
                    return Err(AppError::InvalidInput {
                        field: "branch",
                        message: "check out a local branch before pushing".into(),
                    });
                }
            }
            _ => unreachable!("the remote target was validated above"),
        }
        let outcome = self.engine.push(&context.root, remote, branch).await?;
        self.finish_remote_sync(&context, outcome).await
    }

    async fn finish_remote_sync(
        &self,
        context: &WriteContext,
        outcome: RemoteSyncOutcome,
    ) -> Result<RemoteSyncResultView, AppError> {
        let repository = self.publish_snapshot(&context.id, &context.root).await?;
        Ok(RemoteSyncResultView {
            outcome: RemoteSyncOutcomeView::from_outcome(&outcome),
            repository,
        })
    }

    async fn lock_and_validate(
        &self,
        repository_id: &str,
        expected_revision: u32,
    ) -> Result<WriteContext, AppError> {
        let id = RepositoryId::new(repository_id);
        let root = self.repository_root(&id)?;
        let key = self.engine.repository_key(&root).await?;
        let guard = self.coordinator.acquire(&key).await;

        let (record_revision, record_status) = {
            let repositories = self.repositories.read().map_err(|_| AppError::Internal {
                message: "repository registry lock is poisoned".into(),
            })?;
            let record = repositories
                .get(&id)
                .ok_or_else(|| AppError::RepositoryNotFound(id.clone()))?;
            (record.revision, record.status.clone())
        };

        if record_revision != expected_revision {
            return Err(AppError::StaleState {
                expected: expected_revision,
                actual: record_revision,
            });
        }

        // Git can be changed by another tool without bumping our revision.
        // Compare a fresh status before writing; if it moved, publish the new
        // snapshot so the UI can refresh and ask the user to retry.
        let status = self.engine.status(&root).await?;
        if status != record_status {
            let actual = self.update_snapshot(&id, &status)?;
            return Err(AppError::StaleState {
                expected: expected_revision,
                actual,
            });
        }

        Ok(WriteContext {
            id,
            root,
            status,
            _guard: guard,
        })
    }

    async fn publish_snapshot(
        &self,
        id: &RepositoryId,
        root: &RepositoryRoot,
    ) -> Result<RepositoryView, AppError> {
        let status = self.engine.status(root).await?;
        let revision = self.update_snapshot(id, &status)?;
        self.build_view(id, revision, root, &status).await
    }

    async fn build_view(
        &self,
        id: &RepositoryId,
        revision: u32,
        root: &RepositoryRoot,
        status: &WorkingDirectoryStatus,
    ) -> Result<RepositoryView, AppError> {
        let mut view = RepositoryView::from_snapshot(id, revision, root, status);
        let operation = self.engine.operation_state(root).await?;
        view.operation = operation.map(RepositoryOperationView::from);
        if operation == Some(RepositoryOperation::Rebase) {
            let mut pause = self
                .engine
                .rebase_pause_state(root)
                .await?
                .unwrap_or(RebasePause {
                    kind: RebasePauseKind::Other,
                    commit_oid: None,
                    subject: None,
                    message: None,
                });
            if status.files.iter().any(|change| change.conflicted) {
                pause.kind = RebasePauseKind::Conflict;
            }
            view.rebase_pause = Some(RebasePauseView::from(pause));
        }
        Ok(view)
    }

    fn repository_root(&self, id: &RepositoryId) -> Result<RepositoryRoot, AppError> {
        self.repositories
            .read()
            .map_err(|_| AppError::Internal {
                message: "repository registry lock is poisoned".into(),
            })?
            .get(id)
            .map(|record| record.root.clone())
            .ok_or_else(|| AppError::RepositoryNotFound(id.clone()))
    }

    fn register_snapshot(
        &self,
        root: RepositoryRoot,
        status: WorkingDirectoryStatus,
    ) -> Result<(RepositoryId, u32), AppError> {
        let mut repositories = self.repositories.write().map_err(|_| AppError::Internal {
            message: "repository registry lock is poisoned".into(),
        })?;

        if let Some((id, record)) = repositories
            .iter_mut()
            .find(|(_, record)| record.root == root)
        {
            record.revision = record.revision.saturating_add(1);
            record.status = status;
            return Ok((id.clone(), record.revision));
        }

        let id = RepositoryId::new(Uuid::new_v4().to_string());
        repositories.insert(
            id.clone(),
            RepositoryRecord {
                root,
                revision: 1,
                status,
            },
        );
        Ok((id, 1))
    }

    fn update_snapshot(
        &self,
        id: &RepositoryId,
        status: &WorkingDirectoryStatus,
    ) -> Result<u32, AppError> {
        let mut repositories = self.repositories.write().map_err(|_| AppError::Internal {
            message: "repository registry lock is poisoned".into(),
        })?;
        let record = repositories
            .get_mut(id)
            .ok_or_else(|| AppError::RepositoryNotFound(id.clone()))?;
        record.status = status.clone();
        record.revision = record.revision.saturating_add(1);
        Ok(record.revision)
    }
}

fn paths_for_change(change: &FileChange) -> Vec<GitPath> {
    let mut paths = vec![change.path.clone()];
    if let Some(original_path) = &change.original_path
        && original_path != &change.path
    {
        paths.push(original_path.clone());
    }
    paths
}

fn validate_revision(revision: &str) -> Result<(), AppError> {
    if revision.is_empty()
        || revision.starts_with('-')
        || revision.contains('\0')
        || revision.chars().any(char::is_control)
    {
        return Err(AppError::InvalidInput {
            field: "revision",
            message: "revision must be a non-option Git revision without control characters".into(),
        });
    }
    Ok(())
}

fn validate_remote_argument(remote: &str) -> Result<(), AppError> {
    if ghd_domain::is_safe_remote_argument(remote) {
        return Ok(());
    }
    let message = if ghd_domain::remote_embeds_url_credentials(remote) {
        "remote URLs must not embed credentials; configure an SSH key or a credential helper instead"
    } else {
        "remote must be a non-empty remote name or URL without an option prefix or control characters"
    };
    Err(AppError::InvalidInput {
        field: "remote",
        message: message.into(),
    })
}

/// A pull or push target is either a fully explicit `(remote, branch)` pair or
/// `(None, None)`, which asks Git to use the current branch's configured
/// upstream. A half-specified target is rejected before any write guard or Git
/// command; `fetch_remote` takes an explicit remote separately.
fn validate_remote_sync_target(remote: Option<&str>, branch: Option<&str>) -> Result<(), AppError> {
    match (remote, branch) {
        (Some(remote), Some(branch)) => {
            validate_remote_argument(remote)?;
            validate_branch_name(branch)
        }
        (None, None) => Ok(()),
        _ => Err(AppError::InvalidInput {
            field: "remote",
            message: "provide both remote and branch, or neither to use the current branch's configured upstream"
                .into(),
        }),
    }
}

fn validate_commit_oid(oid: &str) -> Result<(), AppError> {
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AppError::InvalidInput {
            field: "commit",
            message: "commit id must be a full hexadecimal Git object id".into(),
        });
    }
    Ok(())
}

/// `git check-ref-format --branch` equivalent for local branch names. Keeping
/// this at the application boundary means malformed input never reaches
/// `git switch -c` as an option-like argument.
fn validate_branch_name(name: &str) -> Result<(), AppError> {
    let invalid = |message: &str| AppError::InvalidInput {
        field: "branch",
        message: message.into(),
    };
    if name.is_empty() {
        return Err(invalid("branch name must not be empty"));
    }
    if name == "@" || name.starts_with('-') || name.ends_with('.') {
        return Err(invalid("branch name is not a valid Git branch name"));
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") || name.contains("..") {
        return Err(invalid("branch name is not a valid Git branch name"));
    }
    if name.contains("@{")
        || name
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        || name
            .chars()
            .any(|character| matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Err(invalid("branch name is not a valid Git branch name"));
    }
    if name.split('/').any(|component| {
        component.is_empty() || component.starts_with('.') || component.ends_with(".lock")
    }) {
        return Err(invalid("branch name is not a valid Git branch name"));
    }
    Ok(())
}

fn local_branch_short_name(full_name: &str) -> Result<&str, AppError> {
    let Some(name) = full_name.strip_prefix("refs/heads/") else {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "only local branches can be changed".into(),
        });
    };
    validate_branch_name(name)?;
    Ok(name)
}

fn validate_rebase_target(
    status: &WorkingDirectoryStatus,
    branches: &[BranchRef],
    full_name: &str,
    short_name: &str,
) -> Result<(), AppError> {
    if status.branch.unborn {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "create a first commit before rebasing".into(),
        });
    }
    if status.branch.detached {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "check out a branch before rebasing".into(),
        });
    }
    let Some(branch) = branches.iter().find(|branch| branch.full_name == full_name) else {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "the local branch no longer exists; refresh and try again".into(),
        });
    };
    if branch.kind != BranchKind::Local {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "only local branches can be used as rebase targets".into(),
        });
    }
    if branch.is_head || status.branch.head.as_deref() == Some(short_name) {
        return Err(AppError::InvalidInput {
            field: "branch",
            message: "cannot rebase a branch onto itself".into(),
        });
    }
    Ok(())
}

fn validate_rebase_todo_commits(commits: &[CommitSummary]) -> Result<(), AppError> {
    for (index, commit) in commits.iter().enumerate() {
        if commit.parent_oids.len() > 1 || (index > 0 && commit.parent_oids.len() != 1) {
            return Err(AppError::InvalidInput {
                field: "branch",
                message: "interactive rebase supports only a linear history without merge commits"
                    .into(),
            });
        }
        if index > 0
            && commit.parent_oids.first().map(String::as_str)
                != Some(commits[index - 1].oid.as_str())
        {
            return Err(AppError::InvalidInput {
                field: "branch",
                message:
                    "the pending rebase commits do not form a contiguous first-parent chain; refresh and try again"
                        .into(),
            });
        }
    }
    Ok(())
}

fn validate_rebase_todo_instructions(
    commits: &[CommitSummary],
    todo: &[RebaseTodoInstruction],
) -> Result<(), AppError> {
    let mut planned = todo
        .iter()
        .map(|instruction| instruction.commit_oid.as_str())
        .collect::<Vec<_>>();
    planned.sort_unstable();
    let mut actual = commits
        .iter()
        .map(|commit| commit.oid.as_str())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    if planned != actual {
        return Err(AppError::InvalidInput {
            field: "todo",
            message: "the rebase plan must contain every pending commit exactly once; refresh the plan and try again"
                .into(),
        });
    }

    let mut has_preceding_commit = false;
    for instruction in todo {
        if instruction.action.needs_exec_command() {
            let Some(command) = instruction
                .exec_command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty())
            else {
                return Err(AppError::InvalidInput {
                    field: "todo",
                    message: "an exec instruction needs a non-empty shell command".into(),
                });
            };
            if command.chars().any(|ch| matches!(ch, '\n' | '\r' | '\0')) {
                return Err(AppError::InvalidInput {
                    field: "todo",
                    message: "an exec command must be a single line".into(),
                });
            }
            has_preceding_commit = true;
            continue;
        }
        if instruction.exec_command.is_some() {
            return Err(AppError::InvalidInput {
                field: "todo",
                message: "only an exec instruction can carry a shell command".into(),
            });
        }
        match instruction.action {
            RebaseTodoAction::Drop => {}
            RebaseTodoAction::Fixup
            | RebaseTodoAction::Squash
            | RebaseTodoAction::FixupWithMessage => {
                if !has_preceding_commit {
                    return Err(AppError::InvalidInput {
                        field: "todo",
                        message: match instruction.action {
                            RebaseTodoAction::Fixup => {
                                "a fixup instruction must follow a commit that is kept, not dropped"
                            }
                            RebaseTodoAction::Squash => {
                                "a squash instruction must follow a commit that is kept, not dropped"
                            }
                            RebaseTodoAction::FixupWithMessage => {
                                "a fixup -c instruction must follow a commit that is kept, not dropped"
                            }
                            _ => unreachable!("matched only fixup, squash, and fixup -c above"),
                        }
                        .into(),
                    });
                }
            }
            RebaseTodoAction::Pick
            | RebaseTodoAction::Reword
            | RebaseTodoAction::Edit
            | RebaseTodoAction::PickAndBreak => has_preceding_commit = true,
            RebaseTodoAction::PickAndExec => unreachable!("exec commands were validated above"),
        }
    }
    Ok(())
}

fn operation_in_progress_error(operation: RepositoryOperation, action: &str) -> AppError {
    AppError::InvalidInput {
        field: "operation",
        message: format!(
            "cannot {action} while a {} is in progress",
            operation.label()
        ),
    }
}

fn require_operation(
    operation: Option<RepositoryOperation>,
    required: Option<RepositoryOperation>,
    action: &str,
) -> Result<RepositoryOperation, AppError> {
    match (operation, required) {
        (Some(actual), Some(expected)) if actual != expected => Err(AppError::InvalidInput {
            field: "operation",
            message: format!(
                "cannot {action} {}: a {} is in progress",
                expected.label(),
                actual.label()
            ),
        }),
        (Some(actual), _) => Ok(actual),
        (None, Some(expected)) => Err(AppError::InvalidInput {
            field: "operation",
            message: format!(
                "cannot {action} {}: no {} is in progress",
                expected.label(),
                expected.label()
            ),
        }),
        (None, None) => Err(AppError::InvalidInput {
            field: "operation",
            message: format!("cannot {action}: no Git operation is in progress"),
        }),
    }
}

fn parse_relative_git_path(field: &'static str, value: &str) -> Result<GitPath, AppError> {
    let is_safe = !value.is_empty()
        && !value.starts_with('/')
        && !value.contains('\0')
        && value
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..");

    if !is_safe {
        return Err(AppError::InvalidInput {
            field,
            message: "path must be relative to the repository and contain no '.' or '..' segments"
                .into(),
        });
    }

    Ok(GitPath::from_bytes(value.as_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ghd_domain::{
        BranchKind, BranchRef, BranchState, CommitOutcome, CommitSummary, DiffHunk, DiffLine,
        DiffLineKind, FileDiff, RemoteFailureKind, RemoteOperation, RepositoryKey,
    };
    use std::path::PathBuf;

    use crate::{GitError, RemoteSyncError};

    struct FakeGitEngine {
        root: RepositoryRoot,
        status: WorkingDirectoryStatus,
        branches: Vec<BranchRef>,
        history: Vec<CommitSummary>,
        diff: FileDiff,
        paused_operation: Option<RepositoryOperation>,
        remote_result: Result<RemoteSyncOutcome, RemoteSyncError>,
        remote_calls: Arc<std::sync::Mutex<Vec<RemoteCall>>>,
    }

    /// Identifies one call made through a remote port method so tests can prove
    /// that a single use case reaches the adapter exactly once.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RemoteCall {
        operation: RemoteOperation,
        remote: Option<String>,
        branch: Option<String>,
    }

    impl FakeGitEngine {
        fn record_remote(&self, call: RemoteCall) {
            self.remote_calls
                .lock()
                .expect("remote call log lock")
                .push(call);
        }
    }

    #[async_trait]
    impl GitEngine for FakeGitEngine {
        async fn discover(&self, _path: &Path) -> Result<RepositoryRoot, GitError> {
            Ok(self.root.clone())
        }

        async fn status(&self, _root: &RepositoryRoot) -> Result<WorkingDirectoryStatus, GitError> {
            Ok(self.status.clone())
        }

        async fn branches(&self, _root: &RepositoryRoot) -> Result<Vec<BranchRef>, GitError> {
            Ok(self.branches.clone())
        }

        async fn history(
            &self,
            _root: &RepositoryRoot,
            _revision: &str,
            _limit: u32,
        ) -> Result<Vec<CommitSummary>, GitError> {
            Ok(self.history.clone())
        }

        async fn diff(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
            _old_path: Option<&GitPath>,
            _staged: bool,
        ) -> Result<FileDiff, GitError> {
            Ok(self.diff.clone())
        }

        async fn conflict_details(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
        ) -> Result<Option<ghd_domain::ConflictDetails>, GitError> {
            Ok(None)
        }

        async fn take_conflict_side(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
            _stage: ConflictStage,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn write_conflict_worktree_file(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
            _content: &str,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn repository_key(&self, root: &RepositoryRoot) -> Result<RepositoryKey, GitError> {
            Ok(RepositoryKey::new(root.as_path()))
        }

        async fn stage(&self, _root: &RepositoryRoot, _paths: &[GitPath]) -> Result<(), GitError> {
            Ok(())
        }

        async fn unstage(
            &self,
            _root: &RepositoryRoot,
            _paths: &[GitPath],
            _unborn: bool,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn apply_hunks(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
            _old_path: Option<&GitPath>,
            _source_staged: bool,
            _hunk_indices: &[usize],
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn apply_lines(
            &self,
            _root: &RepositoryRoot,
            _path: &GitPath,
            _old_path: Option<&GitPath>,
            _source_staged: bool,
            _line_selections: &[DiffLineSelection],
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn discard_worktree(
            &self,
            _root: &RepositoryRoot,
            _paths: &[GitPath],
            _untracked: bool,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn create_branch(&self, _root: &RepositoryRoot, _name: &str) -> Result<(), GitError> {
            Ok(())
        }

        async fn switch_branch(&self, _root: &RepositoryRoot, _name: &str) -> Result<(), GitError> {
            Ok(())
        }

        async fn delete_branch(&self, _root: &RepositoryRoot, _name: &str) -> Result<(), GitError> {
            Ok(())
        }

        async fn operation_state(
            &self,
            _root: &RepositoryRoot,
        ) -> Result<Option<RepositoryOperation>, GitError> {
            Ok(self.paused_operation)
        }

        async fn merge_branch(&self, _root: &RepositoryRoot, _name: &str) -> Result<(), GitError> {
            Ok(())
        }

        async fn rebase_branch(
            &self,
            _root: &RepositoryRoot,
            _name: &str,
            _empty_mode: RebaseEmptyMode,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn rebase_todo_commits(
            &self,
            _root: &RepositoryRoot,
            _name: &str,
            _limit: u32,
        ) -> Result<Vec<CommitSummary>, GitError> {
            Ok(Vec::new())
        }

        async fn rebase_interactive(
            &self,
            _root: &RepositoryRoot,
            _name: &str,
            _empty_mode: RebaseEmptyMode,
            _todo: &[RebaseTodoInstruction],
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn rebase_pause_state(
            &self,
            _root: &RepositoryRoot,
        ) -> Result<Option<RebasePause>, GitError> {
            Ok(None)
        }

        async fn keep_empty_rebase_commit(&self, _root: &RepositoryRoot) -> Result<(), GitError> {
            Ok(())
        }

        async fn amend_reword_commit(
            &self,
            _root: &RepositoryRoot,
            _message: &str,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn complete_combined_commit(
            &self,
            _root: &RepositoryRoot,
            _message: &str,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn cherry_pick_commits(
            &self,
            _root: &RepositoryRoot,
            _oids: &[String],
            _allow_empty: bool,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn revert_commit(&self, _root: &RepositoryRoot, _oid: &str) -> Result<(), GitError> {
            Ok(())
        }

        async fn continue_operation(
            &self,
            _root: &RepositoryRoot,
            _operation: RepositoryOperation,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn abort_operation(
            &self,
            _root: &RepositoryRoot,
            _operation: RepositoryOperation,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn skip_operation(
            &self,
            _root: &RepositoryRoot,
            _operation: RepositoryOperation,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn quit_operation(
            &self,
            _root: &RepositoryRoot,
            _operation: RepositoryOperation,
        ) -> Result<(), GitError> {
            Ok(())
        }

        async fn commit(
            &self,
            _root: &RepositoryRoot,
            _message: &str,
            _amend: bool,
        ) -> Result<CommitOutcome, GitError> {
            Ok(CommitOutcome {
                oid: "1111111111111111111111111111111111111111".into(),
            })
        }

        async fn fetch(
            &self,
            _root: &RepositoryRoot,
            remote: &str,
            branch: Option<&str>,
        ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
            self.record_remote(RemoteCall {
                operation: RemoteOperation::Fetch,
                remote: Some(remote.to_owned()),
                branch: branch.map(str::to_owned),
            });
            self.remote_result.clone()
        }

        async fn pull(
            &self,
            _root: &RepositoryRoot,
            remote: Option<&str>,
            branch: Option<&str>,
        ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
            self.record_remote(RemoteCall {
                operation: RemoteOperation::Pull,
                remote: remote.map(str::to_owned),
                branch: branch.map(str::to_owned),
            });
            self.remote_result.clone()
        }

        async fn push(
            &self,
            _root: &RepositoryRoot,
            remote: Option<&str>,
            branch: Option<&str>,
        ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
            self.record_remote(RemoteCall {
                operation: RemoteOperation::Push,
                remote: remote.map(str::to_owned),
                branch: branch.map(str::to_owned),
            });
            self.remote_result.clone()
        }
    }

    fn fake_service(root_path: PathBuf) -> RepositoryService {
        service_with(root_path, vec![], vec![], FileDiff::default())
    }

    fn service_with(
        root_path: PathBuf,
        branches: Vec<BranchRef>,
        history: Vec<CommitSummary>,
        diff: FileDiff,
    ) -> RepositoryService {
        let root = RepositoryRoot::new(root_path);
        let engine = FakeGitEngine {
            root,
            status: WorkingDirectoryStatus {
                branch: BranchState {
                    head: Some("main".into()),
                    ..BranchState::default()
                },
                files: vec![],
            },
            branches,
            history,
            diff,
            paused_operation: None,
            remote_result: Ok(RemoteSyncOutcome {
                operation: RemoteOperation::Fetch,
                remote: None,
                branch: None,
                updated: false,
                summary: String::new(),
            }),
            remote_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
        };

        RepositoryService::new(Arc::new(engine))
    }

    #[tokio::test]
    async fn opening_a_repository_returns_a_view_and_reuses_its_id() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());

        let first = service
            .open_repository(directory.path())
            .await
            .expect("open repository");
        let fetched = service
            .get_repository_view(&first.repository_id)
            .await
            .expect("fetch view");
        let second = service
            .open_repository(directory.path())
            .await
            .expect("reopen repository");

        assert_eq!(first.repository_id, fetched.repository_id);
        assert_eq!(first.repository_id, second.repository_id);
        assert_eq!(fetched.branch.head.as_deref(), Some("main"));
        assert_eq!(first.revision, 1);
        assert_eq!(fetched.revision, 2);
        assert_eq!(second.revision, 3);
    }

    #[tokio::test]
    async fn unknown_repository_id_is_classified() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());

        let error = service
            .get_repository_view("not-open")
            .await
            .expect_err("unknown repository must fail");

        assert_eq!(error.code(), "repository_not_found");
    }

    #[tokio::test]
    async fn missing_path_is_an_invalid_path_error() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());
        let missing = directory.path().join("does-not-exist");

        let error = service
            .open_repository(&missing)
            .await
            .expect_err("missing path must fail");

        assert_eq!(error.code(), "invalid_path");
    }

    #[tokio::test]
    async fn lists_branches_maps_history_and_reads_a_diff() {
        let directory = tempfile::tempdir().expect("temp directory");
        let branch = BranchRef {
            name: "main".into(),
            full_name: "refs/heads/main".into(),
            target_oid: "abc".into(),
            upstream: Some("origin/main".into()),
            is_head: true,
            kind: BranchKind::Local,
        };
        let commit = CommitSummary {
            oid: "abc".into(),
            parent_oids: vec!["def".into()],
            author_name: "Test User".into(),
            author_email: "test@example.invalid".into(),
            authored_at: "2026-12-28T20:00:00+08:00".into(),
            subject: "Initial commit".into(),
            body: "".into(),
        };
        let diff = FileDiff {
            is_binary: false,
            hunks: vec![DiffHunk {
                old_start: 1,
                old_count: 1,
                new_start: 1,
                new_count: 2,
                section_heading: None,
                lines: vec![DiffLine {
                    kind: DiffLineKind::Addition,
                    content: "two".into(),
                    old_line: None,
                    new_line: Some(2),
                }],
            }],
        };
        let service = service_with(
            directory.path().to_path_buf(),
            vec![branch],
            vec![commit],
            diff,
        );
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let branches = service
            .list_branches(&opened.repository_id)
            .await
            .expect("list branches");
        let history = service
            .get_history(&opened.repository_id, Some("refs/heads/main"), Some(10))
            .await
            .expect("read history");
        let file_diff = service
            .get_file_diff(&opened.repository_id, "tracked.txt", None, false)
            .await
            .expect("read diff");

        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0].full_name, "refs/heads/main");
        assert_eq!(history[0].parent_oids, vec!["def"]);
        assert!(!file_diff.staged);
        assert_eq!(file_diff.added_lines, 1);
        assert_eq!(file_diff.hunks[0].lines[0].new_line, Some(2));
    }

    #[tokio::test]
    async fn rejects_option_like_revisions_and_escaping_paths() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let history_error = service
            .get_history(&opened.repository_id, Some("--all"), None)
            .await
            .expect_err("option-like revision must be rejected");
        let diff_error = service
            .get_file_diff(&opened.repository_id, "../outside.txt", None, false)
            .await
            .expect_err("parent-relative path must be rejected");

        assert_eq!(history_error.code(), "invalid_input");
        assert_eq!(diff_error.code(), "invalid_input");
    }

    #[tokio::test]
    async fn stale_revision_is_rejected_before_a_write() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");
        let refreshed = service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("refresh view");

        let error = service
            .commit_changes(&opened.repository_id, opened.revision, "test", false)
            .await
            .expect_err("old revision must be rejected");
        let stage_error = service
            .stage_file(&opened.repository_id, opened.revision, "tracked.txt")
            .await
            .expect_err("stage must use the current revision");

        assert_eq!(refreshed.revision, opened.revision + 1);
        assert_eq!(error.code(), "stale_state");
        assert_eq!(stage_error.code(), "stale_state");
    }

    #[tokio::test]
    async fn validates_write_inputs_before_spawning_any_write() {
        let directory = tempfile::tempdir().expect("temp directory");
        let service = fake_service(directory.path().to_path_buf());
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let message_error = service
            .commit_changes(&opened.repository_id, opened.revision, "   ", false)
            .await
            .expect_err("empty message must be rejected");
        let stage_error = service
            .stage_file(&opened.repository_id, opened.revision, "not-in-status.txt")
            .await
            .expect_err("unknown change must be rejected");
        let discard_error = service
            .discard_unstaged_file(&opened.repository_id, opened.revision, "not-in-status.txt")
            .await
            .expect_err("unknown change must not be discarded");

        assert_eq!(message_error.code(), "invalid_input");
        assert_eq!(stage_error.code(), "invalid_input");
        assert_eq!(discard_error.code(), "invalid_input");
    }

    fn remote_branch(name: &str) -> BranchRef {
        BranchRef {
            name: name.into(),
            full_name: format!("refs/heads/{name}"),
            target_oid: "1111111111111111111111111111111111111111".into(),
            upstream: None,
            is_head: name == "main",
            kind: BranchKind::Local,
        }
    }

    fn status_for_remote(
        head: Option<&str>,
        upstream: Option<&str>,
        detached: bool,
        unborn: bool,
    ) -> WorkingDirectoryStatus {
        WorkingDirectoryStatus {
            branch: BranchState {
                head: head.map(str::to_owned),
                upstream: upstream.map(str::to_owned),
                detached,
                unborn,
                ..BranchState::default()
            },
            files: vec![],
        }
    }

    fn remote_service(
        root_path: PathBuf,
        status: WorkingDirectoryStatus,
        branches: Vec<BranchRef>,
        paused_operation: Option<RepositoryOperation>,
        remote_result: Result<RemoteSyncOutcome, RemoteSyncError>,
    ) -> (RepositoryService, Arc<std::sync::Mutex<Vec<RemoteCall>>>) {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let engine = FakeGitEngine {
            root: RepositoryRoot::new(root_path),
            status,
            branches,
            history: vec![],
            diff: FileDiff::default(),
            paused_operation,
            remote_result,
            remote_calls: Arc::clone(&calls),
        };
        (RepositoryService::new(Arc::new(engine)), calls)
    }

    fn recorded_calls(calls: &Arc<std::sync::Mutex<Vec<RemoteCall>>>) -> Vec<RemoteCall> {
        calls.lock().expect("remote call log lock").clone()
    }

    #[tokio::test]
    async fn remote_fetch_uses_the_explicit_target_and_publishes_a_new_revision() {
        let directory = tempfile::tempdir().expect("temp directory");
        let outcome = RemoteSyncOutcome {
            operation: RemoteOperation::Fetch,
            remote: Some("origin".into()),
            branch: Some("main".into()),
            updated: true,
            summary: "abc..def  main -> origin/main".into(),
        };
        let (service, calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), Some("origin/main"), false, false),
            vec![remote_branch("main")],
            None,
            Ok(outcome),
        );
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let result = service
            .fetch_remote(
                &opened.repository_id,
                opened.revision,
                "origin",
                Some("main"),
            )
            .await
            .expect("fetch");

        assert_eq!(
            result.outcome.operation,
            ghd_contracts::RemoteOperationView::Fetch
        );
        assert_eq!(result.outcome.remote.as_deref(), Some("origin"));
        assert_eq!(result.outcome.branch.as_deref(), Some("main"));
        assert!(result.outcome.updated);
        assert_eq!(result.outcome.summary, "abc..def  main -> origin/main");
        assert_eq!(result.repository.revision, opened.revision + 1);
        assert_eq!(
            recorded_calls(&calls),
            vec![RemoteCall {
                operation: RemoteOperation::Fetch,
                remote: Some("origin".into()),
                branch: Some("main".into()),
            }]
        );
    }

    #[tokio::test]
    async fn remote_authentication_failure_is_structured_and_attempted_once() {
        let directory = tempfile::tempdir().expect("temp directory");
        let failure = RemoteSyncError {
            operation: RemoteOperation::Push,
            kind: RemoteFailureKind::Authentication,
            exit_code: Some(128),
            message: "fatal: Authentication failed for 'https://example.invalid/repo.git/'".into(),
        };
        let (service, calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), Some("origin/main"), false, false),
            vec![remote_branch("main")],
            None,
            Err(failure),
        );
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let error = service
            .push_branch(
                &opened.repository_id,
                opened.revision,
                Some("origin"),
                Some("main"),
            )
            .await
            .expect_err("authentication must fail");
        assert_eq!(error.code(), "remote_authentication_failed");
        assert_eq!(
            error.recovery(),
            Some("Check that your SSH key or credential is available to Git, then try again.")
        );
        assert!(error.to_string().contains("Git push failed (exit 128)"));
        assert!(
            error
                .to_string()
                .contains("Authentication failed for 'https://example.invalid/repo.git/'")
        );
        let AppError::Remote(remote) = &error else {
            panic!("expected a structured remote error");
        };
        assert_eq!(remote.kind, RemoteFailureKind::Authentication);
        let view = remote.to_view();
        assert_eq!(
            view.kind,
            ghd_contracts::RemoteFailureKindView::Authentication
        );
        assert_eq!(view.exit_code, Some(128));
        assert_eq!(
            recorded_calls(&calls),
            vec![RemoteCall {
                operation: RemoteOperation::Push,
                remote: Some("origin".into()),
                branch: Some("main".into()),
            }]
        );

        // The failed write is not replayed: a refresh reads the real repository
        // state and no additional adapter call happens.
        let refreshed = service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("refresh after failure");
        assert_eq!(refreshed.revision, opened.revision + 1);
        assert_eq!(recorded_calls(&calls).len(), 1);
    }

    #[tokio::test]
    async fn remote_inputs_are_validated_before_any_adapter_call() {
        let directory = tempfile::tempdir().expect("temp directory");
        let (service, calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), Some("origin/main"), false, false),
            vec![remote_branch("main")],
            None,
            Ok(RemoteSyncOutcome {
                operation: RemoteOperation::Fetch,
                remote: None,
                branch: None,
                updated: false,
                summary: String::new(),
            }),
        );
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let credential = service
            .fetch_remote(
                &opened.repository_id,
                opened.revision,
                "https://alice:pw@example.invalid/repo.git",
                None,
            )
            .await
            .expect_err("credential-bearing URL must be rejected");
        let half_target = service
            .pull_branch(&opened.repository_id, opened.revision, Some("origin"), None)
            .await
            .expect_err("half target must be rejected");
        let option_remote = service
            .fetch_remote(
                &opened.repository_id,
                opened.revision,
                "--upload-pack=evil",
                None,
            )
            .await
            .expect_err("option-like remote must be rejected");
        let option_branch = service
            .fetch_remote(
                &opened.repository_id,
                opened.revision,
                "origin",
                Some("--all"),
            )
            .await
            .expect_err("option-like branch must be rejected");
        let missing_branch = service
            .push_branch(
                &opened.repository_id,
                opened.revision,
                Some("origin"),
                Some("missing-branch"),
            )
            .await
            .expect_err("unknown local branch must be rejected");

        for error in [
            &credential,
            &half_target,
            &option_remote,
            &option_branch,
            &missing_branch,
        ] {
            assert_eq!(error.code(), "invalid_input");
            assert!(matches!(error, AppError::InvalidInput { .. }));
        }
        assert!(
            credential
                .to_string()
                .contains("must not embed credentials")
        );
        assert!(recorded_calls(&calls).is_empty());

        let refreshed = service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("refresh view");
        let stale = service
            .fetch_remote(&opened.repository_id, opened.revision, "origin", None)
            .await
            .expect_err("stale revision must be rejected");
        assert_eq!(stale.code(), "stale_state");
        assert_eq!(refreshed.revision, opened.revision + 1);
        assert!(recorded_calls(&calls).is_empty());
    }

    #[tokio::test]
    async fn remote_pull_and_push_guard_branch_state_and_paused_operations() {
        let directory = tempfile::tempdir().expect("temp directory");
        let outcome = RemoteSyncOutcome {
            operation: RemoteOperation::Pull,
            remote: Some("origin".into()),
            branch: Some("main".into()),
            updated: false,
            summary: String::new(),
        };

        // A detached HEAD cannot pull or push by upstream.
        let (detached_service, detached_calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(None, None, true, false),
            vec![],
            None,
            Ok(outcome.clone()),
        );
        let detached = detached_service
            .open_repository(directory.path())
            .await
            .expect("open detached");
        assert_eq!(
            detached_service
                .pull_branch(
                    &detached.repository_id,
                    detached.revision,
                    Some("origin"),
                    Some("main")
                )
                .await
                .expect_err("detached pull must be rejected")
                .code(),
            "invalid_input"
        );
        assert_eq!(
            detached_service
                .push_branch(&detached.repository_id, detached.revision, None, None)
                .await
                .expect_err("detached upstream push must be rejected")
                .code(),
            "invalid_input"
        );
        assert!(recorded_calls(&detached_calls).is_empty());

        // An unborn branch has nothing to pull or push yet.
        let (unborn_service, unborn_calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), None, false, true),
            vec![],
            None,
            Ok(outcome),
        );
        let unborn = unborn_service
            .open_repository(directory.path())
            .await
            .expect("open unborn");
        assert_eq!(
            unborn_service
                .pull_branch(&unborn.repository_id, unborn.revision, None, None)
                .await
                .expect_err("unborn pull must be rejected")
                .code(),
            "invalid_input"
        );
        assert_eq!(
            unborn_service
                .push_branch(&unborn.repository_id, unborn.revision, None, None)
                .await
                .expect_err("unborn push must be rejected")
                .code(),
            "invalid_input"
        );
        assert!(recorded_calls(&unborn_calls).is_empty());

        // A paused merge blocks pull/push but read-only fetch may still run.
        let (paused_service, paused_calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), Some("origin/main"), false, false),
            vec![remote_branch("main")],
            Some(RepositoryOperation::Merge),
            Ok(RemoteSyncOutcome {
                operation: RemoteOperation::Fetch,
                remote: Some("origin".into()),
                branch: None,
                updated: true,
                summary: "fetched".into(),
            }),
        );
        let paused = paused_service
            .open_repository(directory.path())
            .await
            .expect("open paused");
        let pull_error = paused_service
            .pull_branch(
                &paused.repository_id,
                paused.revision,
                Some("origin"),
                Some("main"),
            )
            .await
            .expect_err("pull during merge must be rejected");
        assert_eq!(pull_error.code(), "invalid_input");
        assert!(pull_error.to_string().contains("merge"));
        let push_error = paused_service
            .push_branch(
                &paused.repository_id,
                paused.revision,
                Some("origin"),
                Some("main"),
            )
            .await
            .expect_err("push during merge must be rejected");
        assert_eq!(push_error.code(), "invalid_input");
        assert!(recorded_calls(&paused_calls).is_empty());
        let fetched = paused_service
            .fetch_remote(&paused.repository_id, paused.revision, "origin", None)
            .await
            .expect("fetch during a paused merge is allowed");
        assert_eq!(fetched.repository.revision, paused.revision + 1);
        assert_eq!(
            recorded_calls(&paused_calls),
            vec![RemoteCall {
                operation: RemoteOperation::Fetch,
                remote: Some("origin".into()),
                branch: None,
            }]
        );
    }

    #[tokio::test]
    async fn remote_upstream_mode_passes_no_target_and_surfaces_git_classification() {
        let directory = tempfile::tempdir().expect("temp directory");
        let (service, calls) = remote_service(
            directory.path().to_path_buf(),
            status_for_remote(Some("main"), None, false, false),
            vec![remote_branch("main")],
            None,
            Err(RemoteSyncError {
                operation: RemoteOperation::Pull,
                kind: RemoteFailureKind::Other,
                exit_code: Some(1),
                message: "There is no tracking information for the current branch.".into(),
            }),
        );
        let opened = service
            .open_repository(directory.path())
            .await
            .expect("open repository");

        let error = service
            .pull_branch(&opened.repository_id, opened.revision, None, None)
            .await
            .expect_err("missing upstream must fail");
        assert_eq!(error.code(), "remote_command_failed");
        assert!(error.to_string().contains("no tracking information"));
        assert_eq!(
            recorded_calls(&calls),
            vec![RemoteCall {
                operation: RemoteOperation::Pull,
                remote: None,
                branch: None,
            }]
        );
    }
}
