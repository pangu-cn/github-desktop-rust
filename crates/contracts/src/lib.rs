//! Serialization contracts and screen-facing view models shared by the
//! application boundary.
//!
//! Domain values stay free of wire formats. These types are the screen-facing
//! view models plus a small, stable command error shape.

use std::collections::BTreeSet;

use ghd_domain::{
    AheadBehind, BranchKind, BranchRef, BranchState, CombinedConflictDiff, CommitOutcome,
    CommitSummary, ConflictDetails, ConflictStage, ConflictStageContent, DiffHunk, DiffLine,
    DiffLineKind, DiffLineSelection, FileChange, FileChangeKind, FileDiff, GitPath, RebasePause,
    RebasePauseKind, RemoteFailureKind, RemoteOperation, RemoteProgress, RemoteProgressPhase,
    RemoteSyncOutcome, RepositoryId, RepositoryOperation, RepositoryRoot, WorkingDirectoryStatus,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryView {
    pub repository_id: String,
    pub revision: u32,
    pub root_path: String,
    pub branch: BranchView,
    pub files: Vec<FileChangeView>,
    pub operation: Option<RepositoryOperationView>,
    /// Present only while a rebase is paused; `None` for every other operation.
    pub rebase_pause: Option<RebasePauseView>,
}

impl RepositoryView {
    pub fn from_snapshot(
        repository_id: &RepositoryId,
        revision: u32,
        root: &RepositoryRoot,
        status: &WorkingDirectoryStatus,
    ) -> Self {
        Self {
            repository_id: repository_id.to_string(),
            revision,
            root_path: root.as_path().to_string_lossy().into_owned(),
            branch: BranchView::from_state(&status.branch),
            files: status
                .files
                .iter()
                .map(FileChangeView::from_change)
                .collect(),
            operation: None,
            rebase_pause: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RebasePauseKindView {
    Conflict,
    Edit,
    Reword,
    Squash,
    FixupMessage,
    ExecFailed,
    Break,
    EmptyCommit,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebasePauseView {
    pub kind: RebasePauseKindView,
    pub commit_oid: Option<String>,
    pub subject: Option<String>,
    pub message: Option<String>,
}

impl From<RebasePause> for RebasePauseView {
    fn from(pause: RebasePause) -> Self {
        Self {
            kind: match pause.kind {
                RebasePauseKind::Conflict => RebasePauseKindView::Conflict,
                RebasePauseKind::Edit => RebasePauseKindView::Edit,
                RebasePauseKind::Reword => RebasePauseKindView::Reword,
                RebasePauseKind::Squash => RebasePauseKindView::Squash,
                RebasePauseKind::FixupMessage => RebasePauseKindView::FixupMessage,
                RebasePauseKind::ExecFailed => RebasePauseKindView::ExecFailed,
                RebasePauseKind::Break => RebasePauseKindView::Break,
                RebasePauseKind::EmptyCommit => RebasePauseKindView::EmptyCommit,
                RebasePauseKind::Other => RebasePauseKindView::Other,
            },
            commit_oid: pause.commit_oid,
            subject: pause.subject,
            message: pause.message,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepositoryOperationView {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl RepositoryOperationView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }
}

impl From<RepositoryOperation> for RepositoryOperationView {
    fn from(operation: RepositoryOperation) -> Self {
        match operation {
            RepositoryOperation::Merge => Self::Merge,
            RepositoryOperation::Rebase => Self::Rebase,
            RepositoryOperation::CherryPick => Self::CherryPick,
            RepositoryOperation::Revert => Self::Revert,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchView {
    pub oid: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub detached: bool,
    pub unborn: bool,
    pub ahead_behind: Option<AheadBehindView>,
}

impl BranchView {
    fn from_state(state: &BranchState) -> Self {
        Self {
            oid: state.oid.clone(),
            head: state.head.clone(),
            upstream: state.upstream.clone(),
            detached: state.detached,
            unborn: state.unborn,
            ahead_behind: state.ahead_behind.map(AheadBehindView::from_value),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AheadBehindView {
    pub ahead: u32,
    pub behind: u32,
}

impl AheadBehindView {
    fn from_value(value: AheadBehind) -> Self {
        Self {
            ahead: value.ahead,
            behind: value.behind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeView {
    pub path: String,
    pub original_path: Option<String>,
    pub kind: FileChangeKindView,
    pub staged: bool,
    pub unstaged: bool,
    pub conflicted: bool,
}

impl FileChangeView {
    fn from_change(change: &FileChange) -> Self {
        Self {
            path: change.path.to_string_lossy().into_owned(),
            original_path: change
                .original_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            kind: FileChangeKindView::from_kind(change.kind),
            staged: change.staged,
            unstaged: change.unstaged,
            conflicted: change.conflicted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileChangeKindView {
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

impl FileChangeKindView {
    fn from_kind(kind: FileChangeKind) -> Self {
        match kind {
            FileChangeKind::Added => Self::Added,
            FileChangeKind::Modified => Self::Modified,
            FileChangeKind::Deleted => Self::Deleted,
            FileChangeKind::Renamed => Self::Renamed,
            FileChangeKind::Copied => Self::Copied,
            FileChangeKind::TypeChanged => Self::TypeChanged,
            FileChangeKind::Untracked => Self::Untracked,
            FileChangeKind::Conflicted => Self::Conflicted,
            FileChangeKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchRefView {
    pub name: String,
    pub full_name: String,
    pub target_oid: String,
    pub upstream: Option<String>,
    pub is_head: bool,
    pub kind: BranchKindView,
}

impl BranchRefView {
    pub fn from_ref(branch: &BranchRef) -> Self {
        Self {
            name: branch.name.clone(),
            full_name: branch.full_name.clone(),
            target_oid: branch.target_oid.clone(),
            upstream: branch.upstream.clone(),
            is_head: branch.is_head,
            kind: match branch.kind {
                BranchKind::Local => BranchKindView::Local,
                BranchKind::Remote => BranchKindView::Remote,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchKindView {
    Local,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitSummaryView {
    pub oid: String,
    pub parent_oids: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    pub subject: String,
    pub body: String,
}

impl CommitSummaryView {
    pub fn from_commit(commit: &CommitSummary) -> Self {
        Self {
            oid: commit.oid.clone(),
            parent_oids: commit.parent_oids.clone(),
            author_name: commit.author_name.clone(),
            author_email: commit.author_email.clone(),
            authored_at: commit.authored_at.clone(),
            subject: commit.subject.clone(),
            body: commit.body.clone(),
        }
    }
}

/// Result of committing the staged index. The embedded repository view is a
/// fresh snapshot with a new revision for subsequent commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitResultView {
    pub commit_oid: String,
    pub repository: RepositoryView,
}

impl CommitResultView {
    pub fn new(outcome: &CommitOutcome, repository: RepositoryView) -> Self {
        Self {
            commit_oid: outcome.oid.clone(),
            repository,
        }
    }
}

/// A completed remote command as exposed to the shell/UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteOperationView {
    Fetch,
    Pull,
    Push,
}

impl From<RemoteOperation> for RemoteOperationView {
    fn from(operation: RemoteOperation) -> Self {
        match operation {
            RemoteOperation::Fetch => Self::Fetch,
            RemoteOperation::Pull => Self::Pull,
            RemoteOperation::Push => Self::Push,
        }
    }
}

/// Structured remote failure category. The stable machine code and recovery
/// hint are attached to the application error; this view is for presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteFailureKindView {
    Authentication,
    Rejected,
    Unreachable,
    Other,
}

impl From<RemoteFailureKind> for RemoteFailureKindView {
    fn from(kind: RemoteFailureKind) -> Self {
        match kind {
            RemoteFailureKind::Authentication => Self::Authentication,
            RemoteFailureKind::Rejected => Self::Rejected,
            RemoteFailureKind::Unreachable => Self::Unreachable,
            RemoteFailureKind::Other => Self::Other,
        }
    }
}

/// A failed remote command without Rust error internals. `message` is the
/// credential-redacted Git text and `exit_code` is absent when Git did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFailureView {
    pub operation: RemoteOperationView,
    pub kind: RemoteFailureKindView,
    pub exit_code: Option<i32>,
    pub message: String,
}

/// Coarse phase vocabulary for a future streaming remote adapter. This slice
/// does not emit intermediate progress; the outcome alone is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteProgressPhaseView {
    Connecting,
    ReceivingObjects,
    ResolvingDeltas,
    WritingObjects,
    UpdatingRefs,
    Completed,
}

impl From<RemoteProgressPhase> for RemoteProgressPhaseView {
    fn from(phase: RemoteProgressPhase) -> Self {
        match phase {
            RemoteProgressPhase::Connecting => Self::Connecting,
            RemoteProgressPhase::ReceivingObjects => Self::ReceivingObjects,
            RemoteProgressPhase::ResolvingDeltas => Self::ResolvingDeltas,
            RemoteProgressPhase::WritingObjects => Self::WritingObjects,
            RemoteProgressPhase::UpdatingRefs => Self::UpdatingRefs,
            RemoteProgressPhase::Completed => Self::Completed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteProgressView {
    pub operation: RemoteOperationView,
    pub phase: RemoteProgressPhaseView,
    pub processed_objects: Option<u32>,
    pub total_objects: Option<u32>,
}

impl RemoteProgressView {
    pub fn from_progress(progress: &RemoteProgress) -> Self {
        Self {
            operation: progress.operation.into(),
            phase: progress.phase.into(),
            processed_objects: progress.processed_objects,
            total_objects: progress.total_objects,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSyncOutcomeView {
    pub operation: RemoteOperationView,
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub updated: bool,
    pub summary: String,
}

impl RemoteSyncOutcomeView {
    pub fn from_outcome(outcome: &RemoteSyncOutcome) -> Self {
        Self {
            operation: outcome.operation.into(),
            remote: outcome.remote.clone(),
            branch: outcome.branch.clone(),
            updated: outcome.updated,
            summary: outcome.summary.clone(),
        }
    }
}

/// Result of a remote operation. The embedded repository view is a fresh
/// snapshot with a new revision for subsequent commands, matching
/// [`CommitResultView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSyncResultView {
    pub outcome: RemoteSyncOutcomeView,
    pub repository: RepositoryView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffView {
    pub path: String,
    pub staged: bool,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunkView>,
    pub added_lines: u32,
    pub removed_lines: u32,
}

impl FileDiffView {
    pub fn from_diff(path: &GitPath, staged: bool, diff: &FileDiff) -> Self {
        Self {
            path: path.to_string_lossy().into_owned(),
            staged,
            is_binary: diff.is_binary,
            hunks: diff.hunks.iter().map(DiffHunkView::from_hunk).collect(),
            added_lines: diff.added_line_count(),
            removed_lines: diff.removed_line_count(),
        }
    }

    /// A deterministic fingerprint of the displayed diff content.
    ///
    /// Partial-stage requests carry this token. The application re-reads the
    /// diff before applying a hunk and rejects a mismatch instead of selecting
    /// a different hunk after the working tree or index changed.
    pub fn diff_fingerprint(&self) -> String {
        fn update(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        fn update_u64(hash: &mut u64, value: u64) {
            update(hash, &value.to_le_bytes());
        }

        let mut hash = 0xcbf29ce484222325u64;
        update(&mut hash, self.path.as_bytes());
        update(
            &mut hash,
            &[u8::from(self.staged), u8::from(self.is_binary)],
        );
        update_u64(&mut hash, self.hunks.len() as u64);
        update_u64(&mut hash, u64::from(self.added_lines));
        update_u64(&mut hash, u64::from(self.removed_lines));
        for hunk in &self.hunks {
            for value in [
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count,
            ] {
                update(&mut hash, &value.to_le_bytes());
            }
            match &hunk.section_heading {
                Some(heading) => {
                    update(&mut hash, &[1]);
                    update(&mut hash, heading.as_bytes());
                }
                None => update(&mut hash, &[0]),
            }
            update_u64(&mut hash, hunk.lines.len() as u64);
            for line in &hunk.lines {
                update(
                    &mut hash,
                    &[match line.kind {
                        DiffLineKindView::Context => 0,
                        DiffLineKindView::Addition => 1,
                        DiffLineKindView::Deletion => 2,
                        DiffLineKindView::Note => 3,
                    }],
                );
                for value in [line.old_line, line.new_line] {
                    match value {
                        Some(value) => {
                            update(&mut hash, &[1]);
                            update(&mut hash, &value.to_le_bytes());
                        }
                        None => update(&mut hash, &[0]),
                    }
                }
                update_u64(&mut hash, line.content.len() as u64);
                update(&mut hash, line.content.as_bytes());
            }
        }
        format!("{hash:016x}")
    }

    /// Whether applying exactly these selected line changes would change an
    /// unselected no-final-newline boundary.
    ///
    /// Git's line patch cannot represent one side of a boundary changing while
    /// the other side still carries `\ No newline at end of file`. A boundary
    /// removed by a selected change closes its side; a later kept line on that
    /// side is unrepresentable. Callers use this both to reject the write and
    /// to warn before requesting it. The selection order does not matter.
    pub fn line_selection_changes_no_newline_boundary(
        &self,
        source_staged: bool,
        selections: impl IntoIterator<Item = DiffLineSelection>,
    ) -> bool {
        let selections: BTreeSet<DiffLineSelection> = selections.into_iter().collect();
        for (hunk_index, hunk) in self.hunks.iter().enumerate() {
            let mut old_closed = false;
            let mut new_closed = false;
            let mut previous_emitted_prefix = None;
            let mut previous_kept = false;
            for (line_index, line) in hunk.lines.iter().enumerate() {
                if line.kind == DiffLineKindView::Note {
                    if previous_kept {
                        match previous_emitted_prefix {
                            Some(b' ') => {
                                old_closed = true;
                                new_closed = true;
                            }
                            Some(b'-') => old_closed = true,
                            Some(b'+') => new_closed = true,
                            _ => {}
                        }
                    }
                    previous_kept = false;
                    continue;
                }
                let selected = selections.contains(&DiffLineSelection {
                    hunk_index,
                    line_index,
                });
                let prefix = match (line.kind, source_staged, selected) {
                    (DiffLineKindView::Context, _, _) => Some(b' '),
                    (DiffLineKindView::Addition, false, true) => Some(b'+'),
                    (DiffLineKindView::Addition, false, false) => None,
                    (DiffLineKindView::Addition, true, true) => Some(b'-'),
                    (DiffLineKindView::Addition, true, false) => Some(b' '),
                    (DiffLineKindView::Deletion, false, true) => Some(b'-'),
                    (DiffLineKindView::Deletion, false, false) => Some(b' '),
                    (DiffLineKindView::Deletion, true, true) => Some(b'+'),
                    (DiffLineKindView::Deletion, true, false) => None,
                    (DiffLineKindView::Note, _, _) => None,
                };
                if let Some(prefix) = prefix {
                    let touches_old = prefix == b' ' || prefix == b'-';
                    let touches_new = prefix == b' ' || prefix == b'+';
                    if (touches_old && old_closed) || (touches_new && new_closed) {
                        return true;
                    }
                    previous_emitted_prefix = Some(prefix);
                    previous_kept = true;
                } else {
                    previous_kept = false;
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictDetailsView {
    pub path: String,
    pub stages: Vec<ConflictStageView>,
    pub worktree_present: bool,
    pub worktree_text: Option<String>,
    pub worktree_is_binary: bool,
    pub worktree_has_conflict_markers: bool,
    pub combined_diff: CombinedDiffView,
}

impl ConflictDetailsView {
    pub fn from_details(path: &GitPath, details: &ConflictDetails) -> Self {
        let mut stages: Vec<ConflictStageView> = details
            .stages
            .iter()
            .map(ConflictStageView::from_stage)
            .collect();
        stages.sort_by_key(|stage| stage.stage.number());
        let worktree_is_binary = details
            .worktree_content
            .as_ref()
            .is_some_and(|content| content.contains(&0));
        let worktree_text = if worktree_is_binary {
            None
        } else {
            details
                .worktree_content
                .as_deref()
                .and_then(|content| std::str::from_utf8(content).ok())
                .map(str::to_owned)
        };
        Self {
            path: path.to_string_lossy().into_owned(),
            stages,
            worktree_present: details.worktree_present,
            worktree_text,
            worktree_is_binary,
            worktree_has_conflict_markers: details.worktree_has_conflict_markers,
            combined_diff: CombinedDiffView::from_diff(&details.combined_diff),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombinedDiffView {
    pub hunks: Vec<CombinedDiffHunkView>,
    pub is_binary: bool,
    pub unmerged_path: bool,
}

impl CombinedDiffView {
    fn from_diff(diff: &CombinedConflictDiff) -> Self {
        Self {
            hunks: diff
                .hunks
                .iter()
                .map(|hunk| CombinedDiffHunkView {
                    header: hunk.header.clone(),
                    lines: hunk
                        .lines
                        .iter()
                        .map(|line| CombinedDiffLineView {
                            prefix: line.prefix.clone(),
                            content: line.content.clone(),
                        })
                        .collect(),
                })
                .collect(),
            is_binary: diff.is_binary,
            unmerged_path: diff.unmerged_path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombinedDiffHunkView {
    pub header: String,
    pub lines: Vec<CombinedDiffLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombinedDiffLineView {
    pub prefix: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictStageView {
    pub stage: ConflictStageViewKind,
    pub text: Option<String>,
    pub is_binary: bool,
}

impl ConflictStageView {
    fn from_stage(stage: &ConflictStageContent) -> Self {
        let is_binary = stage.content.contains(&0);
        let text = if is_binary {
            None
        } else {
            std::str::from_utf8(&stage.content).ok().map(str::to_owned)
        };
        Self {
            stage: match stage.stage {
                ConflictStage::Base => ConflictStageViewKind::Base,
                ConflictStage::Ours => ConflictStageViewKind::Ours,
                ConflictStage::Theirs => ConflictStageViewKind::Theirs,
            },
            text,
            is_binary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictStageViewKind {
    Base,
    Ours,
    Theirs,
}

impl ConflictStageViewKind {
    pub fn number(self) -> u8 {
        match self {
            Self::Base => 1,
            Self::Ours => 2,
            Self::Theirs => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Ours => "ours",
            Self::Theirs => "theirs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunkView {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub section_heading: Option<String>,
    pub lines: Vec<DiffLineView>,
}

impl DiffHunkView {
    pub fn from_hunk(hunk: &DiffHunk) -> Self {
        Self {
            old_start: hunk.old_start,
            old_count: hunk.old_count,
            new_start: hunk.new_start,
            new_count: hunk.new_count,
            section_heading: hunk.section_heading.clone(),
            lines: hunk.lines.iter().map(DiffLineView::from_line).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLineView {
    pub kind: DiffLineKindView,
    pub content: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

impl DiffLineView {
    pub fn from_line(line: &DiffLine) -> Self {
        Self {
            kind: match line.kind {
                DiffLineKind::Context => DiffLineKindView::Context,
                DiffLineKind::Addition => DiffLineKindView::Addition,
                DiffLineKind::Deletion => DiffLineKindView::Deletion,
                DiffLineKind::Note => DiffLineKindView::Note,
            },
            content: line.content.clone(),
            old_line: line.old_line,
            new_line: line.new_line,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffLineKindView {
    Context,
    Addition,
    Deletion,
    Note,
}

/// A failed command in a form the shell/UI can display without understanding
/// Rust error internals. Classification and recovery semantics belong in Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: String,
    pub message: String,
    pub recovery: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghd_domain::GitPath;

    #[test]
    fn repository_view_uses_camel_case_on_the_wire() {
        let status = WorkingDirectoryStatus {
            branch: BranchState {
                oid: Some("abc".into()),
                head: Some("main".into()),
                upstream: Some("origin/main".into()),
                ahead_behind: Some(AheadBehind {
                    ahead: 2,
                    behind: 1,
                }),
                ..BranchState::default()
            },
            files: vec![FileChange {
                path: GitPath::from_bytes(b"src/main.rs".to_vec()),
                original_path: Some(GitPath::from_bytes(b"src/old.rs".to_vec())),
                kind: FileChangeKind::Renamed,
                staged: true,
                unstaged: false,
                conflicted: false,
            }],
        };
        let repository_id = RepositoryId::new("repo-1");
        let root = RepositoryRoot::new(r"C:\work\repo");

        let view = RepositoryView::from_snapshot(&repository_id, 7, &root, &status);
        let json = serde_json::to_value(&view).expect("view must serialize");

        assert_eq!(json["repositoryId"], "repo-1");
        assert_eq!(json["revision"], 7);
        assert_eq!(json["rootPath"], r"C:\work\repo");
        assert_eq!(json["branch"]["aheadBehind"]["ahead"], 2);
        assert_eq!(json["files"][0]["originalPath"], "src/old.rs");
        assert_eq!(json["files"][0]["kind"], "renamed");
        assert_eq!(json["files"][0]["staged"], true);
    }

    #[test]
    fn command_error_has_no_required_recovery() {
        let error = CommandError {
            code: "repository_not_found".into(),
            message: "Repository is not open".into(),
            recovery: None,
        };

        assert_eq!(
            serde_json::to_value(&error).expect("error must serialize")["code"],
            "repository_not_found"
        );
    }

    #[test]
    fn history_and_diff_models_use_camel_case_on_the_wire() {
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
                section_heading: Some("fn main()".into()),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Context,
                        content: "fn main() {".into(),
                        old_line: Some(1),
                        new_line: Some(1),
                    },
                    DiffLine {
                        kind: DiffLineKind::Addition,
                        content: "    println!(\"hi\");".into(),
                        old_line: None,
                        new_line: Some(2),
                    },
                ],
            }],
        };

        let branch_json =
            serde_json::to_value(BranchRefView::from_ref(&branch)).expect("branch must serialize");
        let history_json = serde_json::to_value(CommitSummaryView::from_commit(&commit))
            .expect("commit must serialize");
        let diff_json = serde_json::to_value(FileDiffView::from_diff(
            &GitPath::from_bytes(b"src/main.rs".to_vec()),
            false,
            &diff,
        ))
        .expect("diff must serialize");

        assert_eq!(branch_json["fullName"], "refs/heads/main");
        assert_eq!(branch_json["isHead"], true);
        assert_eq!(history_json["parentOids"][0], "def");
        assert_eq!(diff_json["addedLines"], 1);
        assert_eq!(diff_json["hunks"][0]["oldCount"], 1);
        assert_eq!(diff_json["hunks"][0]["lines"][1]["newLine"], 2);
    }

    #[test]
    fn no_newline_boundary_warning_requires_the_paired_change_and_respects_direction() {
        let view = FileDiffView {
            path: "boundary.txt".into(),
            staged: false,
            is_binary: false,
            added_lines: 1,
            removed_lines: 1,
            hunks: vec![DiffHunkView {
                old_start: 1,
                old_count: 2,
                new_start: 1,
                new_count: 3,
                section_heading: None,
                lines: vec![
                    DiffLineView {
                        kind: DiffLineKindView::Context,
                        content: "first".into(),
                        old_line: Some(1),
                        new_line: Some(1),
                    },
                    DiffLineView {
                        kind: DiffLineKindView::Deletion,
                        content: "second".into(),
                        old_line: Some(2),
                        new_line: None,
                    },
                    DiffLineView {
                        kind: DiffLineKindView::Note,
                        content: "\\ No newline at end of file".into(),
                        old_line: None,
                        new_line: None,
                    },
                    DiffLineView {
                        kind: DiffLineKindView::Addition,
                        content: "SECOND".into(),
                        old_line: None,
                        new_line: Some(2),
                    },
                ],
            }],
        };
        let deletion = DiffLineSelection {
            hunk_index: 0,
            line_index: 1,
        };
        let addition = DiffLineSelection {
            hunk_index: 0,
            line_index: 3,
        };

        // Staging only the addition closes the old no-newline side first. The
        // deletion must be included; selecting it alone is representable.
        assert!(view.line_selection_changes_no_newline_boundary(false, [addition]));
        assert!(!view.line_selection_changes_no_newline_boundary(false, [deletion]));
        assert!(!view.line_selection_changes_no_newline_boundary(false, [deletion, addition]));
        assert!(
            !view
                .line_selection_changes_no_newline_boundary(false, Vec::<DiffLineSelection>::new())
        );

        // Reverse-applying the staged deletion has the mirrored constraint.
        assert!(view.line_selection_changes_no_newline_boundary(true, [deletion]));
        assert!(!view.line_selection_changes_no_newline_boundary(true, [addition]));
        assert!(!view.line_selection_changes_no_newline_boundary(true, [addition, deletion]));
    }

    #[test]
    fn remote_outcome_error_and_progress_views_use_camel_case_on_the_wire() {
        let outcome = RemoteSyncOutcome {
            operation: RemoteOperation::Push,
            remote: Some("origin".into()),
            branch: Some("main".into()),
            updated: true,
            summary: " * [new branch]      main -> main".into(),
        };
        let view = RemoteSyncOutcomeView::from_outcome(&outcome);
        let json = serde_json::to_value(&view).expect("outcome view must serialize");
        assert_eq!(json["operation"], "push");
        assert_eq!(json["remote"], "origin");
        assert_eq!(json["branch"], "main");
        assert_eq!(json["updated"], true);
        assert_eq!(json["summary"], outcome.summary);

        let failure = RemoteFailureView {
            operation: RemoteOperationView::Pull,
            kind: RemoteFailureKindView::Rejected,
            exit_code: Some(128),
            message: "fatal: Not possible to fast-forward, aborting.".into(),
        };
        let json = serde_json::to_value(&failure).expect("failure view must serialize");
        assert_eq!(json["operation"], "pull");
        assert_eq!(json["kind"], "rejected");
        assert_eq!(json["exitCode"], 128);

        let progress = RemoteProgress {
            operation: RemoteOperation::Fetch,
            phase: RemoteProgressPhase::ReceivingObjects,
            processed_objects: Some(3),
            total_objects: Some(10),
        };
        let view = RemoteProgressView::from_progress(&progress);
        let json = serde_json::to_value(&view).expect("progress view must serialize");
        assert_eq!(json["operation"], "fetch");
        assert_eq!(json["phase"], "receivingObjects");
        assert_eq!(json["processedObjects"], 3);
        assert_eq!(json["totalObjects"], 10);

        let result = RemoteSyncResultView {
            outcome: RemoteSyncOutcomeView::from_outcome(&outcome),
            repository: RepositoryView::from_snapshot(
                &RepositoryId::new("repo-1"),
                7,
                &RepositoryRoot::new(r"C:\work\repo"),
                &WorkingDirectoryStatus::default(),
            ),
        };
        let json = serde_json::to_value(&result).expect("result view must serialize");
        assert_eq!(json["outcome"]["operation"], "push");
        assert_eq!(json["repository"]["revision"], 7);
    }
}
