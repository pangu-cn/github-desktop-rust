use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use async_trait::async_trait;
use ghd_application::{GitEngine, GitError, RemoteSyncError};
use ghd_domain::{
    BranchRef, CommitOutcome, CommitSummary, ConflictDetails, ConflictStage, ConflictStageContent,
    DiffLineSelection, FileDiff, GitPath, RebaseEmptyMode, RebasePause, RebasePauseKind,
    RebaseTodoInstruction, RemoteFailureKind, RemoteOperation, RemoteSyncOutcome, RepositoryKey,
    RepositoryOperation, RepositoryRoot, WorkingDirectoryStatus, contains_conflict_markers,
    is_safe_remote_argument, is_safe_remote_branch_argument,
};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::{
    branch_parser::parse_branches,
    diff_parser::{
        extract_hunks_patch, extract_lines_patch, parse_combined_diff, parse_unified_diff,
    },
    history_parser::parse_history,
    remote_cli::{classify_remote_failure, sanitize_git_text, summarize_git_output},
    status_parser::parse_porcelain_v2,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_STDERR_CHARS: usize = 8_000;

/// Git's command-line executable, the compatibility engine for the first slice.
#[derive(Debug, Clone)]
pub struct GitCliEngine {
    program: PathBuf,
}

impl Default for GitCliEngine {
    fn default() -> Self {
        Self::new("git")
    }
}

impl GitCliEngine {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command.arg("-C").arg(cwd);

        // Repository-local behavior must come from the repository, not from
        // whatever Git overrides happened to be inherited by the desktop app.
        for (key, _) in std::env::vars_os() {
            if is_git_override(&key) {
                command.env_remove(key);
            }
        }
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .kill_on_drop(true);

        #[cfg(windows)]
        {
            // Do not flash a console window when the GUI reads repository state.
            command.creation_flags(CREATE_NO_WINDOW);
        }

        command
    }

    fn diff_command(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        staged: bool,
    ) -> Command {
        let mut command = self.command(root.as_path());
        command.args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--patch",
            "--unified=3",
        ]);
        if staged {
            command.arg("--cached");
        }
        command.arg("--").arg(path.to_string_lossy().as_ref());
        if let Some(old_path) = old_path.filter(|old_path| *old_path != path) {
            command.arg(old_path.to_string_lossy().as_ref());
        }
        command
    }

    async fn absolute_git_dir(&self, root: &RepositoryRoot) -> Result<PathBuf, GitError> {
        let operation = "git rev-parse --git-dir";
        let mut command = self.command(root.as_path());
        command.args(["rev-parse", "--path-format=absolute", "--git-dir"]);
        let stdout = read_stdout(command, operation).await?;
        let path = trim_line_endings(&stdout);
        if path.is_empty() {
            return Err(GitError::Parse {
                operation,
                message: "Git returned an empty git directory".into(),
            });
        }
        let path = String::from_utf8(path.to_vec()).map_err(|_| GitError::Parse {
            operation,
            message: "Git returned a git directory that is not UTF-8".into(),
        })?;
        Ok(PathBuf::from(path))
    }

    async fn commit_with_message(
        &self,
        root: &RepositoryRoot,
        operation: &'static str,
        args: &[&str],
        message: &str,
    ) -> Result<(), GitError> {
        let mut command = self.command(root.as_path());
        command.args(args);
        let mut input = Vec::with_capacity(message.len() + 1);
        input.extend_from_slice(message.as_bytes());
        input.push(b'\n');
        self.run_with_stdin(command, operation, &input).await
    }

    async fn run_with_stdin(
        &self,
        mut command: Command,
        operation: &'static str,
        input: &[u8],
    ) -> Result<(), GitError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command
            .spawn()
            .map_err(|source| GitError::Spawn { operation, source })?;
        let mut stdin = child.stdin.take().ok_or_else(|| GitError::Io {
            operation,
            source: std::io::Error::other("Git stdin was not available"),
        })?;
        if let Err(source) = stdin.write_all(input).await {
            return Err(GitError::Io { operation, source });
        }
        drop(stdin);

        let output = child
            .wait_with_output()
            .await
            .map_err(|source| GitError::Io { operation, source })?;
        if !output.status.success() {
            return Err(GitError::CommandFailed {
                operation,
                exit_code: output.status.code(),
                stderr: summarize_stderr(&output.stderr),
            });
        }
        Ok(())
    }

    /// Run one remote Git command exactly once. The shared [`Self::command`]
    /// helper is reused, so the inherited `GIT_*` overrides are removed,
    /// `GIT_TERMINAL_PROMPT=0` and the `C` locale apply, the process is killed
    /// if the future is dropped, and no console window is created on Windows.
    ///
    /// A non-zero exit becomes a structured [`RemoteSyncError`]. The raw
    /// stderr is classified first and then credential-redacted for the
    /// returned message; it is never logged or written anywhere by this
    /// adapter, and the failed command is never retried.
    async fn run_remote_command(
        &self,
        root: &RepositoryRoot,
        operation: RemoteOperation,
        args: &[&str],
    ) -> Result<std::process::Output, RemoteSyncError> {
        let mut command = self.command(root.as_path());
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = command.output().await.map_err(|source| RemoteSyncError {
            operation,
            kind: RemoteFailureKind::Other,
            exit_code: None,
            message: format!("could not run Git {}: {source}", operation.label()),
        })?;
        if output.status.success() {
            return Ok(output);
        }
        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        let kind = classify_remote_failure(&raw_stderr);
        Err(RemoteSyncError {
            operation,
            kind,
            exit_code: output.status.code(),
            message: sanitize_git_text(&output.stderr),
        })
    }

    /// Read-only snapshot of remote-tracking refs used to report whether a
    /// fetch or push changed anything. `None` when the probe itself fails; the
    /// caller then falls back to inspecting Git's standard output.
    async fn remote_tracking_refs_snapshot(&self, root: &RepositoryRoot) -> Option<String> {
        let mut command = self.command(root.as_path());
        command.args([
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/remotes",
        ]);
        let output = command.output().await.ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Read-only `HEAD` object id snapshot. `None` for an unborn branch or a
    /// failed probe; pull uses its equality before/after to report an update.
    async fn head_oid_snapshot(&self, root: &RepositoryRoot) -> Option<String> {
        let mut command = self.command(root.as_path());
        command.args(["rev-parse", "--verify", "-q", "HEAD"]);
        let output = command.output().await.ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    async fn rebase_remaining_needs_message_editor(
        &self,
        root: &RepositoryRoot,
    ) -> Result<bool, GitError> {
        let git_dir = self.absolute_git_dir(root).await?;
        let todo = read_rebase_metadata(&git_dir.join("rebase-merge"), "git-rebase-todo")
            .unwrap_or_default();
        Ok(todo.lines().any(rebase_todo_line_needs_message_editor))
    }
}

#[async_trait]
impl GitEngine for GitCliEngine {
    async fn discover(&self, path: &Path) -> Result<RepositoryRoot, GitError> {
        let operation = "repository discovery";
        let output = self
            .command(path)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .await
            .map_err(|source| GitError::Spawn { operation, source })?;

        if !output.status.success() {
            return Err(GitError::NotARepository {
                path: path.to_path_buf(),
                detail: summarize_stderr(&output.stderr),
            });
        }

        let root = trim_line_endings(&output.stdout);
        if root.is_empty() {
            return Err(GitError::Parse {
                operation,
                message: "Git returned an empty repository root".into(),
            });
        }
        let root = String::from_utf8(root.to_vec()).map_err(|_| GitError::Parse {
            operation,
            message: "Git returned a repository root that is not UTF-8".into(),
        })?;

        Ok(RepositoryRoot::new(root))
    }

    async fn status(&self, root: &RepositoryRoot) -> Result<WorkingDirectoryStatus, GitError> {
        let operation = "git status";
        let mut command = self.command(root.as_path());
        command.args([
            "--no-optional-locks",
            "status",
            "--branch",
            "--porcelain=2",
            "-z",
            "--untracked-files=all",
        ]);
        let stdout = read_stdout(command, operation).await?;

        parse_porcelain_v2(&stdout).map_err(|error| GitError::Parse {
            operation,
            message: error.to_string(),
        })
    }

    async fn branches(&self, root: &RepositoryRoot) -> Result<Vec<BranchRef>, GitError> {
        let operation = "git for-each-ref";
        let mut command = self.command(root.as_path());
        command.args([
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(upstream:short)%00%(HEAD)%00%(symref)",
            "--sort=refname",
            "refs/heads",
            "refs/remotes",
        ]);
        let stdout = read_stdout(command, operation).await?;

        parse_branches(&stdout).map_err(|error| GitError::Parse {
            operation,
            message: error.to_string(),
        })
    }

    async fn history(
        &self,
        root: &RepositoryRoot,
        revision: &str,
        limit: u32,
    ) -> Result<Vec<CommitSummary>, GitError> {
        let operation = "git log";
        let mut command = self.command(root.as_path());
        command
            .args([
                "log",
                "--no-color",
                "--no-show-signature",
                "--format=format:%H%x00%P%x00%an%x00%ae%x00%aI%x00%s%x00%b%x00",
            ])
            .arg(format!("--max-count={limit}"))
            .arg(revision)
            .arg("--");
        let stdout = read_stdout(command, operation).await?;

        parse_history(&stdout).map_err(|error| GitError::Parse {
            operation,
            message: error.to_string(),
        })
    }

    async fn diff(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        staged: bool,
    ) -> Result<FileDiff, GitError> {
        let operation = "git diff";
        let command = self.diff_command(root, path, old_path, staged);
        let stdout = read_stdout(command, operation).await?;
        parse_unified_diff(&stdout).map_err(|error| GitError::Parse {
            operation,
            message: error.to_string(),
        })
    }

    async fn apply_hunks(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        source_staged: bool,
        hunk_indices: &[usize],
    ) -> Result<(), GitError> {
        let diff_operation = "git diff";
        let diff = self.diff_command(root, path, old_path, source_staged);
        let stdout = read_stdout(diff, diff_operation).await?;
        let patch = extract_hunks_patch(&stdout, hunk_indices)
            .map_err(|error| GitError::Parse {
                operation: diff_operation,
                message: error.to_string(),
            })?
            .ok_or_else(|| GitError::Parse {
                operation: diff_operation,
                message: "one or more requested hunk indices are not present in the current diff"
                    .into(),
            })?;

        let operation = "git apply --cached";
        let mut apply = self.command(root.as_path());
        apply.args(["apply", "--cached"]);
        if source_staged {
            apply.arg("--reverse");
        }
        apply.arg("-");
        self.run_with_stdin(apply, operation, &patch).await
    }

    async fn apply_lines(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        old_path: Option<&GitPath>,
        source_staged: bool,
        line_selections: &[DiffLineSelection],
    ) -> Result<(), GitError> {
        let diff_operation = "git diff";
        let diff = self.diff_command(root, path, old_path, source_staged);
        let stdout = read_stdout(diff, diff_operation).await?;
        let patch = extract_lines_patch(&stdout, source_staged, line_selections)
            .map_err(|error| GitError::Parse {
                operation: diff_operation,
                message: error.to_string(),
            })?
            .ok_or_else(|| GitError::Parse {
                operation: diff_operation,
                message: "one or more requested diff lines are not present in the current diff"
                    .into(),
            })?;

        let operation = "git apply --cached";
        let mut apply = self.command(root.as_path());
        apply.args(["apply", "--cached", "-"]);
        self.run_with_stdin(apply, operation, &patch).await
    }

    async fn conflict_details(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
    ) -> Result<Option<ConflictDetails>, GitError> {
        let operation = "git ls-files -u";
        let mut command = self.command(root.as_path());
        command
            .args(["--literal-pathspecs", "ls-files", "-u", "-z", "--"])
            .arg(path.to_string_lossy().as_ref());
        let stdout = read_stdout(command, operation).await?;
        let entries = parse_unmerged_stage_entries(&stdout)
            .map_err(|message| GitError::Parse { operation, message })?;
        if entries.is_empty() {
            return Ok(None);
        }

        let mut stages = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut cat_file = self.command(root.as_path());
            cat_file.args(["cat-file", "blob", &entry.oid]);
            let content = read_stdout(cat_file, "git cat-file blob").await?;
            stages.push(ConflictStageContent {
                stage: entry.stage,
                content,
            });
        }
        stages.sort_by_key(|stage| stage.stage);

        let worktree = match std::fs::read(root.as_path().join(path.to_string_lossy().as_ref())) {
            Ok(content) => Some(content),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(GitError::Io {
                    operation: "read conflicted worktree file",
                    source,
                });
            }
        };
        let worktree_has_conflict_markers =
            worktree.as_deref().is_some_and(contains_conflict_markers);

        let operation = "git diff --cc";
        let mut command = self.command(root.as_path());
        command
            .args([
                "--no-optional-locks",
                "--literal-pathspecs",
                "diff",
                "--cc",
                "--no-color",
                "--no-ext-diff",
                "--",
            ])
            .arg(path.to_string_lossy().as_ref());
        let stdout = read_stdout(command, operation).await?;
        let combined_diff = parse_combined_diff(&stdout);

        Ok(Some(ConflictDetails {
            stages,
            worktree_present: worktree.is_some(),
            worktree_content: worktree,
            worktree_has_conflict_markers,
            combined_diff,
        }))
    }

    async fn take_conflict_side(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        stage: ConflictStage,
    ) -> Result<(), GitError> {
        let (flag, operation) = match stage {
            ConflictStage::Ours => ("--ours", "git checkout --ours"),
            ConflictStage::Theirs => ("--theirs", "git checkout --theirs"),
            ConflictStage::Base => {
                return Err(GitError::Parse {
                    operation: "git checkout conflict side",
                    message: "only the ours or theirs stage can be taken".into(),
                });
            }
        };
        let mut command = self.command(root.as_path());
        command
            .args(["--literal-pathspecs", "checkout", flag, "--"])
            .arg(path.to_string_lossy().as_ref());
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn write_conflict_worktree_file(
        &self,
        root: &RepositoryRoot,
        path: &GitPath,
        content: &str,
    ) -> Result<(), GitError> {
        let operation = "write conflicted worktree file";
        let relative = std::str::from_utf8(path.as_bytes()).map_err(|_| GitError::Parse {
            operation,
            message: "conflict editor paths must be UTF-8".into(),
        })?;
        if relative.is_empty() || relative.contains('\\') || relative.contains(':') {
            return Err(GitError::Parse {
                operation,
                message: "conflict editor paths must be relative slash-separated paths".into(),
            });
        }
        let mut target = root.as_path().to_path_buf();
        for component in relative.split('/') {
            if component.is_empty() || matches!(component, "." | "..") {
                return Err(GitError::Parse {
                    operation,
                    message: "conflict editor paths cannot contain empty, '.' or '..' components"
                        .into(),
                });
            }
            target.push(component);
        }

        // Writes go through the filesystem rather than Git, so resolve the
        // parent and reject symlinked/non-regular targets. A path reported by
        // Git must stay inside this repository's canonical working tree.
        let canonical_root = std::fs::canonicalize(root.as_path())
            .map_err(|source| GitError::Io { operation, source })?;
        let parent = target.parent().ok_or_else(|| GitError::Parse {
            operation,
            message: "conflict editor path has no parent directory".into(),
        })?;
        let canonical_parent =
            std::fs::canonicalize(parent).map_err(|source| GitError::Io { operation, source })?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(GitError::Parse {
                operation,
                message: "conflict editor path escapes the repository working tree".into(),
            });
        }
        let file_name = target.file_name().ok_or_else(|| GitError::Parse {
            operation,
            message: "conflict editor path has no file name".into(),
        })?;
        let target = canonical_parent.join(file_name);
        match std::fs::symlink_metadata(&target) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                    return Err(GitError::Parse {
                        operation,
                        message: "conflict editor only writes regular, non-symlink files".into(),
                    });
                }
            }
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(GitError::Io { operation, source });
            }
        }
        std::fs::write(target, content.as_bytes())
            .map_err(|source| GitError::Io { operation, source })
    }

    async fn repository_key(&self, root: &RepositoryRoot) -> Result<RepositoryKey, GitError> {
        let operation = "git rev-parse --git-common-dir";
        let mut command = self.command(root.as_path());
        command.args(["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        let stdout = read_stdout(command, operation).await?;
        let path = trim_line_endings(&stdout);
        if path.is_empty() {
            return Err(GitError::Parse {
                operation,
                message: "Git returned an empty common directory".into(),
            });
        }
        let path = String::from_utf8(path.to_vec()).map_err(|_| GitError::Parse {
            operation,
            message: "Git returned a common directory that is not UTF-8".into(),
        })?;
        Ok(RepositoryKey::new(path))
    }

    async fn operation_state(
        &self,
        root: &RepositoryRoot,
    ) -> Result<Option<RepositoryOperation>, GitError> {
        let git_dir = self.absolute_git_dir(root).await?;
        let state =
            if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir() {
                Some(RepositoryOperation::Rebase)
            } else if git_dir.join("MERGE_HEAD").exists() {
                Some(RepositoryOperation::Merge)
            } else if git_dir.join("CHERRY_PICK_HEAD").exists() {
                Some(RepositoryOperation::CherryPick)
            } else if git_dir.join("REVERT_HEAD").exists() {
                Some(RepositoryOperation::Revert)
            } else {
                None
            };
        Ok(state)
    }

    async fn rebase_pause_state(
        &self,
        root: &RepositoryRoot,
    ) -> Result<Option<RebasePause>, GitError> {
        let git_dir = self.absolute_git_dir(root).await?;
        let merge_dir = git_dir.join("rebase-merge");
        if !merge_dir.is_dir() {
            return Ok(git_dir
                .join("rebase-apply")
                .is_dir()
                .then_some(RebasePause {
                    kind: RebasePauseKind::Other,
                    commit_oid: None,
                    subject: None,
                    message: None,
                }));
        }

        let message = read_rebase_metadata(&merge_dir, "message");
        let commit_oid = read_rebase_metadata(&merge_dir, "stopped-sha");
        let done = read_rebase_metadata(&merge_dir, "done").unwrap_or_default();
        let last_line = done
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        let mut last_tokens = last_line.split_whitespace();
        let last_command = last_tokens.next().unwrap_or("");
        let last_flag = last_tokens.next();

        let kind = if last_command == "squash" {
            // A squash stop also has `rebase-merge/amend` (the first commit of
            // the combination at HEAD), so it must be classified before Edit.
            RebasePauseKind::Squash
        } else if last_command == "fixup" && last_flag == Some("-c") {
            // `fixup -c` stages the current commit and prepares a combined
            // message, just like Squash, but starts from the fixup commit's
            // message. It also has an `amend` file, so classify it before Edit.
            RebasePauseKind::FixupMessage
        } else if last_command == "exec" {
            // A successful exec instruction does not pause. If Git leaves the
            // rebase stopped with `exec` as the last done command, that command
            // failed; Continue resumes at the next instruction without rerunning
            // it.
            RebasePauseKind::ExecFailed
        } else if merge_dir.join("amend").is_file() {
            RebasePauseKind::Edit
        } else if last_command == "break" {
            RebasePauseKind::Break
        } else if last_command == "reword" {
            RebasePauseKind::Reword
        } else if commit_oid.is_some() && last_command == "pick" {
            // At a clean empty-commit stop the current pick has not produced a
            // commit. If the index equals HEAD (exit 0 from --quiet), there are
            // no staged changes to commit, so Continue would drop this pick.
            let mut diff = self.command(root.as_path());
            diff.args(["diff", "--cached", "--quiet"]);
            let output = diff.output().await.map_err(|source| GitError::Spawn {
                operation: "git diff --cached --quiet",
                source,
            })?;
            if output.status.success() {
                RebasePauseKind::EmptyCommit
            } else {
                RebasePauseKind::Other
            }
        } else {
            RebasePauseKind::Other
        };
        let subject = if kind == RebasePauseKind::ExecFailed {
            last_line
                .trim()
                .strip_prefix("exec")
                .map(str::trim)
                .filter(|command| !command.is_empty())
                .map(str::to_owned)
        } else {
            let skip_comments = matches!(
                kind,
                RebasePauseKind::Squash | RebasePauseKind::FixupMessage
            );
            message.as_deref().and_then(|message| {
                message
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty() && (!skip_comments || !line.starts_with('#')))
                    .map(str::to_owned)
            })
        };

        Ok(Some(RebasePause {
            kind,
            commit_oid,
            subject,
            message,
        }))
    }

    async fn keep_empty_rebase_commit(&self, root: &RepositoryRoot) -> Result<(), GitError> {
        let git_dir = self.absolute_git_dir(root).await?;
        let stopped_sha = read_rebase_metadata(&git_dir.join("rebase-merge"), "stopped-sha")
            .filter(|oid| oid.len() >= 40 && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| GitError::Parse {
                operation: "git commit --allow-empty",
                message: "the empty rebase stop has no valid stopped commit id".into(),
            })?;
        let mut commit = self.command(root.as_path());
        commit.args([
            "-c",
            "core.editor=true",
            "commit",
            "--allow-empty",
            "--no-edit",
        ]);
        commit.arg(format!("--reuse-message={stopped_sha}"));
        read_stdout(commit, "git commit --allow-empty").await?;

        let editor = if self.rebase_remaining_needs_message_editor(root).await? {
            "false"
        } else {
            "true"
        };
        let mut continue_rebase = self.command(root.as_path());
        continue_rebase
            .arg("-c")
            .arg(format!("core.editor={editor}"))
            .args(["rebase", "--continue"]);
        read_stdout(continue_rebase, "git rebase --continue")
            .await
            .map(|_| ())
    }

    async fn amend_reword_commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
    ) -> Result<(), GitError> {
        // `--only` with `--amend` rewrites just the commit object's message:
        // staged content is neither absorbed into the tree nor cleared. Git
        // preserves the original author for an amend.
        self.commit_with_message(
            root,
            "git commit --amend",
            &[
                "-c",
                "core.editor=true",
                "commit",
                "--amend",
                "--only",
                "--file",
                "-",
            ],
            message,
        )
        .await
    }

    async fn complete_combined_commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
    ) -> Result<(), GitError> {
        // Unlike reword's `--only`, this amend intentionally commits a staged
        // squash or `fixup -c` result into HEAD while preserving HEAD's author.
        // `--cleanup=strip` matches Git's editor cleanup for the prepared
        // combined message, whose header and section labels start with `#`.
        self.commit_with_message(
            root,
            "git commit --amend",
            &[
                "-c",
                "core.editor=true",
                "commit",
                "--amend",
                "--cleanup=strip",
                "--file",
                "-",
            ],
            message,
        )
        .await
    }

    async fn stage(&self, root: &RepositoryRoot, paths: &[GitPath]) -> Result<(), GitError> {
        let operation = "git add";
        let mut command = self.command(root.as_path());
        command.args(["--literal-pathspecs", "add", "-A", "--"]);
        for path in paths {
            command.arg(path.to_string_lossy().as_ref());
        }
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn unstage(
        &self,
        root: &RepositoryRoot,
        paths: &[GitPath],
        unborn: bool,
    ) -> Result<(), GitError> {
        let operation = "git unstage";
        let mut command = self.command(root.as_path());
        if unborn {
            command.args(["rm", "--cached", "--quiet", "--ignore-unmatch", "--"]);
        } else {
            command.args(["--literal-pathspecs", "reset", "--quiet", "HEAD", "--"]);
        }
        for path in paths {
            command.arg(path.to_string_lossy().as_ref());
        }
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn discard_worktree(
        &self,
        root: &RepositoryRoot,
        paths: &[GitPath],
        untracked: bool,
    ) -> Result<(), GitError> {
        let operation = if untracked {
            "git clean"
        } else {
            "git restore --worktree"
        };
        let mut command = self.command(root.as_path());
        if untracked {
            // Intentionally no `-x` and no directory option: ignored files stay
            // untouched and only the named untracked paths from status are
            // removed.
            command.args(["--literal-pathspecs", "clean", "-f", "--"]);
        } else {
            command.args(["--literal-pathspecs", "restore", "--worktree", "--"]);
        }
        for path in paths {
            command.arg(path.to_string_lossy().as_ref());
        }
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn create_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError> {
        let operation = "git switch -c";
        let mut command = self.command(root.as_path());
        // `name` is validated by the application layer before it reaches the
        // adapter. Git rejects branch names that begin with '-'.
        command.args(["switch", "-c", name]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn switch_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError> {
        let operation = "git switch";
        let mut command = self.command(root.as_path());
        command.args(["switch", "--no-guess", name]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn delete_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError> {
        let operation = "git branch -d";
        let mut command = self.command(root.as_path());
        // `-d` is deliberately used instead of `-D`: an unmerged branch is a
        // reportable error and is never force-deleted.
        command.args(["branch", "-d", "--", name]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn merge_branch(&self, root: &RepositoryRoot, name: &str) -> Result<(), GitError> {
        let operation = "git merge";
        let mut command = self.command(root.as_path());
        command.args(["merge", "--no-edit", "--no-stat", name]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn rebase_branch(
        &self,
        root: &RepositoryRoot,
        name: &str,
        empty_mode: RebaseEmptyMode,
    ) -> Result<(), GitError> {
        let operation = "git rebase";
        let mut command = self.command(root.as_path());
        // Never silently stash via the user's Git configuration: the
        // working-tree guard and conflict recovery stay visible to the app.
        // Reapplying clean cherry-picks makes Drop/Keep/Stop consistent for
        // commits Git recognizes as already applied upstream; without it Git
        // pre-drops those commits and never consults --empty for them.
        command.args([
            "-c",
            "core.editor=true",
            "rebase",
            "--no-autostash",
            rebase_empty_mode_arg(empty_mode),
            "--reapply-cherry-picks",
            name,
        ]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn rebase_todo_commits(
        &self,
        root: &RepositoryRoot,
        name: &str,
        limit: u32,
    ) -> Result<Vec<CommitSummary>, GitError> {
        let operation = "git log";
        let mut command = self.command(root.as_path());
        command
            .args([
                "log",
                "--no-color",
                "--no-show-signature",
                "--topo-order",
                "--format=format:%H%x00%P%x00%an%x00%ae%x00%aI%x00%s%x00%b%x00",
            ])
            .arg(format!("--max-count={limit}"))
            .arg(format!("{name}..HEAD"))
            .arg("--");
        let stdout = read_stdout(command, operation).await?;
        let mut commits = parse_history(&stdout).map_err(|error| GitError::Parse {
            operation,
            message: error.to_string(),
        })?;
        // `--max-count` selects the newest commits before this reversal. The
        // caller rejects an over-limit list, so the partial window is never
        // presented as a complete plan.
        commits.reverse();
        Ok(commits)
    }

    async fn rebase_interactive(
        &self,
        root: &RepositoryRoot,
        name: &str,
        empty_mode: RebaseEmptyMode,
        todo: &[RebaseTodoInstruction],
    ) -> Result<(), GitError> {
        let operation = "git rebase --interactive";
        if todo.is_empty() {
            return Err(GitError::Parse {
                operation,
                message: "an interactive rebase needs at least one todo instruction".into(),
            });
        }
        let mut todo_text = String::new();
        for instruction in todo {
            let mut line = format!(
                "{} {}\n",
                instruction.action.git_command(),
                instruction.commit_oid
            );
            if instruction.action.needs_exec_command() {
                let Some(command) = instruction
                    .exec_command
                    .as_deref()
                    .map(str::trim)
                    .filter(|command| !command.is_empty())
                else {
                    return Err(GitError::Parse {
                        operation,
                        message: "an exec instruction needs a non-empty shell command".into(),
                    });
                };
                if command.chars().any(|ch| matches!(ch, '\n' | '\r' | '\0')) {
                    return Err(GitError::Parse {
                        operation,
                        message: "an exec command must be a single line".into(),
                    });
                }
                line.push_str("exec ");
                line.push_str(command);
                line.push('\n');
            } else if instruction.exec_command.is_some() {
                return Err(GitError::Parse {
                    operation,
                    message: "only an exec instruction can carry a shell command".into(),
                });
            }
            if instruction.action.inserts_break_after() {
                // `break` is a standalone Git todo command with no commit
                // id. Placing it after this pick pauses before the next
                // instruction, or before Git finalizes the branch when this
                // is the last instruction.
                line.push_str("break\n");
            }
            todo_text.push_str(&line);
        }
        let plan = tempfile::Builder::new()
            .prefix("ghd-rebase-todo-")
            .suffix(".txt")
            .tempfile()
            .map_err(|source| GitError::Io {
                operation: "create interactive rebase plan",
                source,
            })?;
        std::fs::write(plan.path(), todo_text.as_bytes()).map_err(|source| GitError::Io {
            operation: "write interactive rebase plan",
            source,
        })?;
        let editor = if todo
            .iter()
            .any(|instruction| instruction.action.needs_message_editor())
        {
            "false"
        } else {
            "true"
        };
        let sequence_editor = format!("cp {}", shell_single_quote(&plan.path().to_string_lossy()));
        let mut command = self.command(root.as_path());
        command
            .arg("-c")
            .arg(format!("core.editor={editor}"))
            .args([
                "rebase",
                "--no-autostash",
                rebase_empty_mode_arg(empty_mode),
                "--reapply-cherry-picks",
                "--interactive",
                name,
            ]);
        command.env("GIT_EDITOR", editor);
        command.env("GIT_SEQUENCE_EDITOR", sequence_editor);
        let result = read_stdout(command, operation).await;
        drop(plan);
        result.map(|_| ())
    }

    async fn cherry_pick_commits(
        &self,
        root: &RepositoryRoot,
        oids: &[String],
        allow_empty: bool,
    ) -> Result<(), GitError> {
        let operation = "git cherry-pick";
        if oids.is_empty() {
            return Err(GitError::Parse {
                operation,
                message: "at least one validated commit id is required".into(),
            });
        }
        let mut command = self.command(root.as_path());
        command.args(["-c", "core.editor=true", "cherry-pick"]);
        if allow_empty {
            command.arg("--allow-empty");
        }
        for oid in oids {
            command.arg(oid);
        }
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn revert_commit(&self, root: &RepositoryRoot, oid: &str) -> Result<(), GitError> {
        let operation = "git revert";
        let mut command = self.command(root.as_path());
        command.args(["-c", "core.editor=true", "revert", "--no-edit", oid]);
        read_stdout(command, operation).await.map(|_| ())
    }

    async fn continue_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError> {
        let mut command = self.command(root.as_path());
        if operation == RepositoryOperation::Rebase {
            let editor = if self.rebase_remaining_needs_message_editor(root).await? {
                "false"
            } else {
                "true"
            };
            command
                .arg("-c")
                .arg(format!("core.editor={editor}"))
                .args(["rebase", "--continue"]);
            return read_stdout(command, "git rebase --continue")
                .await
                .map(|_| ());
        }
        let (label, args): (&str, &[&str]) = match operation {
            // `git commit --no-edit` is equivalent to finishing the merge with
            // the prepared MERGE_MSG, but never waits for an interactive editor.
            RepositoryOperation::Merge => ("git merge --continue", &["commit", "--no-edit"]),
            RepositoryOperation::Rebase => unreachable!("handled above"),
            RepositoryOperation::CherryPick => (
                "git cherry-pick --continue",
                &["-c", "core.editor=true", "cherry-pick", "--continue"],
            ),
            RepositoryOperation::Revert => (
                "git revert --continue",
                &["-c", "core.editor=true", "revert", "--continue"],
            ),
        };
        command.args(args);
        read_stdout(command, label).await.map(|_| ())
    }

    async fn abort_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError> {
        let (label, args): (&str, &[&str]) = match operation {
            RepositoryOperation::Merge => ("git merge --abort", &["merge", "--abort"]),
            RepositoryOperation::Rebase => ("git rebase --abort", &["rebase", "--abort"]),
            RepositoryOperation::CherryPick => {
                ("git cherry-pick --abort", &["cherry-pick", "--abort"])
            }
            RepositoryOperation::Revert => ("git revert --abort", &["revert", "--abort"]),
        };
        let mut command = self.command(root.as_path());
        command.args(args);
        read_stdout(command, label).await.map(|_| ())
    }

    async fn skip_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError> {
        if operation == RepositoryOperation::Rebase {
            let editor = if self.rebase_remaining_needs_message_editor(root).await? {
                "false"
            } else {
                "true"
            };
            let mut command = self.command(root.as_path());
            command
                .arg("-c")
                .arg(format!("core.editor={editor}"))
                .args(["rebase", "--skip"]);
            return read_stdout(command, "git rebase --skip").await.map(|_| ());
        }
        let (label, args): (&str, &[&str]) = match operation {
            RepositoryOperation::Merge => {
                return Err(GitError::Parse {
                    operation: "git merge --skip",
                    message: "merge has no skip operation; use continue or abort".into(),
                });
            }
            RepositoryOperation::Rebase => unreachable!("handled above"),
            RepositoryOperation::CherryPick => (
                "git cherry-pick --skip",
                &["-c", "core.editor=true", "cherry-pick", "--skip"],
            ),
            RepositoryOperation::Revert => (
                "git revert --skip",
                &["-c", "core.editor=true", "revert", "--skip"],
            ),
        };
        let mut command = self.command(root.as_path());
        command.args(args);
        read_stdout(command, label).await.map(|_| ())
    }

    async fn quit_operation(
        &self,
        root: &RepositoryRoot,
        operation: RepositoryOperation,
    ) -> Result<(), GitError> {
        let (label, args): (&str, &[&str]) = match operation {
            RepositoryOperation::Merge => ("git merge --quit", &["merge", "--quit"]),
            RepositoryOperation::Rebase => ("git rebase --quit", &["rebase", "--quit"]),
            RepositoryOperation::CherryPick => {
                ("git cherry-pick --quit", &["cherry-pick", "--quit"])
            }
            RepositoryOperation::Revert => ("git revert --quit", &["revert", "--quit"]),
        };
        let mut command = self.command(root.as_path());
        command.args(args);
        read_stdout(command, label).await.map(|_| ())
    }

    async fn commit(
        &self,
        root: &RepositoryRoot,
        message: &str,
        amend: bool,
    ) -> Result<CommitOutcome, GitError> {
        let operation = "git commit";
        let args: &[&str] = if amend {
            &["commit", "--file", "-", "--amend"]
        } else {
            &["commit", "--file", "-"]
        };
        self.commit_with_message(root, operation, args, message)
            .await?;

        let mut rev_parse = self.command(root.as_path());
        rev_parse.args(["rev-parse", "--verify", "HEAD"]);
        let stdout = read_stdout(rev_parse, "git rev-parse HEAD").await?;
        let oid = trim_line_endings(&stdout);
        if oid.is_empty() {
            return Err(GitError::Parse {
                operation: "git rev-parse HEAD",
                message: "Git returned an empty commit object id".into(),
            });
        }
        let oid = String::from_utf8(oid.to_vec()).map_err(|_| GitError::Parse {
            operation: "git rev-parse HEAD",
            message: "Git returned a commit object id that is not UTF-8".into(),
        })?;

        Ok(CommitOutcome { oid })
    }

    async fn fetch(
        &self,
        root: &RepositoryRoot,
        remote: &str,
        branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        validate_fetch_arguments(remote, branch)?;
        let before = self.remote_tracking_refs_snapshot(root).await;
        let mut args = vec!["fetch", remote];
        if let Some(branch) = branch {
            args.push(branch);
        }
        // Exactly one Git command. There is no retry loop here or in the
        // service; a failed fetch is reported to the caller.
        let output = self
            .run_remote_command(root, RemoteOperation::Fetch, &args)
            .await?;
        let after = self.remote_tracking_refs_snapshot(root).await;
        let updated = match (before, after) {
            (Some(before), Some(after)) => before != after,
            _ => fetch_output_reports_update(&String::from_utf8_lossy(&output.stderr)),
        };
        Ok(RemoteSyncOutcome {
            operation: RemoteOperation::Fetch,
            remote: Some(remote.to_owned()),
            branch: branch.map(str::to_owned),
            updated,
            summary: summarize_git_output(&output.stdout, &output.stderr),
        })
    }

    async fn pull(
        &self,
        root: &RepositoryRoot,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        let (remote, branch) =
            validate_upstream_or_explicit_arguments(RemoteOperation::Pull, remote, branch)?;
        let before = self.head_oid_snapshot(root).await;
        let mut args = vec!["pull", "--ff-only"];
        if let (Some(remote), Some(branch)) = (remote, branch) {
            args.push(remote);
            args.push(branch);
        }
        // `--ff-only` makes a diverged branch fail (Rejected) instead of
        // creating a merge commit. No merge, rebase, or editor runs here.
        let output = self
            .run_remote_command(root, RemoteOperation::Pull, &args)
            .await?;
        let after = self.head_oid_snapshot(root).await;
        Ok(RemoteSyncOutcome {
            operation: RemoteOperation::Pull,
            remote: remote.map(str::to_owned),
            branch: branch.map(str::to_owned),
            updated: before != after,
            summary: summarize_git_output(&output.stdout, &output.stderr),
        })
    }

    async fn push(
        &self,
        root: &RepositoryRoot,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<RemoteSyncOutcome, RemoteSyncError> {
        let (remote, branch) =
            validate_upstream_or_explicit_arguments(RemoteOperation::Push, remote, branch)?;
        let before = self.remote_tracking_refs_snapshot(root).await;
        let mut args = vec!["push"];
        if let (Some(remote), Some(branch)) = (remote, branch) {
            args.push(remote);
            args.push(branch);
        }
        // No --force/--force-with-lease/--delete: a non-fast-forward update is
        // refused by Git and reported as a Rejected failure. Exactly one
        // attempt is made.
        let output = self
            .run_remote_command(root, RemoteOperation::Push, &args)
            .await?;
        let after = self.remote_tracking_refs_snapshot(root).await;
        // Fetch and push summaries (and "Everything up-to-date") are printed on
        // stderr by Git, so the fallback and summary must inspect both streams.
        let summary = summarize_git_output(&output.stdout, &output.stderr);
        let summary_lower = summary.to_ascii_lowercase();
        let updated = match (before, after) {
            (Some(before), Some(after)) if before != after => true,
            // A remote given as a URL has no local remote-tracking ref. Git's
            // success output still distinguishes a ref update from
            // "Everything up-to-date".
            _ => !summary_lower.contains("everything up-to-date") && summary.contains("->"),
        };
        Ok(RemoteSyncOutcome {
            operation: RemoteOperation::Push,
            remote: remote.map(str::to_owned),
            branch: branch.map(str::to_owned),
            updated,
            summary,
        })
    }
}

struct UnmergedStageEntry {
    stage: ConflictStage,
    oid: String,
}

/// Parse `git ls-files -u -z` records:
/// `<mode> <object-id> <stage>\t<path>\0`.
fn parse_unmerged_stage_entries(stdout: &[u8]) -> Result<Vec<UnmergedStageEntry>, String> {
    let mut entries = Vec::new();
    for record in stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let tab = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| "unmerged index entry has no path separator".to_owned())?;
        let metadata = std::str::from_utf8(&record[..tab])
            .map_err(|_| "unmerged index entry metadata is not UTF-8".to_owned())?;
        let mut fields = metadata.split(' ');
        let _mode = fields
            .next()
            .ok_or_else(|| "unmerged index entry has no mode".to_owned())?;
        let oid = fields
            .next()
            .filter(|oid| !oid.is_empty() && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| "unmerged index entry has an invalid object id".to_owned())?;
        let stage = fields
            .next()
            .ok_or_else(|| "unmerged index entry has no stage".to_owned())?
            .parse::<u8>()
            .map_err(|_| "unmerged index entry has an invalid stage".to_owned())?;
        if fields.next().is_some() {
            return Err("unmerged index entry has unexpected metadata fields".into());
        }
        let stage = ConflictStage::from_number(stage)
            .ok_or_else(|| format!("unmerged index entry has unsupported stage {stage}"))?;
        entries.push(UnmergedStageEntry {
            stage,
            oid: oid.to_owned(),
        });
    }
    Ok(entries)
}

fn remote_argument_error(operation: RemoteOperation, field: &str) -> RemoteSyncError {
    RemoteSyncError {
        operation,
        kind: RemoteFailureKind::Other,
        exit_code: None,
        message: format!("invalid remote target ({field}); no Git command was run"),
    }
}

/// Adapter-side argument check for `fetch`, which always names a remote and may
/// optionally limit the fetch to one branch.
fn validate_fetch_arguments(remote: &str, branch: Option<&str>) -> Result<(), RemoteSyncError> {
    if !is_safe_remote_argument(remote) {
        return Err(remote_argument_error(RemoteOperation::Fetch, "remote"));
    }
    if let Some(branch) = branch
        && !is_safe_remote_branch_argument(branch)
    {
        return Err(remote_argument_error(RemoteOperation::Fetch, "branch"));
    }
    Ok(())
}

/// Adapter-side argument check for pull/push: an explicit
/// `(Some(remote), Some(branch))` pair, or `(None, None)` for the configured
/// upstream. The application validates first; this keeps direct port callers
/// from injecting option-like values or half-specified targets.
fn validate_upstream_or_explicit_arguments<'a>(
    operation: RemoteOperation,
    remote: Option<&'a str>,
    branch: Option<&'a str>,
) -> Result<(Option<&'a str>, Option<&'a str>), RemoteSyncError> {
    match (remote, branch) {
        (Some(remote), Some(branch)) => {
            if !is_safe_remote_argument(remote) {
                return Err(remote_argument_error(operation, "remote"));
            }
            if !is_safe_remote_branch_argument(branch) {
                return Err(remote_argument_error(operation, "branch"));
            }
            Ok((Some(remote), Some(branch)))
        }
        (None, None) => Ok((None, None)),
        _ => Err(RemoteSyncError {
            operation,
            kind: RemoteFailureKind::Other,
            exit_code: None,
            message: "remote and branch must be provided together; no Git command was run".into(),
        }),
    }
}

/// Fallback for reporting whether a fetch updated anything when the
/// remote-tracking snapshot probe is unavailable. Git prints the ref update
/// line (on stderr) with `->`; the up-to-date explicit-branch fetch only prints
/// the `FETCH_HEAD` line, which is excluded.
fn fetch_output_reports_update(text: &str) -> bool {
    text.lines()
        .any(|line| line.contains("->") && !line.contains("FETCH_HEAD"))
}

async fn read_stdout(mut command: Command, operation: &'static str) -> Result<Vec<u8>, GitError> {
    let output = command
        .output()
        .await
        .map_err(|source| GitError::Spawn { operation, source })?;

    if !output.status.success() {
        return Err(GitError::CommandFailed {
            operation,
            exit_code: output.status.code(),
            stderr: summarize_stderr(&output.stderr),
        });
    }

    Ok(output.stdout)
}

fn is_git_override(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.get(..4))
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GIT_"))
}

fn rebase_empty_mode_arg(mode: RebaseEmptyMode) -> &'static str {
    match mode {
        RebaseEmptyMode::Drop => "--empty=drop",
        RebaseEmptyMode::Keep => "--empty=keep",
        RebaseEmptyMode::Stop => "--empty=stop",
    }
}

fn rebase_todo_line_needs_message_editor(line: &str) -> bool {
    let mut tokens = line.split_whitespace();
    match tokens.next() {
        Some("reword" | "squash") => true,
        Some("fixup") => tokens.next() == Some("-c"),
        _ => false,
    }
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn trim_line_endings(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'\r' | b'\n') {
        end -= 1;
    }
    &bytes[..end]
}

fn read_rebase_metadata(rebase_dir: &Path, name: &str) -> Option<String> {
    let bytes = std::fs::read(rebase_dir.join(name)).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn summarize_stderr(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim()
        .chars()
        .take(MAX_STDERR_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghd_domain::FileChangeKind;
    use std::fs;
    use std::process::Command as StdCommand;

    fn run_git(directory: &Path, args: &[&str]) {
        let output = StdCommand::new("git")
            .current_dir(directory)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("Git must be runnable for this test");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp directory");
        run_git(directory.path(), &["init", "-q"]);
        run_git(directory.path(), &["config", "user.name", "Test User"]);
        run_git(
            directory.path(),
            &["config", "user.email", "test@example.invalid"],
        );
        run_git(directory.path(), &["config", "core.autocrlf", "false"]);
        directory
    }

    #[tokio::test]
    async fn discovers_a_real_repository_and_reports_clean_and_dirty_status() {
        let directory = repository();
        let repo = directory.path();
        fs::write(repo.join("tracked.txt"), "one\n").expect("write tracked file");
        run_git(repo, &["add", "tracked.txt"]);
        run_git(repo, &["commit", "-q", "-m", "initial"]);

        let engine = GitCliEngine::default();
        let root = engine.discover(repo).await.expect("discover repository");
        let clean = engine.status(&root).await.expect("clean status");
        assert!(clean.files.is_empty());
        assert!(clean.branch.head.is_some());
        assert!(!clean.branch.unborn);

        fs::write(repo.join("tracked.txt"), "two\n").expect("modify tracked file");
        fs::write(repo.join("new.txt"), "new\n").expect("write untracked file");
        run_git(repo, &["add", "tracked.txt"]);

        let dirty = engine.status(&root).await.expect("dirty status");
        let tracked = dirty
            .files
            .iter()
            .find(|change| change.path.to_string_lossy() == "tracked.txt")
            .expect("tracked change");
        assert_eq!(tracked.kind, FileChangeKind::Modified);
        assert!(tracked.staged);
        assert!(!tracked.unstaged);

        let untracked = dirty
            .files
            .iter()
            .find(|change| change.path.to_string_lossy() == "new.txt")
            .expect("untracked change");
        assert_eq!(untracked.kind, FileChangeKind::Untracked);
        assert!(!untracked.staged);
        assert!(untracked.unstaged);
    }

    #[tokio::test]
    async fn reports_rename_with_original_path() {
        let directory = repository();
        let repo = directory.path();
        fs::write(repo.join("old.txt"), "content\n").expect("write file");
        run_git(repo, &["add", "old.txt"]);
        run_git(repo, &["commit", "-q", "-m", "initial"]);
        run_git(repo, &["mv", "old.txt", "new.txt"]);

        let engine = GitCliEngine::default();
        let root = engine.discover(repo).await.expect("discover repository");
        let status = engine.status(&root).await.expect("status");
        let change = status
            .files
            .iter()
            .find(|change| change.path.to_string_lossy() == "new.txt")
            .expect("renamed change");

        assert_eq!(change.kind, FileChangeKind::Renamed);
        assert_eq!(
            change.original_path.as_ref().unwrap().to_string_lossy(),
            "old.txt"
        );
    }

    #[tokio::test]
    async fn path_outside_a_repository_is_classified_as_not_a_repository() {
        let directory = tempfile::tempdir().expect("temp directory");
        let engine = GitCliEngine::default();

        let error = engine
            .discover(directory.path())
            .await
            .expect_err("plain directory is not a repository");

        assert!(matches!(error, GitError::NotARepository { .. }));
    }

    #[test]
    fn unmerged_stage_parser_reads_metadata_and_rejects_unknown_stages() {
        let parsed = parse_unmerged_stage_entries(
            b"100644 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1\ta.txt\0\
              100644 bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb 2\ta.txt\0\
              100644 cccccccccccccccccccccccccccccccccccccccc 3\ta.txt\0",
        )
        .expect("valid ls-files -u output");
        assert_eq!(
            parsed.iter().map(|entry| entry.stage).collect::<Vec<_>>(),
            vec![
                ConflictStage::Base,
                ConflictStage::Ours,
                ConflictStage::Theirs
            ]
        );
        assert_eq!(parsed[1].oid, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        assert!(
            parse_unmerged_stage_entries(
                b"100644 bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb 4\ta.txt\0"
            )
            .is_err()
        );
        assert!(parse_unmerged_stage_entries(b"not-an-entry\0").is_err());
    }
}
