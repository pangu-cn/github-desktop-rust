use std::fs;
use std::process::Command;
use std::sync::Arc;

use ghd_application::{GitEngine, RepositoryService};
use ghd_contracts::{
    ConflictStageViewKind, DiffLineKindView, FileChangeKindView, FileDiffView, RebasePauseKindView,
    RepositoryOperationView,
};
use ghd_domain::{
    DiffLineSelection, RebaseEmptyMode, RebaseTodoAction, RebaseTodoInstruction,
    RepositoryOperation,
};
use ghd_infra::GitCliEngine;

fn run_git(directory: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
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

fn git_stdout(directory: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_test_repository(repo: &std::path::Path) {
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
}

fn run_git_expect_failure(directory: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("Git must be runnable for this test");
    assert!(
        !output.status.success(),
        "git {args:?} was expected to pause on a conflict, but succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

fn run_git_with_env(
    directory: &std::path::Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> std::process::Output {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    for (name, value) in envs {
        command.env(name, value);
    }
    command
        .output()
        .expect("Git must be runnable for this test")
}

fn write_rebase_sequence_editor(repo: &std::path::Path, shell_line: &str) -> String {
    let path = repo.join(".git").join("ghd-test-sequence-editor.sh");
    fs::write(&path, format!("#!/bin/sh\n{shell_line}\n")).expect("write sequence editor script");
    format!("sh \"{}\"", path.to_string_lossy().replace('\\', "/"))
}

/// Rewrites the first todo line's `pick` action. The script avoids `sed -i` because its
/// in-place syntax differs between GNU and BSD (macOS) userlands.
fn rewrite_first_todo_action(action: &str) -> String {
    format!(
        "awk 'NR == 1 {{ sub(/^pick /, \"{action} \") }} {{ print }}' \"$1\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\""
    )
}

/// Inserts a standalone `break` after the first todo line, portably for Git Bash and macOS.
fn insert_break_after_first_todo() -> String {
    "awk 'NR == 1 { print; print \"break\"; next } { print }' \"$1\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\""
        .to_owned()
}

fn rebase_stack_fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base");
    run_git(repo, &["add", "base.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    for index in 1..=3 {
        fs::write(
            repo.join(format!("feature-{index}.txt")),
            format!("feature {index}\n"),
        )
        .expect("write feature commit file");
        run_git(repo, &["add", "-A"]);
        run_git(repo, &["commit", "-q", "-m", &format!("feature {index}")]);
    }
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main\n").expect("write main file");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);
    directory
}

fn rebase_squash_fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base");
    run_git(repo, &["add", "base.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature-1.txt"), "feature 1\n").expect("write first feature file");
    run_git(repo, &["add", "-A"]);
    run_git(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            "feature 1",
            "--author",
            "Original One <one@example.invalid>",
        ],
    );
    fs::write(repo.join("feature-2.txt"), "feature 2\n").expect("write second feature file");
    run_git(repo, &["add", "-A"]);
    run_git(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            "feature 2",
            "--author",
            "Original Two <two@example.invalid>",
        ],
    );
    fs::write(repo.join("feature-3.txt"), "feature 3\n").expect("write third feature file");
    run_git(repo, &["add", "-A"]);
    run_git(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            "feature 3",
            "--author",
            "Original Three <three@example.invalid>",
        ],
    );
    fs::write(repo.join("feature-4.txt"), "feature 4\n").expect("write fourth feature file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 4"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main\n").expect("write main file");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);
    directory
}

fn rebase_empty_mode_fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("file.txt"), "base\n").expect("write base");
    run_git(repo, &["add", "file.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("file.txt"), "upstream\n").expect("write upstream change");
    run_git(repo, &["add", "file.txt"]);
    run_git(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            "feature same change",
            "--author",
            "Original Author <original@example.invalid>",
        ],
    );
    fs::write(repo.join("later.txt"), "later\n").expect("write later commit");
    run_git(repo, &["add", "later.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature later"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("file.txt"), "upstream\n").expect("write identical upstream change");
    run_git(repo, &["add", "file.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main same change"]);
    run_git(repo, &["checkout", "-q", "feature"]);
    directory
}

fn hunk_stage_fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    let mut lines: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
    fs::write(repo.join("notes.txt"), format!("{}\n", lines.join("\n"))).expect("write base notes");
    run_git(repo, &["add", "notes.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    lines[1] = "line 2 changed".into();
    lines[17] = "line 18 changed".into();
    fs::write(repo.join("notes.txt"), format!("{}\n", lines.join("\n")))
        .expect("write two separate modifications");
    directory
}

fn hunk_batch_fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    let mut lines: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
    fs::write(repo.join("notes.txt"), format!("{}\n", lines.join("\n"))).expect("write base notes");
    run_git(repo, &["add", "notes.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    lines[1] = "line 2 changed".into();
    lines[14] = "line 15 changed".into();
    lines[27] = "line 28 changed".into();
    fs::write(repo.join("notes.txt"), format!("{}\n", lines.join("\n")))
        .expect("write three separate modifications");
    directory
}

fn selection_for_line(
    diff: &FileDiffView,
    kind: DiffLineKindView,
    content: &str,
) -> DiffLineSelection {
    for (hunk_index, hunk) in diff.hunks.iter().enumerate() {
        for (line_index, line) in hunk.lines.iter().enumerate() {
            if line.kind == kind && line.content == content {
                return DiffLineSelection {
                    hunk_index,
                    line_index,
                };
            }
        }
    }
    panic!("line {kind:?} with content {content:?} was not found in the diff");
}

fn todo_instruction(oid: &str, action: RebaseTodoAction) -> RebaseTodoInstruction {
    RebaseTodoInstruction {
        commit_oid: oid.to_owned(),
        action,
        exec_command: None,
    }
}

fn todo_exec_instruction(oid: &str, command: &str) -> RebaseTodoInstruction {
    RebaseTodoInstruction {
        commit_oid: oid.to_owned(),
        action: RebaseTodoAction::PickAndExec,
        exec_command: Some(command.to_owned()),
    }
}

#[tokio::test]
async fn repository_service_reads_status_through_the_real_cli_adapter() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);

    fs::write(repo.join("tracked.txt"), "one\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);
    fs::write(repo.join("tracked.txt"), "two\n").expect("modify tracked file");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let view = service
        .open_repository(repo)
        .await
        .expect("open via real service");

    assert!(!view.repository_id.is_empty());
    assert!(view.branch.head.is_some());
    assert_eq!(view.revision, 1);
    assert_eq!(view.files.len(), 1);
    assert_eq!(view.files[0].path, "tracked.txt");
    assert_eq!(view.files[0].kind, FileChangeKindView::Modified);
    assert!(!view.files[0].staged);
    assert!(view.files[0].unstaged);

    fs::write(repo.join("tracked.txt"), "three\n").expect("modify tracked file again");
    let refreshed = service
        .get_repository_view(&view.repository_id)
        .await
        .expect("refresh view");

    assert_eq!(refreshed.repository_id, view.repository_id);
    assert_eq!(refreshed.revision, 2);
    assert_eq!(refreshed.files[0].path, "tracked.txt");
}

#[tokio::test]
async fn repository_service_reads_branches_history_and_staged_and_unstaged_diffs() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);

    fs::write(repo.join("tracked.txt"), "one\ntwo\nthree\n").expect("write first version");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    fs::write(repo.join("tracked.txt"), "one\nTWO\nthree\nfour\n").expect("write second version");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "second", "-m", "Second body"]);
    run_git(repo, &["branch", "feature"]);
    fs::write(repo.join("tracked.txt"), "one\nTWO\nthree\nfour\nfive\n")
        .expect("write working tree version");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let view = service
        .open_repository(repo)
        .await
        .expect("open repository");

    let branches = service
        .list_branches(&view.repository_id)
        .await
        .expect("list branches");
    assert!(branches.iter().any(|branch| branch.name == "feature"));
    assert!(branches.iter().any(|branch| branch.is_head));

    let history = service
        .get_history(&view.repository_id, None, Some(10))
        .await
        .expect("read history");
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].subject, "second");
    assert_eq!(history[0].body.trim(), "Second body");
    assert_eq!(history[0].parent_oids, vec![history[1].oid.clone()]);

    let limited = service
        .get_history(&view.repository_id, Some("refs/heads/feature"), Some(1))
        .await
        .expect("limited history");
    assert_eq!(limited.len(), 1);

    let unstaged = service
        .get_file_diff(&view.repository_id, "tracked.txt", None, false)
        .await
        .expect("unstaged diff");
    assert!(!unstaged.is_binary);
    assert!(!unstaged.staged);
    assert_eq!(unstaged.added_lines, 1);
    assert_eq!(unstaged.removed_lines, 0);
    assert!(
        unstaged.hunks[0]
            .lines
            .iter()
            .any(|line| { line.kind == DiffLineKindView::Addition && line.content == "five" })
    );

    run_git(repo, &["add", "tracked.txt"]);
    let staged = service
        .get_file_diff(&view.repository_id, "tracked.txt", None, true)
        .await
        .expect("staged diff");
    assert!(staged.staged);
    assert_eq!(staged.added_lines, 1);
    assert!(
        staged.hunks[0]
            .lines
            .iter()
            .any(|line| { line.kind == DiffLineKindView::Addition && line.content == "five" })
    );
}

#[tokio::test]
async fn stages_commits_and_amends_with_revision_checks_and_no_stale_replay() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);

    fs::write(repo.join("a.txt"), "one\n").expect("write a.txt");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    fs::write(repo.join("a.txt"), "two\n").expect("modify a.txt");
    fs::write(repo.join("b.txt"), "new file\n").expect("write b.txt");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    assert_eq!(opened.revision, 1);
    assert!(opened.files.iter().all(|file| !file.staged));

    let staged_a = service
        .stage_file(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("stage a.txt");
    assert_eq!(staged_a.revision, 2);
    assert!(
        staged_a
            .files
            .iter()
            .find(|file| file.path == "a.txt")
            .expect("a.txt change")
            .staged
    );

    let staged_b = service
        .stage_file(&staged_a.repository_id, staged_a.revision, "b.txt")
        .await
        .expect("stage b.txt");
    assert_eq!(staged_b.revision, 3);
    let b_change = staged_b
        .files
        .iter()
        .find(|file| file.path == "b.txt")
        .expect("b.txt change");
    assert_eq!(b_change.kind, FileChangeKindView::Added);
    assert!(b_change.staged);

    let stale = service
        .commit_changes(
            &staged_b.repository_id,
            opened.revision,
            "must not be committed",
            false,
        )
        .await
        .expect_err("an old revision must not commit");
    assert_eq!(stale.code(), "stale_state");
    assert_eq!(git_stdout(repo, &["log", "-1", "--format=%s"]), "initial");

    let committed = service
        .commit_changes(
            &staged_b.repository_id,
            staged_b.revision,
            "Add b and update a",
            false,
        )
        .await
        .expect("commit staged changes");
    assert_eq!(committed.commit_oid.len(), 40);
    assert_eq!(committed.repository.revision, 4);
    assert!(committed.repository.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "Add b and update a"
    );

    let nothing = service
        .commit_changes(
            &committed.repository.repository_id,
            committed.repository.revision,
            "nothing to commit",
            false,
        )
        .await
        .expect_err("no staged changes must be rejected");
    assert_eq!(nothing.code(), "nothing_to_commit");

    let amended = service
        .commit_changes(
            &committed.repository.repository_id,
            committed.repository.revision,
            "Amended message",
            true,
        )
        .await
        .expect("amend the last commit");
    assert_ne!(amended.commit_oid, committed.commit_oid);
    assert_eq!(amended.repository.revision, 5);
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "Amended message"
    );
}

#[tokio::test]
async fn unstage_before_the_first_commit_preserves_the_untracked_file() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("first.txt"), "first file\n").expect("write first.txt");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    assert!(opened.branch.unborn);
    assert_eq!(opened.revision, 1);

    let staged = service
        .stage_file(&opened.repository_id, opened.revision, "first.txt")
        .await
        .expect("stage first.txt");
    assert_eq!(staged.revision, 2);
    assert!(staged.files[0].staged);

    let unstaged = service
        .unstage_file(&opened.repository_id, staged.revision, "first.txt")
        .await
        .expect("unstage first.txt");
    assert_eq!(unstaged.revision, 3);
    assert_eq!(unstaged.files[0].path, "first.txt");
    assert!(!unstaged.files[0].staged);
    assert!(unstaged.files[0].unstaged);
    assert_eq!(
        fs::read_to_string(repo.join("first.txt")).expect("read file"),
        "first file\n"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "--all"]), "0");
}

#[tokio::test]
async fn external_worktree_drift_invalidates_a_write_even_when_revision_matches() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("a.txt"), "one\n").expect("write a.txt");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);
    fs::write(repo.join("a.txt"), "two\n").expect("modify a.txt");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");

    // An external tool changes the worktree without going through the service.
    fs::write(repo.join("external.txt"), "external\n").expect("write external file");
    let error = service
        .stage_file(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect_err("drift must invalidate the write");
    assert_eq!(error.code(), "stale_state");

    let refreshed = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after drift");
    assert!(
        refreshed
            .files
            .iter()
            .any(|file| file.path == "external.txt")
    );
}

#[tokio::test]
async fn linked_worktrees_share_the_repository_write_key() {
    let base = tempfile::tempdir().expect("temp directory");
    let repo = base.path().join("repo");
    fs::create_dir(&repo).expect("create repository directory");
    run_git(&repo, &["init", "-q"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("tracked.txt"), "initial\n").expect("write file");
    run_git(&repo, &["add", "tracked.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "initial"]);

    let linked = base.path().join("linked");
    let linked_arg = linked.to_string_lossy().into_owned();
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "linked-branch", &linked_arg],
    );

    let engine = GitCliEngine::default();
    let main_root = engine
        .discover(&repo)
        .await
        .expect("discover main worktree");
    let linked_root = engine
        .discover(&linked)
        .await
        .expect("discover linked worktree");

    assert_eq!(
        engine.repository_key(&main_root).await.expect("main key"),
        engine
            .repository_key(&linked_root)
            .await
            .expect("linked key")
    );
}

#[tokio::test]
async fn discarding_unstaged_changes_restores_the_index_and_preserves_staged_content() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join("tracked.txt"), "base\n").expect("write base file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    fs::write(repo.join("tracked.txt"), "staged\n").expect("write staged content");
    run_git(repo, &["add", "tracked.txt"]);
    fs::write(repo.join("tracked.txt"), "worktree\n").expect("write unstaged content");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    let change = opened
        .files
        .iter()
        .find(|file| file.path == "tracked.txt")
        .expect("tracked change");
    assert!(change.staged && change.unstaged);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let discarded = service
        .discard_unstaged_file(&opened.repository_id, opened.revision, "tracked.txt")
        .await
        .expect("discard unstaged changes");
    assert!(discarded.revision > opened.revision);
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).expect("read restored file"),
        "staged\n"
    );
    assert_eq!(git_stdout(repo, &["show", ":tracked.txt"]), "staged");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    let change = discarded
        .files
        .iter()
        .find(|file| file.path == "tracked.txt")
        .expect("staged change remains visible");
    assert!(change.staged);
    assert!(!change.unstaged);

    let error = service
        .discard_unstaged_file(&discarded.repository_id, discarded.revision, "tracked.txt")
        .await
        .expect_err("there is no unstaged content left to discard");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn discarding_an_untracked_file_keeps_ignored_and_tracked_files() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join(".gitignore"), "ignored.tmp\n").expect("write gitignore");
    fs::write(repo.join("tracked.txt"), "tracked\n").expect("write tracked file");
    run_git(repo, &["add", ".gitignore", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);
    fs::write(repo.join("scratch.txt"), "temporary\n").expect("write untracked file");
    fs::write(repo.join("ignored.tmp"), "keep me\n").expect("write ignored file");

    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    assert!(opened.files.iter().any(|file| file.path == "scratch.txt"));
    assert!(
        !opened.files.iter().any(|file| file.path == "ignored.tmp"),
        "ignored files must not appear in status"
    );

    let discarded = service
        .discard_unstaged_file(&opened.repository_id, opened.revision, "scratch.txt")
        .await
        .expect("discard untracked file");
    assert!(!repo.join("scratch.txt").exists());
    assert!(repo.join("ignored.tmp").exists());
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).expect("read tracked file"),
        "tracked\n"
    );
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert!(discarded.files.is_empty());
}

#[tokio::test]
async fn stale_discard_does_not_remove_the_untracked_file() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("tracked.txt"), "tracked\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    fs::write(repo.join("scratch.txt"), "do not delete\n").expect("write external untracked file");

    let error = service
        .discard_unstaged_file(&opened.repository_id, opened.revision, "scratch.txt")
        .await
        .expect_err("status drift must invalidate a destructive write");
    assert_eq!(error.code(), "stale_state");
    assert!(repo.join("scratch.txt").exists());

    let refreshed = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after stale discard");
    assert!(
        refreshed
            .files
            .iter()
            .any(|file| file.path == "scratch.txt" && file.unstaged && !file.staged)
    );
}

#[tokio::test]
async fn local_branch_create_switch_and_delete_round_trip() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("tracked.txt"), "initial\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    assert_eq!(opened.branch.head.as_deref(), Some("main"));

    let created = service
        .create_branch(&opened.repository_id, opened.revision, "feature/round-trip")
        .await
        .expect("create branch");
    assert_eq!(created.branch.head.as_deref(), Some("feature/round-trip"));
    assert!(created.revision > opened.revision);
    assert_eq!(
        git_stdout(repo, &["branch", "--show-current"]),
        "feature/round-trip"
    );
    let branches = service
        .list_branches(&opened.repository_id)
        .await
        .expect("list branches after create");
    assert!(
        branches.iter().any(|branch| {
            branch.full_name == "refs/heads/feature/round-trip" && branch.is_head
        })
    );
    assert!(
        branches
            .iter()
            .any(|branch| { branch.full_name == "refs/heads/main" && !branch.is_head })
    );

    let switched = service
        .switch_branch(&opened.repository_id, created.revision, "refs/heads/main")
        .await
        .expect("switch to main");
    assert_eq!(switched.branch.head.as_deref(), Some("main"));
    assert!(switched.revision > created.revision);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");

    let deleted = service
        .delete_branch(
            &opened.repository_id,
            switched.revision,
            "refs/heads/feature/round-trip",
        )
        .await
        .expect("delete merged branch");
    assert_eq!(deleted.branch.head.as_deref(), Some("main"));
    assert!(deleted.revision > switched.revision);
    let branches = service
        .list_branches(&opened.repository_id)
        .await
        .expect("list branches after delete");
    assert!(
        !branches
            .iter()
            .any(|branch| { branch.full_name == "refs/heads/feature/round-trip" })
    );
    assert_eq!(
        git_stdout(repo, &["branch", "--list", "feature/round-trip"]),
        ""
    );
}

#[tokio::test]
async fn deleting_an_unmerged_branch_is_refused_without_force_deleting() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("tracked.txt"), "initial\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    let created = service
        .create_branch(&opened.repository_id, opened.revision, "feature/unmerged")
        .await
        .expect("create feature branch");
    fs::write(repo.join("only-feature.txt"), "feature work\n").expect("write feature file");
    run_git(repo, &["add", "only-feature.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature work"]);
    let refreshed = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after external feature commit");
    assert_eq!(refreshed.branch.head.as_deref(), Some("feature/unmerged"));
    let feature_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature/unmerged"]);
    let main_view = service
        .switch_branch(&opened.repository_id, refreshed.revision, "refs/heads/main")
        .await
        .expect("switch to main");

    let error = service
        .delete_branch(
            &opened.repository_id,
            main_view.revision,
            "refs/heads/feature/unmerged",
        )
        .await
        .expect_err("safe delete must refuse an unmerged branch");
    assert_eq!(error.code(), "git_command_failed");
    assert_eq!(
        git_stdout(
            repo,
            &["rev-parse", "--verify", "refs/heads/feature/unmerged"]
        ),
        feature_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    assert_eq!(created.branch.head.as_deref(), Some("feature/unmerged"));

    let error = service
        .delete_branch(&opened.repository_id, main_view.revision, "refs/heads/main")
        .await
        .expect_err("the current branch must not be deleted");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn branch_writes_reject_invalid_names_current_branch_and_remote_refs() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    fs::write(repo.join("tracked.txt"), "initial\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    for invalid in [
        "",
        "-danger",
        "has space",
        "a..b",
        "a.lock",
        "/leading",
        "trailing/",
        "a//b",
        "a@{b",
        "@",
        ".hidden/branch",
    ] {
        let error = service
            .create_branch(&opened.repository_id, opened.revision, invalid)
            .await
            .expect_err("invalid branch name must be rejected");
        assert_eq!(error.code(), "invalid_input", "branch name {invalid:?}");
    }
    let error = service
        .create_branch(&opened.repository_id, opened.revision, "main")
        .await
        .expect_err("duplicate branch must be rejected");
    assert_eq!(error.code(), "invalid_input");

    let error = service
        .switch_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("current branch must not be checked out again");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .switch_branch(
            &opened.repository_id,
            opened.revision,
            "refs/remotes/origin/main",
        )
        .await
        .expect_err("remote branch checkout is not supported");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .delete_branch(
            &opened.repository_id,
            opened.revision,
            "refs/remotes/origin/main",
        )
        .await
        .expect_err("remote branch deletion is not supported");
    assert_eq!(error.code(), "invalid_input");

    let branches = service
        .list_branches(&opened.repository_id)
        .await
        .expect("branch list remains readable");
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].name, "main");
    let created = service
        .create_branch(
            &opened.repository_id,
            opened.revision,
            "feature/after-validation",
        )
        .await
        .expect("the old revision must remain valid after validation-only rejections");
    assert_eq!(
        created.branch.head.as_deref(),
        Some("feature/after-validation")
    );
}

#[tokio::test]
async fn branch_creation_is_rejected_before_the_first_commit() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open unborn repository");
    assert!(opened.branch.unborn);
    let error = service
        .create_branch(&opened.repository_id, opened.revision, "first-feature")
        .await
        .expect_err("branch creation before first commit is intentionally rejected");
    assert_eq!(error.code(), "invalid_input");
    assert!(
        service
            .list_branches(&opened.repository_id)
            .await
            .expect("unborn branch list")
            .is_empty()
    );
}

#[tokio::test]
async fn merging_a_branch_fast_forwards_and_clears_operation_state() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join("tracked.txt"), "base\n").expect("write base file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    let feature = service
        .create_branch(
            &opened.repository_id,
            opened.revision,
            "feature/fast-forward",
        )
        .await
        .expect("create feature branch");
    fs::write(repo.join("feature.txt"), "feature work\n").expect("write feature file");
    run_git(repo, &["add", "feature.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature work"]);
    let feature_view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh feature branch");
    let feature_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature/fast-forward"]);
    let main_view = service
        .switch_branch(
            &opened.repository_id,
            feature_view.revision,
            "refs/heads/main",
        )
        .await
        .expect("switch back to main");
    assert_eq!(main_view.operation, None);

    let merged = service
        .merge_branch(
            &opened.repository_id,
            main_view.revision,
            "refs/heads/feature/fast-forward",
        )
        .await
        .expect("fast-forward merge");
    assert_eq!(merged.branch.head.as_deref(), Some("main"));
    assert_eq!(merged.operation, None);
    assert!(merged.files.is_empty());
    assert!(merged.revision > main_view.revision);
    assert!(repo.join("feature.txt").exists());
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), feature_oid);
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(feature.branch.head.as_deref(), Some("feature/fast-forward"));
}

#[tokio::test]
async fn merge_conflict_is_visible_and_can_be_resolved_marked_and_continued() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write conflict file");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    service
        .create_branch(&opened.repository_id, opened.revision, "feature/conflict")
        .await
        .expect("create feature branch");
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let feature_view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh feature branch");
    service
        .switch_branch(
            &opened.repository_id,
            feature_view.revision,
            "refs/heads/main",
        )
        .await
        .expect("switch back to main");
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh main branch");
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let error = service
        .merge_branch(
            &opened.repository_id,
            main_view.revision,
            "refs/heads/feature/conflict",
        )
        .await
        .expect_err("conflicting merge must not report success");
    assert_eq!(error.code(), "git_command_failed");

    let conflicted = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh conflict state");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    assert!(
        conflicted
            .files
            .iter()
            .any(|file| { file.path == "conflict.txt" && file.conflicted })
    );
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);

    let error = service
        .cherry_pick_commit(&opened.repository_id, conflicted.revision, &main_oid, false)
        .await
        .expect_err("cherry-pick must not start while a merge is paused");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .rebase_branch(
            &opened.repository_id,
            conflicted.revision,
            "refs/heads/feature/conflict",
        )
        .await
        .expect_err("rebase must not start while a merge is paused");
    assert_eq!(error.code(), "invalid_input");

    let details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read the three conflict stages");
    assert_eq!(details.path, "conflict.txt");
    assert_eq!(
        details
            .stages
            .iter()
            .map(|stage| stage.stage)
            .collect::<Vec<_>>(),
        vec![
            ConflictStageViewKind::Base,
            ConflictStageViewKind::Ours,
            ConflictStageViewKind::Theirs
        ]
    );
    assert_eq!(details.stages[0].text.as_deref(), Some("base\n"));
    assert_eq!(details.stages[1].text.as_deref(), Some("main\n"));
    assert_eq!(details.stages[2].text.as_deref(), Some("feature\n"));
    assert!(details.stages.iter().all(|stage| !stage.is_binary));
    assert!(details.worktree_present);
    assert!(
        details.worktree_has_conflict_markers,
        "the Git worktree file still contains conflict markers"
    );
    assert!(!details.combined_diff.is_binary);
    assert!(!details.combined_diff.unmerged_path);
    assert_eq!(details.combined_diff.hunks.len(), 1);
    assert_eq!(
        details.combined_diff.hunks[0].header,
        "@@@ -1,1 -1,1 +1,5 @@@"
    );
    let combined_lines = &details.combined_diff.hunks[0].lines;
    assert_eq!(combined_lines.len(), 5);
    for (prefix, content) in [
        ("++", "<<<<<<< HEAD"),
        (" +", "main"),
        ("++", "======="),
        ("+ ", "feature"),
        ("++", ">>>>>>> feature/conflict"),
    ] {
        assert!(
            combined_lines
                .iter()
                .any(|line| line.prefix == prefix && line.content == content),
            "combined diff must preserve prefix {prefix:?} and content {content:?}"
        );
    }

    let error = service
        .continue_merge(&opened.repository_id, conflicted.revision)
        .await
        .expect_err("continue must refuse while conflicts remain");
    assert_eq!(error.code(), "conflicted_changes");

    fs::write(repo.join("conflict.txt"), "resolved\n").expect("write resolution");
    let edited = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read stages after editing the worktree");
    assert!(!edited.worktree_has_conflict_markers);
    assert_eq!(edited.stages, details.stages);
    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, conflicted.revision, "conflict.txt")
        .await
        .expect("stage the resolution");
    assert_eq!(resolved.operation, Some(RepositoryOperationView::Merge));
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    assert!(
        resolved
            .files
            .iter()
            .any(|file| { file.path == "conflict.txt" && file.staged })
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        main_oid,
        "marking resolved must not commit the merge"
    );
    let error = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect_err("a resolved path no longer has conflict stages to inspect");
    assert_eq!(error.code(), "invalid_input");

    let blocked = service
        .create_branch(
            &opened.repository_id,
            resolved.revision,
            "blocked-while-merging",
        )
        .await
        .expect_err("branch writes must be blocked during a merge");
    assert_eq!(blocked.code(), "invalid_input");

    let merged = service
        .continue_merge(&opened.repository_id, resolved.revision)
        .await
        .expect("resolve and continue the merge");
    assert_eq!(merged.operation, None);
    assert!(merged.files.is_empty());
    assert!(merged.revision > resolved.revision);
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read merged file"),
        "resolved\n"
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    let parents = git_stdout(repo, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "continue must create a merge commit with two parents"
    );
}

#[tokio::test]
async fn aborting_a_conflicted_merge_restores_the_pre_merge_state() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write conflict file");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository");
    service
        .create_branch(&opened.repository_id, opened.revision, "feature/abort")
        .await
        .expect("create feature branch");
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let feature_view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh feature branch");
    service
        .switch_branch(
            &opened.repository_id,
            feature_view.revision,
            "refs/heads/main",
        )
        .await
        .expect("switch back to main");
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh main branch");
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let error = service
        .merge_branch(
            &opened.repository_id,
            main_view.revision,
            "refs/heads/feature/abort",
        )
        .await
        .expect_err("conflicting merge must pause");
    assert_eq!(error.code(), "git_command_failed");
    let conflicted = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh conflict state");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));

    let aborted = service
        .abort_merge(&opened.repository_id, conflicted.revision)
        .await
        .expect("abort merge");
    assert_eq!(aborted.operation, None);
    assert!(aborted.files.is_empty());
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read restored file"),
        "main\n"
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    let merge_head = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--quiet", "MERGE_HEAD"])
        .output()
        .expect("probe MERGE_HEAD");
    assert!(!merge_head.status.success());
}

#[tokio::test]
async fn operation_state_detects_git_marker_files() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    run_git(repo, &["init", "-q", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Test User"]);
    run_git(repo, &["config", "user.email", "test@example.invalid"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join("tracked.txt"), "base\n").expect("write tracked file");
    run_git(repo, &["add", "tracked.txt"]);
    run_git(repo, &["commit", "-q", "-m", "initial"]);

    let git_dir = std::path::PathBuf::from(git_stdout(repo, &["rev-parse", "--absolute-git-dir"]));
    let engine = GitCliEngine::default();
    let root = engine.discover(repo).await.expect("discover repository");
    assert_eq!(engine.operation_state(&root).await.expect("state"), None);

    fs::create_dir(git_dir.join("rebase-merge")).expect("create rebase marker directory");
    assert_eq!(
        engine.operation_state(&root).await.expect("rebase state"),
        Some(RepositoryOperation::Rebase)
    );
    fs::remove_dir(git_dir.join("rebase-merge")).expect("remove rebase marker directory");

    for (marker, expected) in [
        ("MERGE_HEAD", RepositoryOperation::Merge),
        ("CHERRY_PICK_HEAD", RepositoryOperation::CherryPick),
        ("REVERT_HEAD", RepositoryOperation::Revert),
    ] {
        fs::write(
            git_dir.join(marker),
            "1111111111111111111111111111111111111111\n",
        )
        .expect("write operation marker");
        assert_eq!(
            engine
                .operation_state(&root)
                .await
                .expect("operation state"),
            Some(expected)
        );
        fs::remove_file(git_dir.join(marker)).expect("remove operation marker");
    }
    assert_eq!(engine.operation_state(&root).await.expect("state"), None);
}

#[tokio::test]
async fn rebasing_a_conflicting_sequence_advances_once_per_continue() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "feature one\n").expect("write first feature change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature one"]);
    fs::write(repo.join("a.txt"), "feature two\n").expect("write second feature change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature two"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    let original_feature_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository before the rebase");
    assert_eq!(opened.operation, None);
    let error = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("the first replayed feature commit conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let opened = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused rebase");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
    let pause = opened
        .rebase_pause
        .as_ref()
        .expect("conflicted rebase pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::Conflict);
    assert_eq!(pause.subject.as_deref(), Some("feature one"));
    assert!(pause.commit_oid.is_some());
    let error = service
        .keep_empty_rebase_commit(&opened.repository_id, opened.revision)
        .await
        .expect_err("an empty-commit keep must be rejected at a conflict pause");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .reword_paused_commit(&opened.repository_id, opened.revision, "not a reword pause")
        .await
        .expect_err("applying a reword message must be rejected at a conflict pause");
    assert_eq!(error.code(), "invalid_input");
    assert!(
        opened
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );

    let error = service
        .continue_merge(&opened.repository_id, opened.revision)
        .await
        .expect_err("merge-only continuation must not advance a rebase");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("continue must refuse while conflicts remain");
    assert_eq!(error.code(), "conflicted_changes");

    fs::write(repo.join("a.txt"), "resolved first\n").expect("write first resolution");
    let first_resolved = service
        .mark_conflict_resolved(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("mark the first conflict resolved");
    assert_eq!(
        first_resolved.operation,
        Some(RepositoryOperationView::Rebase)
    );
    assert_eq!(
        first_resolved.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Other),
        "a resolved conflict with staged changes is waiting for Continue, not a conflict or empty stop"
    );
    assert!(first_resolved.files.iter().all(|file| !file.conflicted));
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        main_oid,
        "marking a file resolved must not advance or commit the rebase"
    );
    let error = service
        .commit_changes(
            &opened.repository_id,
            first_resolved.revision,
            "must not bypass rebase",
            false,
        )
        .await
        .expect_err("the regular commit path must be closed during a rebase");
    assert_eq!(error.code(), "invalid_input");

    let error = service
        .continue_operation(&opened.repository_id, first_resolved.revision)
        .await
        .expect_err("the second staged feature commit conflicts too");
    assert_eq!(error.code(), "git_command_failed");
    let second_conflict = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after the next rebase conflict");
    assert_eq!(
        second_conflict.operation,
        Some(RepositoryOperationView::Rebase)
    );
    assert_eq!(
        second_conflict
            .rebase_pause
            .as_ref()
            .map(|pause| pause.kind),
        Some(RebasePauseKindView::Conflict)
    );
    assert!(
        second_conflict
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );
    assert!(second_conflict.revision > first_resolved.revision);
    let error = service
        .abort_merge(&opened.repository_id, second_conflict.revision)
        .await
        .expect_err("merge-only abort must not abort a rebase");
    assert_eq!(error.code(), "invalid_input");

    fs::write(repo.join("a.txt"), "resolved second\n").expect("write second resolution");
    let second_resolved = service
        .mark_conflict_resolved(&opened.repository_id, second_conflict.revision, "a.txt")
        .await
        .expect("mark the second conflict resolved");
    let completed = service
        .continue_operation(&opened.repository_id, second_resolved.revision)
        .await
        .expect("finish the rebase after resolving both conflicts");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert!(completed.files.is_empty());
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.revision > second_resolved.revision);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read rebased file"),
        "resolved second\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~2"]),
        main_oid,
        "the rebased stack must sit on the current main commit"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "feature two"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s", "HEAD~1"]),
        "feature one"
    );
    assert_ne!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        original_feature_oid,
        "rebase must rewrite the feature branch"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
}

#[tokio::test]
async fn aborting_a_conflicted_rebase_restores_the_original_branch() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "feature one\n").expect("write first feature change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature one"]);
    fs::write(repo.join("a.txt"), "feature two\n").expect("write second feature change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature two"]);
    let original_feature_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "feature"]);
    run_git_expect_failure(repo, &["rebase", "main"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository paused in rebase");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
    fs::write(repo.join("a.txt"), "resolved first\n").expect("write first resolution");
    let first_resolved = service
        .mark_conflict_resolved(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("mark the first rebase conflict resolved");
    let error = service
        .continue_operation(&opened.repository_id, first_resolved.revision)
        .await
        .expect_err("the second rebase commit conflicts too");
    assert_eq!(error.code(), "git_command_failed");
    let second_conflict = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after the next rebase conflict");
    assert_eq!(
        second_conflict.operation,
        Some(RepositoryOperationView::Rebase)
    );
    assert!(
        git_stdout(repo, &["rev-parse", "HEAD"]) != original_feature_oid,
        "the first resolved commit has already been rewritten"
    );
    let aborted = service
        .abort_operation(&opened.repository_id, second_conflict.revision)
        .await
        .expect("abort the partially advanced rebase");

    assert_eq!(aborted.operation, None);
    assert!(aborted.files.is_empty());
    assert_eq!(aborted.branch.head.as_deref(), Some("feature"));
    assert!(!aborted.branch.detached);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        original_feature_oid
    );
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read restored feature content"),
        "feature two\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
}

#[tokio::test]
async fn cherry_picking_a_conflicting_sequence_advances_once_per_continue() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "picked one\n").expect("write first picked change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked one"]);
    let first_pick = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("a.txt"), "picked two\n").expect("write second picked change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked two"]);
    let feature_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git_expect_failure(
        repo,
        &["cherry-pick", first_pick.as_str(), feature_oid.as_str()],
    );

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository paused in cherry-pick");
    assert_eq!(opened.operation, Some(RepositoryOperationView::CherryPick));
    assert!(
        opened
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );
    let error = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("continue must refuse while conflicts remain");
    assert_eq!(error.code(), "conflicted_changes");

    fs::write(repo.join("a.txt"), "resolved first\n").expect("write first resolution");
    let first_resolved = service
        .mark_conflict_resolved(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("mark the first cherry-pick conflict resolved");
    assert_eq!(
        first_resolved.operation,
        Some(RepositoryOperationView::CherryPick)
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        main_oid,
        "marking a cherry-pick conflict resolved must not commit it"
    );

    let error = service
        .continue_operation(&opened.repository_id, first_resolved.revision)
        .await
        .expect_err("the second picked commit conflicts too");
    assert_eq!(error.code(), "git_command_failed");
    let second_conflict = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after the next cherry-pick conflict");
    assert_eq!(
        second_conflict.operation,
        Some(RepositoryOperationView::CherryPick)
    );
    assert!(
        second_conflict
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );
    assert!(second_conflict.revision > first_resolved.revision);

    fs::write(repo.join("a.txt"), "resolved second\n").expect("write second resolution");
    let second_resolved = service
        .mark_conflict_resolved(&opened.repository_id, second_conflict.revision, "a.txt")
        .await
        .expect("mark the second cherry-pick conflict resolved");
    let completed = service
        .continue_operation(&opened.repository_id, second_resolved.revision)
        .await
        .expect("finish the cherry-pick sequence");
    assert_eq!(completed.operation, None);
    assert!(completed.files.is_empty());
    assert_eq!(completed.branch.head.as_deref(), Some("main"));
    assert!(completed.revision > second_resolved.revision);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read cherry-picked file"),
        "resolved second\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~2"]),
        main_oid,
        "both picked commits must be applied on top of main"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "picked two"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s", "HEAD~1"]),
        "picked one"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        feature_oid,
        "cherry-pick must not move the source branch"
    );
}

#[tokio::test]
async fn aborting_a_conflicted_cherry_pick_restores_the_pre_operation_state() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "picked one\n").expect("write first picked change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked one"]);
    let first_pick = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("a.txt"), "picked two\n").expect("write second picked change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked two"]);
    let source_feature_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git_expect_failure(
        repo,
        &[
            "cherry-pick",
            first_pick.as_str(),
            source_feature_oid.as_str(),
        ],
    );

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository paused in cherry-pick");
    assert_eq!(opened.operation, Some(RepositoryOperationView::CherryPick));
    fs::write(repo.join("a.txt"), "resolved first\n").expect("write first resolution");
    let first_resolved = service
        .mark_conflict_resolved(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("mark the first cherry-pick conflict resolved");
    let error = service
        .continue_operation(&opened.repository_id, first_resolved.revision)
        .await
        .expect_err("the second picked commit conflicts too");
    assert_eq!(error.code(), "git_command_failed");
    let second_conflict = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after the next cherry-pick conflict");
    assert_eq!(
        second_conflict.operation,
        Some(RepositoryOperationView::CherryPick)
    );
    assert!(
        git_stdout(repo, &["rev-parse", "HEAD"]) != main_oid,
        "the first picked commit has already been committed"
    );
    let aborted = service
        .abort_operation(&opened.repository_id, second_conflict.revision)
        .await
        .expect("abort the partially advanced cherry-pick");

    assert_eq!(aborted.operation, None);
    assert!(aborted.files.is_empty());
    assert_eq!(aborted.branch.head.as_deref(), Some("main"));
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read restored main content"),
        "main change\n"
    );
    let error = service
        .continue_operation(&opened.repository_id, aborted.revision)
        .await
        .expect_err("there is nothing to continue after an abort");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn reverting_a_conflicting_commit_can_be_resolved_and_continued() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("a.txt"), "change\n").expect("write change to revert");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "to revert"]);
    let revert_target = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("a.txt"), "later\n").expect("write later change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "later"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository before the revert");
    assert_eq!(opened.operation, None);
    let error = service
        .revert_commit(&opened.repository_id, opened.revision, &revert_target)
        .await
        .expect_err("the revert conflicts with the later change");
    assert_eq!(error.code(), "git_command_failed");
    let opened = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused revert");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Revert));
    assert!(
        opened
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );
    let error = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("continue must refuse while revert conflicts remain");
    assert_eq!(error.code(), "conflicted_changes");

    fs::write(repo.join("a.txt"), "resolved revert\n").expect("write revert resolution");
    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, opened.revision, "a.txt")
        .await
        .expect("mark the revert conflict resolved");
    assert_eq!(resolved.operation, Some(RepositoryOperationView::Revert));
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        head_before,
        "marking the revert conflict resolved must not create the revert commit"
    );

    let completed = service
        .continue_operation(&opened.repository_id, resolved.revision)
        .await
        .expect("finish the revert");
    assert_eq!(completed.operation, None);
    assert!(completed.files.is_empty());
    assert_eq!(completed.branch.head.as_deref(), Some("main"));
    assert!(completed.revision > resolved.revision);
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read reverted file"),
        "resolved revert\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD^"]),
        head_before,
        "the revert commit must be on top of the previous main tip"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "Revert \"to revert\""
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
}

#[tokio::test]
async fn aborting_a_conflicted_revert_restores_the_pre_operation_state() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("a.txt"), "change\n").expect("write change to revert");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "to revert"]);
    let revert_target = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("a.txt"), "later\n").expect("write later change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "later"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git_expect_failure(repo, &["revert", "--no-edit", revert_target.as_str()]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository paused in revert");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Revert));
    let aborted = service
        .abort_operation(&opened.repository_id, opened.revision)
        .await
        .expect("abort the conflicted revert");

    assert_eq!(aborted.operation, None);
    assert!(aborted.files.is_empty());
    assert_eq!(aborted.branch.head.as_deref(), Some("main"));
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "main");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read restored content"),
        "later\n"
    );
}

#[tokio::test]
async fn conflict_details_cover_add_add_modify_delete_and_binary_stages() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("anchor.txt"), "anchor\n").expect("write anchor");
    fs::write(repo.join("same.txt"), "base\n").expect("write base same file");
    fs::write(repo.join("delete-me.txt"), "base\n").expect("write base mod/delete file");
    fs::write(repo.join("bin.dat"), b"\0base\xff").expect("write base binary file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);

    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("same.txt"), "feature same\n").expect("write feature same file");
    fs::write(repo.join("delete-me.txt"), "feature modified\n")
        .expect("write feature modification");
    fs::write(repo.join("added.txt"), "feature added\n").expect("write feature added file");
    fs::write(repo.join("bin.dat"), b"\0feature\xff").expect("write feature binary");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature side"]);

    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("same.txt"), "main same\n").expect("write main same file");
    fs::remove_file(repo.join("delete-me.txt")).expect("delete file on main");
    fs::write(repo.join("added.txt"), "main added\n").expect("write main added file");
    fs::write(repo.join("bin.dat"), b"\0main\xff").expect("write main binary");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "main side"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository before the merge");
    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge must pause on the four conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let conflicted = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the conflicted merge");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));
    assert_eq!(
        conflicted
            .files
            .iter()
            .filter(|file| file.conflicted)
            .count(),
        4
    );

    let three_way = service
        .get_conflict_details(&opened.repository_id, "same.txt")
        .await
        .expect("read a three-way content conflict");
    assert_eq!(
        three_way
            .stages
            .iter()
            .map(|stage| stage.stage)
            .collect::<Vec<_>>(),
        vec![
            ConflictStageViewKind::Base,
            ConflictStageViewKind::Ours,
            ConflictStageViewKind::Theirs
        ]
    );
    assert_eq!(
        three_way
            .stages
            .iter()
            .map(|stage| stage.text.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("base\n"), Some("main same\n"), Some("feature same\n")]
    );
    assert!(three_way.worktree_present);
    assert!(!three_way.worktree_is_binary);
    assert!(
        three_way
            .worktree_text
            .as_deref()
            .is_some_and(|text| text.contains("main same") && text.contains("feature same"))
    );
    assert!(three_way.worktree_has_conflict_markers);
    assert!(!three_way.combined_diff.hunks.is_empty());
    assert!(
        three_way.combined_diff.hunks[0]
            .lines
            .iter()
            .any(|line| line.prefix == "++" && line.content == "<<<<<<< HEAD")
    );

    let add_add = service
        .get_conflict_details(&opened.repository_id, "added.txt")
        .await
        .expect("read an add/add conflict");
    assert_eq!(
        add_add
            .stages
            .iter()
            .map(|stage| stage.stage)
            .collect::<Vec<_>>(),
        vec![ConflictStageViewKind::Ours, ConflictStageViewKind::Theirs]
    );
    assert_eq!(add_add.stages[0].text.as_deref(), Some("main added\n"));
    assert_eq!(add_add.stages[1].text.as_deref(), Some("feature added\n"));
    assert!(add_add.worktree_present);
    assert!(add_add.worktree_text.is_some());
    assert!(add_add.worktree_has_conflict_markers);
    assert!(!add_add.combined_diff.hunks.is_empty());

    let modify_delete = service
        .get_conflict_details(&opened.repository_id, "delete-me.txt")
        .await
        .expect("read a modify/delete conflict");
    assert_eq!(
        modify_delete
            .stages
            .iter()
            .map(|stage| stage.stage)
            .collect::<Vec<_>>(),
        vec![ConflictStageViewKind::Base, ConflictStageViewKind::Theirs]
    );
    assert_eq!(modify_delete.stages[0].text.as_deref(), Some("base\n"));
    assert_eq!(
        modify_delete.stages[1].text.as_deref(),
        Some("feature modified\n")
    );
    assert!(modify_delete.worktree_present);
    assert_eq!(
        modify_delete.worktree_text.as_deref(),
        Some("feature modified\n")
    );
    assert!(!modify_delete.worktree_is_binary);
    assert!(
        !modify_delete.worktree_has_conflict_markers,
        "Git leaves the kept modification in the worktree without adding markers"
    );
    assert!(modify_delete.combined_diff.unmerged_path);
    assert!(modify_delete.combined_diff.hunks.is_empty());
    assert!(!modify_delete.combined_diff.is_binary);

    let binary = service
        .get_conflict_details(&opened.repository_id, "bin.dat")
        .await
        .expect("read a binary content conflict");
    assert_eq!(
        binary
            .stages
            .iter()
            .map(|stage| stage.stage)
            .collect::<Vec<_>>(),
        vec![
            ConflictStageViewKind::Base,
            ConflictStageViewKind::Ours,
            ConflictStageViewKind::Theirs
        ]
    );
    assert!(binary.stages.iter().all(|stage| stage.is_binary));
    assert!(binary.stages.iter().all(|stage| stage.text.is_none()));
    assert!(binary.worktree_present);
    assert!(binary.worktree_is_binary);
    assert!(binary.worktree_text.is_none());
    assert!(!binary.worktree_has_conflict_markers);
    assert!(binary.combined_diff.is_binary);
    assert!(!binary.combined_diff.unmerged_path);
    assert!(binary.combined_diff.hunks.is_empty());
}

#[tokio::test]
async fn rebasing_onto_a_local_branch_from_the_service_rewrites_history_cleanly() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "topic"]);
    fs::write(repo.join("topic.txt"), "topic work\n").expect("write topic file");
    run_git(repo, &["add", "topic.txt"]);
    run_git(repo, &["commit", "-q", "-m", "topic work"]);
    let old_topic_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main file");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "topic"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on topic");
    let rebased = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect("clean rebase onto main");
    assert_eq!(rebased.operation, None);
    assert!(rebased.files.is_empty());
    assert_eq!(rebased.branch.head.as_deref(), Some("topic"));
    assert!(!rebased.branch.detached);
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD^"]),
        main_oid,
        "the replayed topic commit must sit on the selected main tip"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "topic work"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_ne!(
        git_stdout(repo, &["rev-parse", "refs/heads/topic"]),
        old_topic_oid
    );
}

#[tokio::test]
async fn cherry_picking_and_reverting_from_the_service_create_commits_on_the_current_branch() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature.txt"), "feature work\n").expect("write feature file");
    run_git(repo, &["add", "feature.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature work"]);
    let source_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main file");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let picked = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, &source_oid, false)
        .await
        .expect("clean cherry-pick");
    assert_eq!(picked.operation, None);
    assert!(picked.files.is_empty());
    assert_eq!(picked.branch.head.as_deref(), Some("main"));
    let picked_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD^"]), main_oid);
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "feature work"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(
        fs::read_to_string(repo.join("feature.txt")).expect("read picked file"),
        "feature work\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        source_oid,
        "cherry-pick must not move the source branch"
    );

    let reverted = service
        .revert_commit(&opened.repository_id, picked.revision, &picked_oid)
        .await
        .expect("clean revert of the cherry-picked commit");
    assert_eq!(reverted.operation, None);
    assert!(reverted.files.is_empty());
    assert_eq!(reverted.branch.head.as_deref(), Some("main"));
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD^"]), picked_oid);
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "Revert \"feature work\""
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert!(!repo.join("feature.txt").exists());
}

#[tokio::test]
async fn starting_a_conflicting_cherry_pick_from_the_service_pauses_and_can_be_aborted() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let feature_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository before cherry-pick");
    let error = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, &feature_oid, false)
        .await
        .expect_err("the cherry-pick conflicts on main");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused cherry-pick");
    assert_eq!(paused.operation, Some(RepositoryOperationView::CherryPick));
    assert!(
        paused
            .files
            .iter()
            .any(|file| file.path == "a.txt" && file.conflicted)
    );
    let aborted = service
        .abort_operation(&opened.repository_id, paused.revision)
        .await
        .expect("abort the cherry-pick started by the service");
    assert_eq!(aborted.operation, None);
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    assert_eq!(
        fs::read_to_string(repo.join("a.txt")).expect("read restored main content"),
        "main\n"
    );
}

#[tokio::test]
async fn taking_conflict_sides_rewrites_the_worktree_but_keeps_the_index_unmerged() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .take_conflict_side(
            &opened.repository_id,
            opened.revision,
            "conflict.txt",
            ConflictStageViewKind::Ours,
        )
        .await
        .expect_err("a non-conflicted path cannot take a side");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let conflicted = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused merge");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));

    let after_ours = service
        .take_conflict_side(
            &opened.repository_id,
            conflicted.revision,
            "conflict.txt",
            ConflictStageViewKind::Ours,
        )
        .await
        .expect("take ours");
    assert_eq!(after_ours.operation, Some(RepositoryOperationView::Merge));
    assert!(
        after_ours
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted),
        "taking a side must not mark the conflict resolved"
    );
    assert!(after_ours.revision > conflicted.revision);
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read ours content"),
        "main\n"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt",
        "the index must stay unmerged until Mark resolved"
    );
    let ours_details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read details after taking ours");
    assert!(!ours_details.worktree_has_conflict_markers);
    assert_eq!(ours_details.stages.len(), 3);

    let after_theirs = service
        .take_conflict_side(
            &opened.repository_id,
            after_ours.revision,
            "conflict.txt",
            ConflictStageViewKind::Theirs,
        )
        .await
        .expect("take theirs");
    assert_eq!(after_theirs.operation, Some(RepositoryOperationView::Merge));
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read theirs content"),
        "feature\n"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );

    let error = service
        .take_conflict_side(
            &opened.repository_id,
            conflicted.revision,
            "conflict.txt",
            ConflictStageViewKind::Ours,
        )
        .await
        .expect_err("a stale revision must not overwrite the chosen side");
    assert_eq!(error.code(), "stale_state");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read worktree after stale attempt"),
        "feature\n"
    );
    let error = service
        .take_conflict_side(
            &opened.repository_id,
            after_theirs.revision,
            "conflict.txt",
            ConflictStageViewKind::Base,
        )
        .await
        .expect_err("the base stage cannot be taken as a resolution side");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read worktree after base rejection"),
        "feature\n"
    );

    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, after_theirs.revision, "conflict.txt")
        .await
        .expect("mark the chosen side resolved");
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    assert_eq!(resolved.operation, Some(RepositoryOperationView::Merge));
    let merged = service
        .continue_merge(&opened.repository_id, resolved.revision)
        .await
        .expect("continue the merge after marking resolved");
    assert_eq!(merged.operation, None);
}

#[tokio::test]
async fn taking_a_missing_stage_is_rejected_for_a_modify_delete_conflict() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("delete-me.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "delete-me.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("delete-me.txt"), "feature modified\n").expect("write feature content");
    run_git(repo, &["add", "delete-me.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::remove_file(repo.join("delete-me.txt")).expect("delete the file on main");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "main deletion"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge pauses on modify/delete");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused merge");
    assert!(
        paused
            .files
            .iter()
            .any(|file| file.path == "delete-me.txt" && file.conflicted)
    );
    let details = service
        .get_conflict_details(&opened.repository_id, "delete-me.txt")
        .await
        .expect("read modify/delete stages");
    assert!(
        details
            .stages
            .iter()
            .all(|stage| stage.stage != ConflictStageViewKind::Ours),
        "this delete-by-us conflict has no ours stage"
    );
    let error = service
        .take_conflict_side(
            &opened.repository_id,
            paused.revision,
            "delete-me.txt",
            ConflictStageViewKind::Ours,
        )
        .await
        .expect_err("a missing ours stage cannot be taken");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        fs::read_to_string(repo.join("delete-me.txt")).expect("worktree file remains"),
        "feature modified\n"
    );
    let after_theirs = service
        .take_conflict_side(
            &opened.repository_id,
            paused.revision,
            "delete-me.txt",
            ConflictStageViewKind::Theirs,
        )
        .await
        .expect("take the present theirs stage");
    assert_eq!(after_theirs.operation, Some(RepositoryOperationView::Merge));
    assert_eq!(
        fs::read_to_string(repo.join("delete-me.txt")).expect("read theirs content"),
        "feature modified\n"
    );
    assert!(
        after_theirs
            .files
            .iter()
            .any(|file| file.path == "delete-me.txt" && file.conflicted)
    );
}

#[tokio::test]
async fn saving_conflict_editor_text_requires_the_loaded_baseline_and_keeps_the_index_unmerged() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("tracked.txt"), "tracked\n").expect("write tracked file");
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let outside = repo
        .parent()
        .expect("repository parent")
        .join("outside-edit.txt");
    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            opened.revision,
            "../outside-edit.txt",
            None,
            "do not write",
        )
        .await
        .expect_err("escaping paths must be rejected before any write");
    assert_eq!(error.code(), "invalid_input");
    assert!(!outside.exists());

    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let conflicted = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused merge");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Merge));

    let details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read the conflict details before editing");
    let original_text = details
        .worktree_text
        .clone()
        .expect("conflict worktree text is editable");
    assert!(original_text.contains("<<<<<<<"));
    assert!(!details.worktree_is_binary);
    assert!(details.worktree_present);
    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            conflicted.revision,
            "tracked.txt",
            Some("tracked\n"),
            "edited\n",
        )
        .await
        .expect_err("a non-conflicted file must not be written by the conflict editor");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).expect("read non-conflict file"),
        "tracked\n"
    );
    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            conflicted.revision,
            "conflict.txt",
            Some(original_text.as_str()),
            "text with a \0 NUL byte\n",
        )
        .await
        .expect_err("the text editor path must not write NUL bytes");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read conflict after NUL rejection"),
        original_text
    );

    let saved_text = "resolved in app\nsecond line\n";
    let saved = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            conflicted.revision,
            "conflict.txt",
            Some(original_text.as_str()),
            saved_text,
        )
        .await
        .expect("save the edited conflict text");
    assert!(saved.revision > conflicted.revision);
    assert_eq!(saved.operation, Some(RepositoryOperationView::Merge));
    assert!(
        saved
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted),
        "saving text alone must keep the file conflicted until Mark resolved"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read saved conflict text"),
        saved_text
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt",
        "the index must stay unmerged after saving the editor text"
    );
    let saved_details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read details after saving the editor text");
    assert_eq!(saved_details.worktree_text.as_deref(), Some(saved_text));
    assert!(!saved_details.worktree_has_conflict_markers);
    assert_eq!(
        saved_details.stages, details.stages,
        "editing worktree text must not alter index stages"
    );

    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            conflicted.revision,
            "conflict.txt",
            Some(saved_text),
            "stale revision write\n",
        )
        .await
        .expect_err("an old revision must not overwrite the saved file");
    assert_eq!(error.code(), "stale_state");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read worktree after stale write"),
        saved_text
    );

    let external_text = "edited by another tool\n";
    fs::write(repo.join("conflict.txt"), external_text).expect("edit conflict file externally");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt",
        "an external edit to a conflicted file does not change git status"
    );
    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            saved.revision,
            "conflict.txt",
            Some(saved_text),
            "must not overwrite the external edit\n",
        )
        .await
        .expect_err("the loaded text baseline must reject an external worktree edit");
    assert_eq!(error.code(), "stale_state");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read externally edited file"),
        external_text
    );
    let after_drift = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the snapshot after content drift");
    assert!(after_drift.revision > saved.revision);
    let drift_details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("reload details after external content drift");
    assert_eq!(drift_details.worktree_text.as_deref(), Some(external_text));

    let final_text = "final in-app resolution\n";
    let final_view = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            after_drift.revision,
            "conflict.txt",
            drift_details.worktree_text.as_deref(),
            final_text,
        )
        .await
        .expect("save against the refreshed worktree baseline");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read final saved text"),
        final_text
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );

    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, final_view.revision, "conflict.txt")
        .await
        .expect("mark the edited file resolved");
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    let error = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            resolved.revision,
            "conflict.txt",
            Some(final_text),
            "must not edit a resolved file as a conflict\n",
        )
        .await
        .expect_err("a resolved file must reject conflict editor saves");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read resolved file"),
        final_text
    );

    let merged = service
        .continue_merge(&opened.repository_id, resolved.revision)
        .await
        .expect("continue after saving and marking resolved");
    assert_eq!(merged.operation, None);
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read merged file"),
        final_text
    );
}

#[tokio::test]
async fn conflict_editor_can_recreate_a_deleted_worktree_copy_without_staging_it() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge conflicts");
    assert_eq!(error.code(), "git_command_failed");
    fs::remove_file(repo.join("conflict.txt")).expect("remove the conflicted worktree copy");
    let missing = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh status with the missing worktree copy");
    assert_eq!(missing.operation, Some(RepositoryOperationView::Merge));
    assert!(
        missing
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    let missing_details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read details when the worktree copy is absent");
    assert!(!missing_details.worktree_present);
    assert!(missing_details.worktree_text.is_none());
    assert!(!missing_details.worktree_is_binary);
    assert!(!missing_details.worktree_has_conflict_markers);
    assert!(
        !git_stdout(repo, &["ls-files", "-u", "--", "conflict.txt"]).is_empty(),
        "the unmerged index stages must still exist"
    );

    let recreated_text = "recreated in the conflict editor\n";
    let recreated = service
        .save_conflict_worktree_file(
            &opened.repository_id,
            missing.revision,
            "conflict.txt",
            None,
            recreated_text,
        )
        .await
        .expect("save from an editor that started with a missing worktree file");
    assert!(recreated.revision > missing.revision);
    assert_eq!(recreated.operation, Some(RepositoryOperationView::Merge));
    assert!(
        recreated
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read recreated conflict file"),
        recreated_text
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );
    let recreated_details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("read the recreated worktree text");
    assert!(recreated_details.worktree_present);
    assert_eq!(
        recreated_details.worktree_text.as_deref(),
        Some(recreated_text)
    );

    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, recreated.revision, "conflict.txt")
        .await
        .expect("mark the recreated file resolved");
    let merged = service
        .continue_merge(&opened.repository_id, resolved.revision)
        .await
        .expect("continue after recreating and marking resolved");
    assert_eq!(merged.operation, None);
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read merged recreated content"),
        recreated_text
    );
}

#[tokio::test]
async fn operation_starts_reject_invalid_ids_self_targets_and_merge_commits() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, "deadbeef", false)
        .await
        .expect_err("a short object id must not reach Git");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .revert_commit(&opened.repository_id, opened.revision, "not-an-oid")
        .await
        .expect_err("a non-hex commit id must not reach Git");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("rebasing the current branch onto itself must be rejected");
    assert_eq!(error.code(), "invalid_input");

    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature.txt"), "feature\n").expect("write feature file");
    run_git(repo, &["add", "feature.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature work"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main\n").expect("write main file");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    run_git(repo, &["merge", "--no-edit", "feature"]);
    let merge_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    let refreshed = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after building a merge commit");
    let error = service
        .cherry_pick_commit(
            &refreshed.repository_id,
            refreshed.revision,
            &merge_oid,
            false,
        )
        .await
        .expect_err("cherry-picking a merge needs a mainline parent");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .revert_commit(&refreshed.repository_id, refreshed.revision, &merge_oid)
        .await
        .expect_err("reverting a merge needs a mainline parent");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), merge_oid);
    assert_eq!(
        service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("view after rejected starts")
            .operation,
        None
    );
}

#[tokio::test]
async fn operation_controls_require_a_paused_git_operation() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open clean repository");
    assert_eq!(opened.operation, None);

    let error = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("continue must reject a repository with no paused operation");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .abort_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("abort must reject a repository with no paused operation");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .skip_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("skip must reject a repository with no paused operation");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .quit_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("quit must reject a repository with no paused operation");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .continue_operation("not-open", opened.revision)
        .await
        .expect_err("unknown repository ids must still be classified");
    assert_eq!(error.code(), "repository_not_found");
}

#[tokio::test]
async fn quitting_a_paused_merge_clears_the_operation_but_keeps_conflicts_and_index() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .merge_branch(&opened.repository_id, opened.revision, "refs/heads/feature")
        .await
        .expect_err("the merge conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused merge");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Merge));

    let error = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect_err("merge has no skip operation");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("merge remains paused after rejected skip")
            .operation,
        Some(RepositoryOperationView::Merge)
    );
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after reading the paused merge");

    let quit = service
        .quit_operation(&opened.repository_id, paused.revision)
        .await
        .expect("quit the paused merge");
    assert!(quit.revision > paused.revision);
    assert_eq!(quit.operation, None);
    assert_eq!(quit.branch.head.as_deref(), Some("main"));
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert!(
        quit.files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted),
        "quitting must not resolve the conflict"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read quit merge worktree"),
        "<<<<<<< HEAD\nmain\n=======\nfeature\n>>>>>>> feature\n"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt",
        "quit leaves the unmerged index and worktree untouched"
    );
    assert!(!git_stdout(repo, &["ls-files", "-u", "--", "conflict.txt"]).is_empty());
    let details = service
        .get_conflict_details(&opened.repository_id, "conflict.txt")
        .await
        .expect("conflict details remain inspectable after quit");
    assert_eq!(details.stages.len(), 3);
    let error = service
        .continue_operation(&opened.repository_id, quit.revision)
        .await
        .expect_err("quit removes the app's paused-operation state");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn skipping_a_paused_rebase_patch_continues_the_remaining_commits() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature one\n").expect("write first feature change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature one"]);
    fs::write(repo.join("later.txt"), "feature two\n").expect("write second feature change");
    run_git(repo, &["add", "later.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature two"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);
    let main_oid = git_stdout(repo, &["rev-parse", "main"]);
    let original_tip = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on feature");
    let error = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("the rebase pauses on the first feature commit");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused rebase");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(
        paused
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    let error = service
        .skip_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("skip must still validate the optimistic revision");
    assert_eq!(error.code(), "stale_state");

    let skipped = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect("skip the conflicted first rebase patch");
    assert!(skipped.revision > paused.revision);
    assert_eq!(skipped.operation, None);
    assert_eq!(skipped.branch.head.as_deref(), Some("feature"));
    assert!(!skipped.branch.detached);
    assert_ne!(skipped.branch.oid.as_deref(), Some(original_tip.as_str()));
    assert_eq!(git_stdout(repo, &["rev-parse", "main"]), main_oid);
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD^"]),
        main_oid,
        "the remaining feature-two commit is replayed directly onto main"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-3", "--format=%s"]),
        "feature two\nmain change\nbase"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read rebased conflicted file"),
        "main\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("later.txt")).expect("read remaining rebased commit"),
        "feature two\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn quitting_a_paused_rebase_leaves_a_detached_head_and_unresolved_conflict() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let original_feature = git_stdout(repo, &["rev-parse", "refs/heads/feature"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on feature");
    let error = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("the rebase pauses on the feature commit");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused rebase");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);

    let quit = service
        .quit_operation(&opened.repository_id, paused.revision)
        .await
        .expect("quit the paused rebase");
    assert_eq!(quit.operation, None);
    assert!(quit.branch.detached);
    assert_eq!(quit.branch.oid.as_deref(), Some(main_oid.as_str()));
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        original_feature,
        "quitting a rebase must not move or restore the original branch"
    );
    assert_eq!(
        git_stdout(repo, &["branch", "--show-current"]),
        "",
        "quitting a rebase leaves HEAD detached"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );
    assert!(
        quit.files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    let quit_worktree =
        fs::read_to_string(repo.join("conflict.txt")).expect("read quit rebase worktree");
    assert!(quit_worktree.contains("<<<<<<< HEAD"));
    assert!(quit_worktree.contains(">>>>>>>"));
    assert!(!git_stdout(repo, &["ls-files", "-u", "--", "conflict.txt"]).is_empty());
    let error = service
        .continue_operation(&opened.repository_id, quit.revision)
        .await
        .expect_err("quit removes the paused rebase state");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn skipping_a_conflicted_cherry_pick_clears_it_without_creating_a_commit() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let feature_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, &feature_oid, false)
        .await
        .expect_err("the cherry-pick conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused cherry-pick");
    assert_eq!(paused.operation, Some(RepositoryOperationView::CherryPick));

    let skipped = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect("skip the conflicted cherry-pick");
    assert_eq!(skipped.operation, None);
    assert!(skipped.files.is_empty());
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "main change"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read worktree after skipped pick"),
        "main\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn skipping_a_conflicted_revert_clears_it_without_creating_a_commit() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("conflict.txt"), "change\n").expect("write change to revert");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "to revert"]);
    let revert_target = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("conflict.txt"), "later\n").expect("write later content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "later"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .revert_commit(&opened.repository_id, opened.revision, &revert_target)
        .await
        .expect_err("the revert conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused revert");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Revert));

    let skipped = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect("skip the conflicted revert");
    assert_eq!(skipped.operation, None);
    assert!(skipped.files.is_empty());
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(git_stdout(repo, &["log", "-1", "--format=%s"]), "later");
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read worktree after skipped revert"),
        "later\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn quitting_a_conflicted_cherry_pick_keeps_the_conflict_but_ends_the_operation() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write feature change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature change"]);
    let feature_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write main change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, &feature_oid, false)
        .await
        .expect_err("the cherry-pick conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused cherry-pick");
    assert_eq!(paused.operation, Some(RepositoryOperationView::CherryPick));

    let quit = service
        .quit_operation(&opened.repository_id, paused.revision)
        .await
        .expect("quit the paused cherry-pick");
    assert_eq!(quit.operation, None);
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert!(
        quit.files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );
    assert!(
        fs::read_to_string(repo.join("conflict.txt"))
            .expect("read conflict after quit")
            .contains("<<<<<<<")
    );
    assert!(!git_stdout(repo, &["ls-files", "-u", "--", "conflict.txt"]).is_empty());
}

#[tokio::test]
async fn quitting_a_conflicted_revert_keeps_the_conflict_but_ends_the_operation() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("conflict.txt"), "change\n").expect("write change to revert");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "to revert"]);
    let revert_target = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("conflict.txt"), "later\n").expect("write later content");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "later"]);
    let head_before = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .revert_commit(&opened.repository_id, opened.revision, &revert_target)
        .await
        .expect_err("the revert conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused revert");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Revert));

    let quit = service
        .quit_operation(&opened.repository_id, paused.revision)
        .await
        .expect("quit the paused revert");
    assert_eq!(quit.operation, None);
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), head_before);
    assert!(
        quit.files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "conflict.txt"]),
        "UU conflict.txt"
    );
    assert!(
        fs::read_to_string(repo.join("conflict.txt"))
            .expect("read conflict after quit")
            .contains("<<<<<<<")
    );
    assert!(!git_stdout(repo, &["ls-files", "-u", "--", "conflict.txt"]).is_empty());
}

#[tokio::test]
async fn cherry_pick_preserves_an_initially_empty_commit_only_when_requested() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    run_git(
        repo,
        &["commit", "-q", "--allow-empty", "-m", "empty feature work"],
    );
    let empty_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main content");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commit(&opened.repository_id, opened.revision, &empty_oid, false)
        .await
        .expect_err("an initially empty commit is rejected by default");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after the rejected empty cherry-pick");
    assert_eq!(
        paused.operation,
        Some(RepositoryOperationView::CherryPick),
        "Git leaves cherry-pick state after rejecting an empty commit"
    );
    assert!(paused.files.is_empty());
    let aborted = service
        .abort_operation(&opened.repository_id, paused.revision)
        .await
        .expect("abort the rejected empty cherry-pick");
    assert_eq!(aborted.operation, None);
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);

    let picked = service
        .cherry_pick_commit(&opened.repository_id, aborted.revision, &empty_oid, true)
        .await
        .expect("cherry-pick the empty commit with --allow-empty");
    assert!(picked.revision > aborted.revision);
    assert_eq!(picked.operation, None);
    assert!(picked.files.is_empty());
    assert_eq!(picked.branch.head.as_deref(), Some("main"));
    assert!(picked.branch.oid.as_deref() != Some(main_oid.as_str()));
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD^"]),
        main_oid,
        "the preserved empty commit has main as its parent"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s"]),
        "empty feature work"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD^{tree}"]),
        git_stdout(repo, &["rev-parse", "main^{tree}"]),
        "the preserved cherry-pick has an empty tree change"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        empty_oid
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn cherry_picking_a_validated_range_applies_commits_oldest_to_newest() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "range one\n").expect("write first range commit");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "range one"]);
    let first = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("b.txt"), "range two\n").expect("write second range commit");
    run_git(repo, &["add", "b.txt"]);
    run_git(repo, &["commit", "-q", "-m", "range two"]);
    let second = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("c.txt"), "range three\n").expect("write third range commit");
    run_git(repo, &["add", "c.txt"]);
    run_git(repo, &["commit", "-q", "-m", "range three"]);
    let third = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main content");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commits(
            &opened.repository_id,
            opened.revision,
            &[third.clone(), second.clone(), first.clone()],
            false,
        )
        .await
        .expect_err("a reversed range must not be applied");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    let refreshed = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after rejecting the reversed range");
    let error = service
        .cherry_pick_commits(
            &opened.repository_id,
            refreshed.revision,
            &[first.clone(), third.clone()],
            false,
        )
        .await
        .expect_err("a range with a missing middle commit must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    let error = service
        .cherry_pick_commits(
            &opened.repository_id,
            opened.revision,
            &[first.clone(), second.clone(), third.clone()],
            false,
        )
        .await
        .expect_err("a valid range with a stale revision must be rejected");
    assert_eq!(error.code(), "stale_state");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);

    let picked = service
        .cherry_pick_commits(
            &opened.repository_id,
            refreshed.revision,
            &[first.clone(), second.clone(), third.clone()],
            false,
        )
        .await
        .expect("apply the validated oldest-to-newest range");
    assert!(picked.revision > refreshed.revision);
    assert_eq!(picked.operation, None);
    assert!(picked.files.is_empty());
    assert_eq!(picked.branch.head.as_deref(), Some("main"));
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "range three\nrange two\nrange one\nmain work\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD~3"]), main_oid);
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        third,
        "the source branch must stay unchanged"
    );
    for (name, content) in [
        ("a.txt", "range one\n"),
        ("b.txt", "range two\n"),
        ("c.txt", "range three\n"),
        ("main.txt", "main work\n"),
    ] {
        assert_eq!(
            fs::read_to_string(repo.join(name)).expect("read cherry-picked range file"),
            content
        );
    }
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn cherry_pick_range_validation_rejects_merge_commits_gaps_and_bad_input() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "side"]);
    fs::write(repo.join("side.txt"), "side work\n").expect("write side commit");
    run_git(repo, &["add", "side.txt"]);
    run_git(repo, &["commit", "-q", "-m", "side work"]);
    let side_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main commit");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(
        repo,
        &["merge", "--no-ff", "-q", "-m", "merge side", "side"],
    );
    let merge_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("after.txt"), "after merge\n").expect("write commit after merge");
    run_git(repo, &["add", "after.txt"]);
    run_git(repo, &["commit", "-q", "-m", "after merge"]);
    let after_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let revision = opened.revision;
    let too_many = vec![main_oid.clone(); 51];
    let invalid_cases: Vec<(&str, Vec<String>)> = vec![
        ("empty list", Vec::new()),
        ("short oid", vec!["deadbeef".into()]),
        ("too many commits", too_many),
        (
            "range ending in a merge commit",
            vec![main_oid.clone(), merge_oid.clone()],
        ),
        (
            "range starting with a merge commit",
            vec![merge_oid.clone(), after_oid.clone()],
        ),
        (
            "range with a gap",
            vec![side_oid.clone(), after_oid.clone()],
        ),
    ];
    for (label, oids) in invalid_cases {
        let error = service
            .cherry_pick_commits(&opened.repository_id, revision, &oids, false)
            .await
            .expect_err(label);
        assert_eq!(error.code(), "invalid_input", "{label}");
    }
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        after_oid,
        "invalid ranges must not create or skip any commit"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    let view = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh after invalid ranges");
    assert_eq!(view.operation, None);
    assert!(view.files.is_empty());
}

#[tokio::test]
async fn cherry_pick_range_pauses_on_conflict_and_skip_applies_the_remaining_commit() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("conflict.txt"), "picked one\n").expect("write first picked change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked one"]);
    let first_pick = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("later.txt"), "picked two\n").expect("write second picked change");
    run_git(repo, &["add", "later.txt"]);
    run_git(repo, &["commit", "-q", "-m", "picked two"]);
    let second_pick = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let error = service
        .cherry_pick_commits(
            &opened.repository_id,
            opened.revision,
            &[first_pick.clone(), second_pick.clone()],
            false,
        )
        .await
        .expect_err("the first commit in the range conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the paused range cherry-pick");
    assert_eq!(paused.operation, Some(RepositoryOperationView::CherryPick));
    assert!(
        paused
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.conflicted)
    );
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    assert!(!repo.join("later.txt").exists());

    let skipped = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect("skip the conflicted first commit and finish the range");
    assert_eq!(skipped.operation, None);
    assert!(skipped.files.is_empty());
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD^"]), main_oid);
    assert_eq!(
        git_stdout(repo, &["log", "-3", "--format=%s"]),
        "picked two\nmain change\nbase"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read skipped conflict"),
        "main change\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("later.txt")).expect("read remaining picked commit"),
        "picked two\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        second_pick
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn cherry_pick_range_requires_allow_empty_for_an_initially_empty_commit() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base content");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    run_git(
        repo,
        &["commit", "-q", "--allow-empty", "-m", "empty range start"],
    );
    let empty_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("range.txt"), "after empty\n").expect("write second range commit");
    run_git(repo, &["add", "range.txt"]);
    run_git(repo, &["commit", "-q", "-m", "range after empty"]);
    let after_empty_oid = git_stdout(repo, &["rev-parse", "HEAD"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main work\n").expect("write main content");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main work"]);
    let main_oid = git_stdout(repo, &["rev-parse", "HEAD"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open repository on main");
    let range = vec![empty_oid.clone(), after_empty_oid.clone()];
    let error = service
        .cherry_pick_commits(&opened.repository_id, opened.revision, &range, false)
        .await
        .expect_err("an initially empty commit rejects the default range pick");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the rejected empty range");
    assert_eq!(paused.operation, Some(RepositoryOperationView::CherryPick));
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), main_oid);
    let aborted = service
        .abort_operation(&opened.repository_id, paused.revision)
        .await
        .expect("abort the rejected empty range");
    assert_eq!(aborted.operation, None);

    let picked = service
        .cherry_pick_commits(&opened.repository_id, aborted.revision, &range, true)
        .await
        .expect("apply the range with --allow-empty");
    assert_eq!(picked.operation, None);
    assert!(picked.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "range after empty\nempty range start\nmain work\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD~2"]), main_oid);
    assert_eq!(
        fs::read_to_string(repo.join("range.txt")).expect("read picked range file"),
        "after empty\n"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/feature"]),
        after_empty_oid
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_edit_pause_is_classified_and_continue_finishes() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let original_edit_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature~2"]);
    let editor = write_rebase_sequence_editor(repo, &rewrite_first_todo_action("edit"));
    let output = run_git_with_env(
        repo,
        &["rebase", "-i", "main"],
        &[
            ("GIT_SEQUENCE_EDITOR", editor.as_str()),
            ("GIT_EDITOR", "true"),
        ],
    );
    assert!(
        output.status.success(),
        "interactive edit rebase failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open the edit-paused rebase");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
    assert!(opened.branch.detached);
    let pause = opened.rebase_pause.as_ref().expect("edit pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::Edit);
    assert_eq!(pause.subject.as_deref(), Some("feature 1"));
    assert_eq!(
        pause.commit_oid.as_deref(),
        Some(original_edit_oid.as_str())
    );
    assert!(opened.files.is_empty());
    let error = service
        .skip_operation(&opened.repository_id, opened.revision)
        .await
        .expect_err("Skip must be rejected at an edit pause");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "");

    let completed = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect("Continue accepts an edit stop without amending");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
}

#[tokio::test]
async fn interactive_rebase_break_pause_is_classified_and_continue_finishes() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let editor = write_rebase_sequence_editor(repo, &insert_break_after_first_todo());
    let output = run_git_with_env(
        repo,
        &["rebase", "-i", "main"],
        &[
            ("GIT_SEQUENCE_EDITOR", editor.as_str()),
            ("GIT_EDITOR", "true"),
        ],
    );
    assert!(
        output.status.success(),
        "interactive break rebase failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open the break-paused rebase");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
    assert!(opened.branch.detached);
    let pause = opened.rebase_pause.as_ref().expect("break pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::Break);
    assert!(opened.files.is_empty());

    let completed = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect("Continue resumes after a break");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
}

#[tokio::test]
async fn interactive_rebase_reword_pause_after_editor_failure_is_classified_and_continue_finishes()
{
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let original_reword_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature~2"]);
    let editor = write_rebase_sequence_editor(repo, &rewrite_first_todo_action("reword"));
    let output = run_git_with_env(
        repo,
        &["rebase", "-i", "main"],
        &[
            ("GIT_SEQUENCE_EDITOR", editor.as_str()),
            ("GIT_EDITOR", "false"),
        ],
    );
    assert!(
        !output.status.success(),
        "a failing reword editor must leave the rebase paused"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open the reword-paused rebase");
    assert_eq!(opened.operation, Some(RepositoryOperationView::Rebase));
    assert!(opened.branch.detached);
    let pause = opened.rebase_pause.as_ref().expect("reword pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::Reword);
    assert_eq!(pause.subject.as_deref(), Some("feature 1"));
    assert_eq!(
        pause.commit_oid.as_deref(),
        Some(original_reword_oid.as_str())
    );

    let completed = service
        .continue_operation(&opened.repository_id, opened.revision)
        .await
        .expect("Continue uses the prepared message after a failed reword editor");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change",
        "without an editor change Git continues with the original prepared message"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
}

#[tokio::test]
async fn rebase_empty_drop_mode_drops_a_clean_cherry_pick() {
    let directory = rebase_empty_mode_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before the drop-mode rebase");
    let completed = service
        .rebase_branch_with_empty_mode(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
        )
        .await
        .expect("drop-mode rebase completes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature later\nmain same change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn rebase_empty_keep_mode_keeps_a_clean_cherry_pick() {
    let directory = rebase_empty_mode_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before the keep-mode rebase");
    let completed = service
        .rebase_branch_with_empty_mode(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Keep,
        )
        .await
        .expect("keep-mode rebase completes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature later\nfeature same change\nmain same change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~1^{tree}"]),
        git_stdout(repo, &["rev-parse", "HEAD~2^{tree}"]),
        "the kept commit must have an empty tree change"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%s", "HEAD~1"]),
        "feature same change"
    );
}

#[tokio::test]
async fn empty_stop_mode_can_keep_the_empty_commit_and_preserve_its_author() {
    let directory = rebase_empty_mode_fixture();
    let repo = directory.path();
    let original_empty_oid = git_stdout(repo, &["rev-parse", "refs/heads/feature~1"]);
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before the stop-mode rebase");
    let error = service
        .rebase_branch_with_empty_mode(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Stop,
        )
        .await
        .expect_err("stop mode halts with a non-zero Git exit at the empty commit");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the empty-commit stop");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(paused.branch.detached);
    assert!(paused.files.is_empty());
    let pause = paused
        .rebase_pause
        .as_ref()
        .expect("empty-commit pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::EmptyCommit);
    assert_eq!(pause.subject.as_deref(), Some("feature same change"));
    assert_eq!(
        pause.commit_oid.as_deref(),
        Some(original_empty_oid.as_str())
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        main_oid,
        "nothing is committed while Git is stopped at the empty pick"
    );

    let kept = service
        .keep_empty_rebase_commit(&paused.repository_id, paused.revision)
        .await
        .expect("keep the empty commit and continue");
    assert_eq!(kept.operation, None);
    assert_eq!(kept.rebase_pause, None);
    assert_eq!(kept.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature later\nfeature same change\nmain same change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~1^{tree}"]),
        git_stdout(repo, &["rev-parse", "HEAD~2^{tree}"]),
        "the kept commit must have an empty tree change"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an", "HEAD~1"]),
        "Original Author",
        "keeping the empty commit reuses the stopped commit's author"
    );
    let error = service
        .keep_empty_rebase_commit(&kept.repository_id, kept.revision)
        .await
        .expect_err("keep empty is unavailable after the rebase is complete");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn continuing_or_skipping_at_an_empty_stop_drops_the_empty_commit() {
    for action in ["continue", "skip"] {
        let directory = rebase_empty_mode_fixture();
        let repo = directory.path();
        let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
        let opened = service
            .open_repository(repo)
            .await
            .expect("open before the stop-mode rebase");
        let error = service
            .rebase_branch_with_empty_mode(
                &opened.repository_id,
                opened.revision,
                "refs/heads/main",
                RebaseEmptyMode::Stop,
            )
            .await
            .expect_err("stop mode must halt at the empty commit");
        assert_eq!(error.code(), "git_command_failed");
        let paused = service
            .get_repository_view(&opened.repository_id)
            .await
            .expect("refresh the empty-commit stop");
        assert_eq!(
            paused.rebase_pause.as_ref().map(|pause| pause.kind),
            Some(RebasePauseKindView::EmptyCommit)
        );
        let result = if action == "continue" {
            service
                .continue_operation(&paused.repository_id, paused.revision)
                .await
        } else {
            service
                .skip_operation(&paused.repository_id, paused.revision)
                .await
        };
        let completed =
            result.unwrap_or_else(|error| panic!("{action} at the empty stop failed: {error}"));
        assert_eq!(completed.operation, None);
        assert_eq!(completed.rebase_pause, None);
        assert_eq!(completed.branch.head.as_deref(), Some("feature"));
        assert_eq!(
            git_stdout(repo, &["log", "--format=%s"]),
            "feature later\nmain same change\nbase",
            "{action} at an empty stop drops the empty commit"
        );
        assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
        assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    }
}

#[tokio::test]
async fn conflict_resolution_that_becomes_empty_can_be_kept_explicitly() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("a.txt"), "base\n").expect("write base");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("a.txt"), "feature one\n").expect("write first feature change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature one"]);
    fs::write(repo.join("second.txt"), "second\n").expect("write second feature change");
    run_git(repo, &["add", "second.txt"]);
    run_git(repo, &["commit", "-q", "-m", "feature two"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main change\n").expect("write main change");
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before the conflicting rebase");
    let error = service
        .rebase_branch(&opened.repository_id, opened.revision, "refs/heads/main")
        .await
        .expect_err("the first feature commit conflicts");
    assert_eq!(error.code(), "git_command_failed");
    let paused = service
        .get_repository_view(&opened.repository_id)
        .await
        .expect("refresh the conflicting rebase");
    assert_eq!(
        paused.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Conflict)
    );

    fs::write(repo.join("a.txt"), "main change\n").expect("resolve the conflict to ours");
    let resolved = service
        .mark_conflict_resolved(&paused.repository_id, paused.revision, "a.txt")
        .await
        .expect("mark the conflict resolved");
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    assert_eq!(
        resolved.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::EmptyCommit),
        "a resolved conflict whose index equals HEAD would be dropped by Continue"
    );

    let kept = service
        .keep_empty_rebase_commit(&resolved.repository_id, resolved.revision)
        .await
        .expect("explicitly keep the empty result of conflict resolution");
    assert_eq!(kept.operation, None);
    assert_eq!(kept.rebase_pause, None);
    assert_eq!(kept.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature two\nfeature one\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~1^{tree}"]),
        git_stdout(repo, &["rev-parse", "HEAD~2^{tree}"]),
        "the kept conflict resolution has an empty tree change"
    );
    assert_eq!(
        fs::read_to_string(repo.join("second.txt")).expect("read second feature commit"),
        "second\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn reword_paused_commit_changes_only_the_message_and_preserves_author_and_tree() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("base.txt"), "base\n").expect("write base");
    run_git(repo, &["add", "base.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature-1.txt"), "feature 1\n").expect("write reword target");
    run_git(repo, &["add", "feature-1.txt"]);
    let author_env = [
        ("GIT_AUTHOR_NAME", "Reword Author"),
        ("GIT_AUTHOR_EMAIL", "reword-author@example.invalid"),
        ("GIT_AUTHOR_DATE", "2020-02-03T04:05:06+0000"),
    ];
    let output = run_git_with_env(repo, &["commit", "-q", "-m", "feature 1"], &author_env);
    assert!(
        output.status.success(),
        "creating the authored commit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for index in 2..=3 {
        fs::write(
            repo.join(format!("feature-{index}.txt")),
            format!("feature {index}\n"),
        )
        .expect("write other feature commit");
        run_git(repo, &["add", "-A"]);
        run_git(repo, &["commit", "-q", "-m", &format!("feature {index}")]);
    }
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("main.txt"), "main\n").expect("write main");
    run_git(repo, &["add", "main.txt"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let editor = write_rebase_sequence_editor(repo, &rewrite_first_todo_action("reword"));
    let output = run_git_with_env(
        repo,
        &["rebase", "-i", "main"],
        &[
            ("GIT_SEQUENCE_EDITOR", editor.as_str()),
            ("GIT_EDITOR", "false"),
        ],
    );
    assert!(
        !output.status.success(),
        "a failing reword editor must leave the rebase paused"
    );

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open the reword-paused rebase");
    assert_eq!(
        opened.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Reword)
    );
    let pause = opened.rebase_pause.as_ref().expect("reword pause detail");
    assert_eq!(pause.message.as_deref(), Some("feature 1"));
    let paused_commit = git_stdout(repo, &["rev-parse", "HEAD"]);
    let paused_tree = git_stdout(repo, &["rev-parse", "HEAD^{tree}"]);
    let paused_author = git_stdout(repo, &["show", "-s", "--format=%an <%ae> %aI", "HEAD"]);

    let error = service
        .reword_paused_commit(&opened.repository_id, opened.revision, " \n\t")
        .await
        .expect_err("a whitespace-only reword message must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        paused_commit,
        "the local message guard must not write a commit"
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "");

    let new_message = "Reworded subject\n\nSecond paragraph";
    let completed = service
        .reword_paused_commit(&opened.repository_id, opened.revision, new_message)
        .await
        .expect("apply the reword message and continue");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nfeature 2\nReworded subject\nmain change"
    );
    assert_eq!(
        git_stdout(repo, &["show", "-s", "--format=%B", "HEAD~2"]),
        new_message
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~2^{tree}"]),
        paused_tree,
        "reword must not change the reworded commit's tree"
    );
    assert_eq!(
        git_stdout(repo, &["show", "-s", "--format=%an <%ae> %aI", "HEAD~2"]),
        paused_author,
        "reword must preserve the original author and author date"
    );
    assert_ne!(
        git_stdout(repo, &["rev-parse", "HEAD~2"]),
        paused_commit,
        "the reworded commit object must carry the new message"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    let error = service
        .reword_paused_commit(
            &completed.repository_id,
            completed.revision,
            "no longer paused",
        )
        .await
        .expect_err("reword message apply is unavailable after completion");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn staging_and_unstaging_one_hunk_changes_only_the_index() {
    let directory = hunk_stage_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before hunk staging");

    let unstaged = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the unstaged diff");
    assert!(!unstaged.staged);
    assert!(!unstaged.is_binary);
    assert_eq!(
        unstaged.hunks.len(),
        2,
        "the fixture has two separate hunks"
    );
    let first_fingerprint = unstaged.diff_fingerprint();

    let staged_one = service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            0,
            &first_fingerprint,
        )
        .await
        .expect("stage only the first hunk");
    assert!(staged_one.revision > opened.revision);
    assert!(
        staged_one
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && file.unstaged)
    );
    let staged_after_first = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(staged_after_first.contains("+line 2 changed"));
    assert!(!staged_after_first.contains("+line 18 changed"));
    let unstaged_after_first = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged_after_first.contains("+line 18 changed"));
    assert!(!unstaged_after_first.contains("+line 2 changed"));
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).expect("read worktree after hunk stage"),
        "line 1\nline 2 changed\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\nline 11\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18 changed\nline 19\nline 20\n",
        "staging a hunk must not modify the worktree"
    );

    let error = service
        .stage_hunk(
            &opened.repository_id,
            staged_one.revision,
            "notes.txt",
            0,
            &first_fingerprint,
        )
        .await
        .expect_err(
            "the old diff fingerprint must be rejected after staging changed the unstaged diff",
        );
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );
    let cached_after_rejection = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(!cached_after_rejection.contains("+line 18 changed"));

    let remaining = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the remaining unstaged diff");
    assert_eq!(remaining.hunks.len(), 1);
    let remaining_fingerprint = remaining.diff_fingerprint();
    let staged_both = service
        .stage_hunk(
            &opened.repository_id,
            staged_one.revision,
            "notes.txt",
            0,
            &remaining_fingerprint,
        )
        .await
        .expect("stage the second hunk");
    let cached_both = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(cached_both.contains("+line 2 changed"));
    assert!(cached_both.contains("+line 18 changed"));
    assert!(git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]).is_empty());
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M  notes.txt"
    );

    let staged_diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read the fully staged diff");
    assert_eq!(staged_diff.hunks.len(), 2);
    let staged_fingerprint = staged_diff.diff_fingerprint();
    let unstaged_first = service
        .unstage_hunk(
            &opened.repository_id,
            staged_both.revision,
            "notes.txt",
            0,
            &staged_fingerprint,
        )
        .await
        .expect("unstage only the first hunk");
    let cached_after_unstage = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(cached_after_unstage.contains("+line 18 changed"));
    assert!(!cached_after_unstage.contains("+line 2 changed"));
    let unstaged_after_unstage = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged_after_unstage.contains("+line 2 changed"));
    assert!(!unstaged_after_unstage.contains("+line 18 changed"));
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );

    let staged_remaining = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read the remaining staged diff");
    assert_eq!(staged_remaining.hunks.len(), 1);
    let remaining_staged_fingerprint = staged_remaining.diff_fingerprint();
    let unstaged_both = service
        .unstage_hunk(
            &opened.repository_id,
            unstaged_first.revision,
            "notes.txt",
            0,
            &remaining_staged_fingerprint,
        )
        .await
        .expect("unstage the second hunk");
    assert!(
        git_stdout(
            repo,
            &["diff", "--cached", "--unified=0", "--", "notes.txt"]
        )
        .is_empty()
    );
    let unstaged_both_diff = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged_both_diff.contains("+line 2 changed"));
    assert!(unstaged_both_diff.contains("+line 18 changed"));
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M notes.txt",
        "the helper trims porcelain's leading space; the file is unstaged-only again"
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).expect("read worktree after hunk unstage"),
        "line 1\nline 2 changed\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\nline 11\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18 changed\nline 19\nline 20\n"
    );
    assert!(unstaged_both.revision > staged_both.revision);
}

#[tokio::test]
async fn hunk_stage_rejects_a_stale_fingerprint_or_missing_hunk_without_writing() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("notes.txt"), "alpha\nbeta\ngamma\n").expect("write base");
    run_git(repo, &["add", "notes.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("notes.txt"), "alpha\nBETA changed\ngamma\n").expect("modify notes");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before stale hunk staging");
    let diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the original diff");
    assert_eq!(diff.hunks.len(), 1);
    let stale_fingerprint = diff.diff_fingerprint();

    let error = service
        .unstage_hunk(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            0,
            &stale_fingerprint,
        )
        .await
        .expect_err("a file without staged changes cannot have a hunk unstaged");
    assert_eq!(error.code(), "invalid_input");

    fs::write(
        repo.join("notes.txt"),
        "alpha\nBETA changed externally\ngamma\n",
    )
    .expect("change worktree content without changing status flags");
    let error = service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            0,
            &stale_fingerprint,
        )
        .await
        .expect_err("a changed worktree diff must reject the remembered fingerprint");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "notes.txt"]).is_empty());
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).expect("read changed worktree"),
        "alpha\nBETA changed externally\ngamma\n"
    );

    let fresh = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the fresh diff");
    assert_ne!(fresh.diff_fingerprint(), stale_fingerprint);
    let error = service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            99,
            &fresh.diff_fingerprint(),
        )
        .await
        .expect_err("a missing hunk index must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "notes.txt"]).is_empty());

    let staged = service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            0,
            &fresh.diff_fingerprint(),
        )
        .await
        .expect("the refreshed fingerprint stages the current hunk");
    assert!(
        staged
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && !file.unstaged)
    );
    assert!(
        git_stdout(
            repo,
            &["diff", "--cached", "--unified=0", "--", "notes.txt"]
        )
        .contains("+BETA changed externally")
    );
}

#[tokio::test]
async fn hunk_stage_preserves_crlf_and_no_newline_diff_bytes() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("crlf.txt"), b"first\r\nsecond\r\nthird").expect("write CRLF base");
    run_git(repo, &["add", "crlf.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("crlf.txt"), b"first\r\nSECOND\r\nthird").expect("modify CRLF file");

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open CRLF fixture");
    let diff = service
        .get_file_diff(&opened.repository_id, "crlf.txt", None, false)
        .await
        .expect("read CRLF diff");
    assert!(!diff.is_binary);
    assert_eq!(diff.hunks.len(), 1);
    let fingerprint = diff.diff_fingerprint();
    service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "crlf.txt",
            0,
            &fingerprint,
        )
        .await
        .expect("stage the CRLF hunk");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "crlf.txt"]),
        "M  crlf.txt"
    );
    assert!(git_stdout(repo, &["diff", "--unified=0", "--", "crlf.txt"]).is_empty());
    assert!(
        git_stdout(repo, &["diff", "--cached", "--unified=0", "--", "crlf.txt"])
            .contains("+SECOND")
    );
    assert_eq!(
        git_stdout(repo, &["show", ":crlf.txt"]),
        "first\r\nSECOND\r\nthird",
        "the index blob preserves CRLF bytes and the missing final newline"
    );
}

#[tokio::test]
async fn hunk_staging_rejects_binary_and_added_entries() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("bin.dat"), b"\0base\xff").expect("write base binary");
    run_git(repo, &["add", "bin.dat"]);
    run_git(repo, &["commit", "-q", "-m", "base binary"]);
    fs::write(repo.join("bin.dat"), b"\0changed\xfe").expect("modify binary");
    fs::write(repo.join("added.txt"), "new line\n").expect("write added file");
    run_git(repo, &["add", "added.txt"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open binary/added fixture");
    let binary_diff = service
        .get_file_diff(&opened.repository_id, "bin.dat", None, false)
        .await
        .expect("read binary diff");
    assert!(binary_diff.is_binary);
    assert!(binary_diff.hunks.is_empty());
    let error = service
        .stage_hunk(
            &opened.repository_id,
            opened.revision,
            "bin.dat",
            0,
            &binary_diff.diff_fingerprint(),
        )
        .await
        .expect_err("binary modified files do not support hunk staging");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "bin.dat",
            &[DiffLineSelection {
                hunk_index: 0,
                line_index: 0,
            }],
            &binary_diff.diff_fingerprint(),
        )
        .await
        .expect_err("binary modified files do not support line staging");
    assert_eq!(error.code(), "invalid_input");
    let added_diff = service
        .get_file_diff(&opened.repository_id, "added.txt", None, true)
        .await
        .expect("read staged added-file diff");
    assert!(!added_diff.hunks.is_empty());
    let error = service
        .unstage_hunk(
            &opened.repository_id,
            opened.revision,
            "added.txt",
            0,
            &added_diff.diff_fingerprint(),
        )
        .await
        .expect_err("added files are outside the modified-text hunk slice");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .unstage_lines(
            &opened.repository_id,
            opened.revision,
            "added.txt",
            &[DiffLineSelection {
                hunk_index: 0,
                line_index: 0,
            }],
            &added_diff.diff_fingerprint(),
        )
        .await
        .expect_err("added files are outside the modified-text line slice");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "bin.dat"]).is_empty());
    assert!(
        git_stdout(repo, &["diff", "--cached", "--name-only"])
            .lines()
            .any(|path| path == "added.txt")
    );
}

#[tokio::test]
async fn staging_and_unstaging_selected_hunks_applies_only_the_selected_batch() {
    let directory = hunk_batch_fixture();
    let repo = directory.path();
    let worktree_before =
        fs::read_to_string(repo.join("notes.txt")).expect("read original worktree");
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before batch hunk staging");
    let diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read three-hunk diff");
    assert_eq!(diff.hunks.len(), 3);
    let fingerprint = diff.diff_fingerprint();

    let error = service
        .stage_hunks(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[0, 99],
            &fingerprint,
        )
        .await
        .expect_err("a mixed valid/invalid hunk batch must not apply");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "notes.txt"]).is_empty());

    let staged = service
        .stage_hunks(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[2, 0, 2],
            &fingerprint,
        )
        .await
        .expect("stage the first and third hunk using a deduplicated batch");
    assert!(
        staged
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && file.unstaged)
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(cached.contains("+line 2 changed"));
    assert!(cached.contains("+line 28 changed"));
    assert!(!cached.contains("+line 15 changed"));
    let unstaged = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged.contains("+line 15 changed"));
    assert!(!unstaged.contains("+line 2 changed"));
    assert!(!unstaged.contains("+line 28 changed"));
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );

    let error = service
        .stage_hunks(
            &opened.repository_id,
            staged.revision,
            "notes.txt",
            &[0],
            &fingerprint,
        )
        .await
        .expect_err("the old whole-diff fingerprint must be rejected after the batch");
    assert_eq!(error.code(), "invalid_input");

    let remaining = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the remaining unstaged diff");
    assert_eq!(remaining.hunks.len(), 1);
    let all_staged = service
        .stage_hunks(
            &opened.repository_id,
            staged.revision,
            "notes.txt",
            &[0],
            &remaining.diff_fingerprint(),
        )
        .await
        .expect("stage the remaining hunk");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M  notes.txt"
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(cached.contains("+line 2 changed"));
    assert!(cached.contains("+line 15 changed"));
    assert!(cached.contains("+line 28 changed"));
    assert!(git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]).is_empty());

    let staged_diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read the three-hunk staged diff");
    assert_eq!(staged_diff.hunks.len(), 3);
    let after_unstage = service
        .unstage_hunks(
            &opened.repository_id,
            all_staged.revision,
            "notes.txt",
            &[2, 0],
            &staged_diff.diff_fingerprint(),
        )
        .await
        .expect("unstage the first and third staged hunks");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    assert!(cached.contains("+line 15 changed"));
    assert!(!cached.contains("+line 2 changed"));
    assert!(!cached.contains("+line 28 changed"));
    let unstaged = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged.contains("+line 2 changed"));
    assert!(unstaged.contains("+line 28 changed"));
    assert!(!unstaged.contains("+line 15 changed"));

    let remaining_staged = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read the remaining staged hunk");
    assert_eq!(remaining_staged.hunks.len(), 1);
    let final_view = service
        .unstage_hunks(
            &opened.repository_id,
            after_unstage.revision,
            "notes.txt",
            &[0],
            &remaining_staged.diff_fingerprint(),
        )
        .await
        .expect("unstage the remaining hunk");
    assert!(
        git_stdout(
            repo,
            &["diff", "--cached", "--unified=0", "--", "notes.txt"]
        )
        .is_empty()
    );
    let unstaged = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    assert!(unstaged.contains("+line 2 changed"));
    assert!(unstaged.contains("+line 15 changed"));
    assert!(unstaged.contains("+line 28 changed"));
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M notes.txt"
    );
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).expect("read worktree after batch unstage"),
        worktree_before,
        "a multi-hunk stage/unstage cycle must never modify the worktree"
    );

    let fresh = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the final three-hunk diff");
    assert_eq!(fresh.hunks.len(), 3);
    let error = service
        .stage_hunks(
            &opened.repository_id,
            final_view.revision,
            "notes.txt",
            &[],
            &fresh.diff_fingerprint(),
        )
        .await
        .expect_err("an empty batch must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "notes.txt"]).is_empty());
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M notes.txt"
    );
}

#[tokio::test]
async fn staging_and_unstaging_selected_lines_changes_only_the_index() {
    let directory = hunk_batch_fixture();
    let repo = directory.path();
    let worktree_before =
        fs::read_to_string(repo.join("notes.txt")).expect("read original worktree");
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before line selection");
    let diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read three-hunk diff");
    assert_eq!(diff.hunks.len(), 3);
    let fingerprint = diff.diff_fingerprint();
    let add_line2 = selection_for_line(&diff, DiffLineKindView::Addition, "line 2 changed");
    let add_line28 = selection_for_line(&diff, DiffLineKindView::Addition, "line 28 changed");
    let delete_line15 = selection_for_line(&diff, DiffLineKindView::Deletion, "line 15");
    let context_line = selection_for_line(&diff, DiffLineKindView::Context, "line 1");

    let error = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[],
            &fingerprint,
        )
        .await
        .expect_err("an empty line batch must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[DiffLineSelection {
                hunk_index: 99,
                line_index: 0,
            }],
            &fingerprint,
        )
        .await
        .expect_err("an out-of-range hunk must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[DiffLineSelection {
                hunk_index: 0,
                line_index: 99,
            }],
            &fingerprint,
        )
        .await
        .expect_err("an out-of-range line must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[context_line],
            &fingerprint,
        )
        .await
        .expect_err("a context line must not be selectable");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(repo, &["diff", "--cached", "--", "notes.txt"]).is_empty());

    let partial = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "notes.txt",
            &[add_line28, delete_line15, add_line2, add_line2],
            &fingerprint,
        )
        .await
        .expect("stage a deduplicated out-of-order line batch");
    assert!(
        partial
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && file.unstaged)
    );
    let mut expected_index: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
    expected_index.insert(2, "line 2 changed".into());
    let line15 = expected_index
        .iter()
        .position(|line| line == "line 15")
        .expect("base line 15");
    expected_index.remove(line15);
    let line28 = expected_index
        .iter()
        .position(|line| line == "line 28")
        .expect("base line 28");
    expected_index.insert(line28 + 1, "line 28 changed".into());
    assert_eq!(
        git_stdout(repo, &["show", ":notes.txt"]),
        expected_index.join("\n"),
        "stage keeps unselected deletions, omits unselected additions, and inserts selected additions after the old line"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    let cached_lines: Vec<&str> = cached.lines().collect();
    assert!(cached_lines.contains(&"+line 2 changed"));
    assert!(cached_lines.contains(&"-line 15"));
    assert!(cached_lines.contains(&"+line 28 changed"));
    assert!(!cached_lines.contains(&"-line 2"));
    assert!(!cached_lines.contains(&"+line 15 changed"));
    assert!(!cached_lines.contains(&"-line 28"));

    let remaining = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, false)
        .await
        .expect("read the remaining unstaged diff");
    let mut remaining_selections = Vec::new();
    for (hunk_index, hunk) in remaining.hunks.iter().enumerate() {
        for (line_index, line) in hunk.lines.iter().enumerate() {
            if matches!(
                line.kind,
                DiffLineKindView::Addition | DiffLineKindView::Deletion
            ) {
                remaining_selections.push(DiffLineSelection {
                    hunk_index,
                    line_index,
                });
            }
        }
    }
    assert_eq!(remaining_selections.len(), 3);
    let index_before_stale = git_stdout(repo, &["show", ":notes.txt"]);
    let error = service
        .stage_lines(
            &opened.repository_id,
            partial.revision,
            "notes.txt",
            &remaining_selections,
            &fingerprint,
        )
        .await
        .expect_err("the old whole-diff fingerprint must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        git_stdout(repo, &["show", ":notes.txt"]),
        index_before_stale,
        "a stale fingerprint must not write the index"
    );

    let fully_staged = service
        .stage_lines(
            &opened.repository_id,
            partial.revision,
            "notes.txt",
            &remaining_selections,
            &remaining.diff_fingerprint(),
        )
        .await
        .expect("stage every remaining changed line");
    assert!(
        fully_staged
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && !file.unstaged)
    );
    assert!(git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]).is_empty());
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "M  notes.txt"
    );

    let staged_diff = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read the fully staged diff");
    assert_eq!(staged_diff.hunks.len(), 3);
    let staged_add_line2 =
        selection_for_line(&staged_diff, DiffLineKindView::Addition, "line 2 changed");
    let staged_delete_line15 =
        selection_for_line(&staged_diff, DiffLineKindView::Deletion, "line 15");
    let unstaged_partial = service
        .unstage_lines(
            &opened.repository_id,
            fully_staged.revision,
            "notes.txt",
            &[staged_delete_line15, staged_add_line2],
            &staged_diff.diff_fingerprint(),
        )
        .await
        .expect("unstage one added line and one deletion line");
    assert!(
        unstaged_partial
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && file.unstaged)
    );
    let mut expected_after_unstage: Vec<String> =
        (1..=30).map(|line| format!("line {line}")).collect();
    let line2 = expected_after_unstage
        .iter()
        .position(|line| line == "line 2")
        .expect("base line 2");
    expected_after_unstage.remove(line2);
    let line15 = expected_after_unstage
        .iter()
        .position(|line| line == "line 15")
        .expect("base line 15");
    expected_after_unstage.insert(line15 + 1, "line 15 changed".into());
    let line28 = expected_after_unstage
        .iter()
        .position(|line| line == "line 28")
        .expect("base line 28");
    expected_after_unstage[line28] = "line 28 changed".into();
    assert_eq!(
        git_stdout(repo, &["show", ":notes.txt"]),
        expected_after_unstage.join("\n"),
        "unstage removes the selected addition, restores the selected deletion, and keeps the other staged changes"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "notes.txt"]),
        "MM notes.txt"
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    let cached_lines: Vec<&str> = cached.lines().collect();
    assert!(cached_lines.contains(&"-line 2"));
    assert!(cached_lines.contains(&"+line 15 changed"));
    assert!(cached_lines.contains(&"-line 28"));
    assert!(cached_lines.contains(&"+line 28 changed"));
    assert!(!cached_lines.contains(&"+line 2 changed"));
    assert!(!cached_lines.contains(&"-line 15"));
    let unstaged = git_stdout(repo, &["diff", "--unified=0", "--", "notes.txt"]);
    let unstaged_lines: Vec<&str> = unstaged.lines().collect();
    assert!(unstaged_lines.contains(&"+line 2 changed"));
    assert!(unstaged_lines.contains(&"-line 15"));

    let staged_after_unstage = service
        .get_file_diff(&opened.repository_id, "notes.txt", None, true)
        .await
        .expect("read staged diff after partial unstage");
    let staged_delete_line28 =
        selection_for_line(&staged_after_unstage, DiffLineKindView::Deletion, "line 28");
    let staged_add_line28 = selection_for_line(
        &staged_after_unstage,
        DiffLineKindView::Addition,
        "line 28 changed",
    );
    let after_both = service
        .unstage_lines(
            &opened.repository_id,
            unstaged_partial.revision,
            "notes.txt",
            &[staged_add_line28, staged_delete_line28],
            &staged_after_unstage.diff_fingerprint(),
        )
        .await
        .expect("unstage both sides of a replacement hunk by selecting both lines");
    assert!(
        after_both
            .files
            .iter()
            .any(|file| file.path == "notes.txt" && file.staged && file.unstaged)
    );
    let cached = git_stdout(
        repo,
        &["diff", "--cached", "--unified=0", "--", "notes.txt"],
    );
    let cached_lines: Vec<&str> = cached.lines().collect();
    assert!(cached_lines.contains(&"-line 2"));
    assert!(cached_lines.contains(&"+line 15 changed"));
    assert!(!cached.contains("line 28"));
    assert_eq!(
        fs::read_to_string(repo.join("notes.txt")).expect("read final worktree"),
        worktree_before,
        "line-level stage/unstage must never modify the worktree"
    );
}

#[tokio::test]
async fn line_staging_preserves_crlf_and_rejects_unselected_no_newline_boundaries() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("crlf.txt"), b"first\r\nsecond\r\nthird").expect("write CRLF base");
    run_git(repo, &["add", "crlf.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    fs::write(repo.join("crlf.txt"), b"first\r\nSECOND\r\nthird").expect("modify CRLF file");
    let crlf_worktree =
        fs::read(repo.join("crlf.txt")).expect("read CRLF worktree before line staging");
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open CRLF line fixture");
    let diff = service
        .get_file_diff(&opened.repository_id, "crlf.txt", None, false)
        .await
        .expect("read CRLF diff");
    assert_eq!(diff.hunks.len(), 1);
    let addition = selection_for_line(&diff, DiffLineKindView::Addition, "SECOND");
    let note = selection_for_line(
        &diff,
        DiffLineKindView::Note,
        "\\ No newline at end of file",
    );
    let context = selection_for_line(&diff, DiffLineKindView::Context, "first");
    let fingerprint = diff.diff_fingerprint();
    for (selection, label) in [(note, "newline note"), (context, "context line")] {
        let error = service
            .stage_lines(
                &opened.repository_id,
                opened.revision,
                "crlf.txt",
                &[selection],
                &fingerprint,
            )
            .await
            .expect_err("only changed lines may be selected");
        assert_eq!(error.code(), "invalid_input", "{label}");
    }

    let staged_crlf = service
        .stage_lines(
            &opened.repository_id,
            opened.revision,
            "crlf.txt",
            &[addition],
            &fingerprint,
        )
        .await
        .expect("stage only the CRLF addition, keeping the unselected deletion");
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1", "--", "crlf.txt"]),
        "MM crlf.txt"
    );
    assert_eq!(
        git_stdout(repo, &["show", ":crlf.txt"]),
        "first\r\nsecond\r\nSECOND\r\nthird",
        "the staged CRLF bytes and the missing final newline are preserved"
    );
    assert_eq!(
        fs::read(repo.join("crlf.txt")).expect("read CRLF worktree after staging"),
        crlf_worktree
    );
    let staged_diff = service
        .get_file_diff(&opened.repository_id, "crlf.txt", None, true)
        .await
        .expect("read staged CRLF diff");
    let staged_addition = selection_for_line(&staged_diff, DiffLineKindView::Addition, "SECOND");
    service
        .unstage_lines(
            &opened.repository_id,
            staged_crlf.revision,
            "crlf.txt",
            &[staged_addition],
            &staged_diff.diff_fingerprint(),
        )
        .await
        .expect("unstage only that CRLF addition");
    assert!(git_stdout(repo, &["diff", "--cached", "--unified=0", "--", "crlf.txt"]).is_empty());
    assert_eq!(
        git_stdout(repo, &["show", ":crlf.txt"]),
        "first\r\nsecond\r\nthird",
        "unstaging the selected addition restores the original CRLF blob"
    );
    assert_eq!(
        fs::read(repo.join("crlf.txt")).expect("read final CRLF worktree"),
        crlf_worktree
    );

    let boundary_directory = tempfile::tempdir().expect("temp directory");
    let boundary_repo = boundary_directory.path();
    init_test_repository(boundary_repo);
    fs::write(boundary_repo.join("boundary.txt"), b"first\nsecond")
        .expect("write base without final newline");
    run_git(boundary_repo, &["add", "boundary.txt"]);
    run_git(boundary_repo, &["commit", "-q", "-m", "base"]);
    fs::write(boundary_repo.join("boundary.txt"), b"first\nSECOND\n")
        .expect("replace the no-newline line");
    let boundary_service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let boundary = boundary_service
        .open_repository(boundary_repo)
        .await
        .expect("open no-newline boundary fixture");
    let boundary_diff = boundary_service
        .get_file_diff(&boundary.repository_id, "boundary.txt", None, false)
        .await
        .expect("read no-newline boundary diff");
    let boundary_addition =
        selection_for_line(&boundary_diff, DiffLineKindView::Addition, "SECOND");
    let boundary_deletion =
        selection_for_line(&boundary_diff, DiffLineKindView::Deletion, "second");
    let boundary_fingerprint = boundary_diff.diff_fingerprint();
    let error = boundary_service
        .stage_lines(
            &boundary.repository_id,
            boundary.revision,
            "boundary.txt",
            &[boundary_addition],
            &boundary_fingerprint,
        )
        .await
        .expect_err("adding a line after an unselected no-newline line is not representable");
    assert_eq!(error.code(), "invalid_input");
    assert!(git_stdout(boundary_repo, &["diff", "--cached", "--", "boundary.txt"]).is_empty());

    let staged_deletion = boundary_service
        .stage_lines(
            &boundary.repository_id,
            boundary.revision,
            "boundary.txt",
            &[boundary_deletion],
            &boundary_fingerprint,
        )
        .await
        .expect("staging the deletion alone is representable");
    let remaining_boundary = boundary_service
        .get_file_diff(&boundary.repository_id, "boundary.txt", None, false)
        .await
        .expect("read remaining no-newline addition");
    let remaining_addition =
        selection_for_line(&remaining_boundary, DiffLineKindView::Addition, "SECOND");
    let fully_staged_boundary = boundary_service
        .stage_lines(
            &boundary.repository_id,
            staged_deletion.revision,
            "boundary.txt",
            &[remaining_addition],
            &remaining_boundary.diff_fingerprint(),
        )
        .await
        .expect("stage the remaining addition after the old line is gone");
    let boundary_staged = boundary_service
        .get_file_diff(&boundary.repository_id, "boundary.txt", None, true)
        .await
        .expect("read full no-newline staged diff");
    let full_deletion = selection_for_line(&boundary_staged, DiffLineKindView::Deletion, "second");
    let full_addition = selection_for_line(&boundary_staged, DiffLineKindView::Addition, "SECOND");
    let error = boundary_service
        .unstage_lines(
            &boundary.repository_id,
            fully_staged_boundary.revision,
            "boundary.txt",
            &[full_deletion],
            &boundary_staged.diff_fingerprint(),
        )
        .await
        .expect_err("restoring a no-newline line before a staged addition is not representable");
    assert_eq!(error.code(), "invalid_input");
    boundary_service
        .unstage_lines(
            &boundary.repository_id,
            fully_staged_boundary.revision,
            "boundary.txt",
            &[full_addition],
            &boundary_staged.diff_fingerprint(),
        )
        .await
        .expect("unstaging only the added line remains representable");
}

#[tokio::test]
async fn interactive_rebase_todo_plan_lists_commits_and_rejects_invalid_plans() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open rebase stack for todo plan");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read interactive rebase plan");
    assert_eq!(
        plan.iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        vec!["feature 1", "feature 2", "feature 3"],
        "the plan is ordered oldest to newest"
    );
    let expected_oids = git_stdout(repo, &["rev-list", "--reverse", "main..HEAD"]);
    assert_eq!(
        plan.iter()
            .map(|commit| commit.oid.as_str())
            .collect::<Vec<_>>(),
        expected_oids.lines().collect::<Vec<_>>()
    );
    assert!(plan.iter().all(|commit| commit.parent_oids.len() == 1));

    for target in ["refs/heads/feature", "refs/heads/does-not-exist"] {
        let error = service
            .rebase_todo_plan(&opened.repository_id, target)
            .await
            .expect_err("the current branch and missing branches are invalid targets");
        assert_eq!(error.code(), "invalid_input");
    }

    let original_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &[],
        )
        .await
        .expect_err("an empty todo plan must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let all_pick = || {
        plan.iter()
            .map(|commit| todo_instruction(&commit.oid, RebaseTodoAction::Pick))
            .collect::<Vec<_>>()
    };
    let mut missing = all_pick();
    missing.pop();
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &missing,
        )
        .await
        .expect_err("a plan missing a commit must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let mut duplicate = all_pick();
    duplicate[1].commit_oid = duplicate[0].commit_oid.clone();
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &duplicate,
        )
        .await
        .expect_err("a duplicated commit id must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let mut fixup_first = all_pick();
    fixup_first[0].action = RebaseTodoAction::Fixup;
    fixup_first[1].action = RebaseTodoAction::Drop;
    fixup_first[2].action = RebaseTodoAction::Drop;
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &fixup_first,
        )
        .await
        .expect_err("fixup without a preceding kept commit must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let mut squash_first = all_pick();
    squash_first[0].action = RebaseTodoAction::Squash;
    squash_first[1].action = RebaseTodoAction::Drop;
    squash_first[2].action = RebaseTodoAction::Drop;
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &squash_first,
        )
        .await
        .expect_err("squash without a preceding kept commit must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), original_head);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());

    run_git(repo, &["merge", "--no-edit", "main"]);
    let merge_service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let merge_opened = merge_service
        .open_repository(repo)
        .await
        .expect("open merged history for todo validation");
    let error = merge_service
        .rebase_todo_plan(&merge_opened.repository_id, "refs/heads/main")
        .await
        .expect_err("a range containing a merge commit is outside the linear todo slice");
    assert_eq!(error.code(), "invalid_input");
}

#[tokio::test]
async fn interactive_rebase_todo_reorders_and_drops_commits() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before reordering rebase");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan before reordering");
    assert_eq!(plan.len(), 3);
    let todo = vec![
        todo_instruction(&plan[1].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Drop),
    ];
    let completed = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("reordered interactive rebase completes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 1\nfeature 2\nmain change\nbase",
        "feature 2 is replayed first, feature 1 second, and feature 3 is dropped"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert!(repo.join("feature-1.txt").is_file());
    assert!(repo.join("feature-2.txt").is_file());
    assert!(!repo.join("feature-3.txt").exists());
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
}

#[tokio::test]
async fn interactive_rebase_todo_fixup_folds_the_previous_commit() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before fixup rebase");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan before fixup");
    assert_eq!(plan.len(), 3);
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Fixup),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let completed = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("fixup interactive rebase completes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature 3\nfeature 1\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["show", "HEAD~1:feature-2.txt"]),
        "feature 2",
        "the fixup commit's tree change is folded into feature 1"
    );
    assert_eq!(
        git_stdout(repo, &["show", "HEAD:feature-3.txt"]),
        "feature 3"
    );
}

#[tokio::test]
async fn interactive_rebase_todo_passes_the_selected_empty_mode() {
    let directory = rebase_empty_mode_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open empty-mode fixture for Keep");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read empty-mode plan");
    assert_eq!(
        plan.iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        vec!["feature same change", "feature later"]
    );
    let todo = plan
        .iter()
        .map(|commit| todo_instruction(&commit.oid, RebaseTodoAction::Pick))
        .collect::<Vec<_>>();
    let completed = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Keep,
            &todo,
        )
        .await
        .expect("Keep-mode interactive rebase completes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert_eq!(
        git_stdout(repo, &["log", "--format=%s"]),
        "feature later\nfeature same change\nmain same change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD~1^{tree}"]),
        git_stdout(repo, &["rev-parse", "HEAD~2^{tree}"]),
        "the kept clean cherry-pick is an empty commit"
    );

    let stop_directory = rebase_empty_mode_fixture();
    let stop_repo = stop_directory.path();
    let stop_service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let stop_opened = stop_service
        .open_repository(stop_repo)
        .await
        .expect("open empty-mode fixture for Stop");
    let stop_plan = stop_service
        .rebase_todo_plan(&stop_opened.repository_id, "refs/heads/main")
        .await
        .expect("read Stop-mode plan");
    let stop_todo = stop_plan
        .iter()
        .map(|commit| todo_instruction(&commit.oid, RebaseTodoAction::Pick))
        .collect::<Vec<_>>();
    let paused = stop_service
        .rebase_interactive(
            &stop_opened.repository_id,
            stop_opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Stop,
            &stop_todo,
        )
        .await
        .expect("Stop mode returns the paused view rather than a failed start");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    let pause = paused.rebase_pause.as_ref().expect("empty stop pause");
    assert_eq!(pause.kind, RebasePauseKindView::EmptyCommit);
    assert_eq!(pause.subject.as_deref(), Some("feature same change"));
    assert!(paused.branch.detached);
    assert!(paused.files.is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_reword_and_edit_stops_resume_with_the_todo_state() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open before reword/edit interactive rebase");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan for reword/edit");
    assert_eq!(plan.len(), 3);
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Reword),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Edit),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Reword),
    ];
    let first_pause = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a reword stop is a normal paused interactive start");
    assert_eq!(first_pause.operation, Some(RepositoryOperationView::Rebase));
    let first_pause_detail = first_pause
        .rebase_pause
        .as_ref()
        .expect("first reword pause detail");
    assert_eq!(first_pause_detail.kind, RebasePauseKindView::Reword);
    assert_eq!(first_pause_detail.subject.as_deref(), Some("feature 1"));
    assert_eq!(first_pause_detail.message.as_deref(), Some("feature 1"));
    assert!(first_pause.branch.detached);
    assert!(first_pause.files.is_empty());

    let edit_pause = service
        .reword_paused_commit(&opened.repository_id, first_pause.revision, "First reword")
        .await
        .expect("apply the first reword and stop at edit");
    assert_eq!(edit_pause.operation, Some(RepositoryOperationView::Rebase));
    assert_eq!(
        edit_pause.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Edit)
    );
    assert!(edit_pause.files.is_empty());

    let second_reword_pause = service
        .continue_operation(&opened.repository_id, edit_pause.revision)
        .await
        .expect("continuing from edit stops at the next reword without being an error");
    assert_eq!(
        second_reword_pause.operation,
        Some(RepositoryOperationView::Rebase)
    );
    let second_reword = second_reword_pause
        .rebase_pause
        .as_ref()
        .expect("second reword pause detail");
    assert_eq!(second_reword.kind, RebasePauseKindView::Reword);
    assert_eq!(second_reword.subject.as_deref(), Some("feature 3"));
    assert_eq!(second_reword.message.as_deref(), Some("feature 3"));

    let completed = service
        .reword_paused_commit(
            &opened.repository_id,
            second_reword_pause.revision,
            "Third reword",
        )
        .await
        .expect("apply the second reword and finish");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "Third reword\nfeature 2\nFirst reword\nmain change"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
}

#[tokio::test]
async fn interactive_rebase_todo_squash_pauses_for_separated_groups_and_uses_custom_messages() {
    let directory = rebase_squash_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open squash fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read squash plan");
    assert_eq!(
        plan.iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        vec!["feature 1", "feature 2", "feature 3", "feature 4"]
    );
    let first_author = git_stdout(
        repo,
        &["show", "-s", "--format=%an <%ae>|%aI", plan[0].oid.as_str()],
    );
    let third_author = git_stdout(
        repo,
        &["show", "-s", "--format=%an <%ae>|%aI", plan[2].oid.as_str()],
    );
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Squash),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[3].oid, RebaseTodoAction::Squash),
    ];
    let first = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("the first squash message stop is a normal paused start");
    assert_eq!(first.operation, Some(RepositoryOperationView::Rebase));
    assert!(first.branch.detached);
    assert_eq!(
        first
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.staged, file.unstaged))
            .collect::<Vec<_>>(),
        vec![("feature-2.txt", true, false)],
        "the second commit's changes are staged for the squash combination"
    );
    let first_pause = first.rebase_pause.as_ref().expect("first squash pause");
    assert_eq!(first_pause.kind, RebasePauseKindView::Squash);
    assert_eq!(first_pause.subject.as_deref(), Some("feature 1"));
    assert_eq!(
        first_pause.commit_oid.as_deref(),
        Some(plan[1].oid.as_str()),
        "the stopped-sha identifies the commit being folded"
    );
    let first_message = first_pause
        .message
        .as_deref()
        .expect("Git prepared the combined squash message");
    assert!(first_message.starts_with("# This is a combination of 2 commits."));
    assert!(first_message.contains("feature 1"));
    assert!(first_message.contains("feature 2"));
    assert_eq!(
        git_stdout(repo, &["log", "-3", "--format=%s"]),
        "feature 1\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1"]),
        "A  feature-2.txt"
    );

    let paused_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let error = service
        .squash_paused_commit(&opened.repository_id, first.revision, " \n\t")
        .await
        .expect_err("a whitespace-only squash message must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .reword_paused_commit(&opened.repository_id, first.revision, "not a reword stop")
        .await
        .expect_err("the reword-only message path must reject a squash pause");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .skip_operation(&opened.repository_id, first.revision)
        .await
        .expect_err("Skip must be unavailable at a squash pause");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        paused_head,
        "rejected squash actions must not touch Git"
    );

    let second = service
        .squash_paused_commit(
            &opened.repository_id,
            first.revision,
            "Combined one and two\n\nFirst squash body",
        )
        .await
        .expect("applying the first squash message stops at the next separated squash");
    assert_eq!(second.operation, Some(RepositoryOperationView::Rebase));
    assert!(second.branch.detached);
    assert_eq!(
        second
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.staged))
            .collect::<Vec<_>>(),
        vec![("feature-4.txt", true)]
    );
    let second_pause = second
        .rebase_pause
        .as_ref()
        .expect("second squash pause detail");
    assert_eq!(second_pause.kind, RebasePauseKindView::Squash);
    assert_eq!(second_pause.subject.as_deref(), Some("feature 3"));
    assert_eq!(
        second_pause.commit_oid.as_deref(),
        Some(plan[3].oid.as_str())
    );
    let second_message = second_pause
        .message
        .as_deref()
        .expect("Git prepared the second combined message");
    assert!(second_message.starts_with("# This is a combination of 2 commits."));
    assert!(second_message.contains("feature 3"));
    assert!(second_message.contains("feature 4"));
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nCombined one and two\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1"]),
        "A  feature-4.txt"
    );

    let completed = service
        .squash_paused_commit(
            &opened.repository_id,
            second.revision,
            "Combined three and four\n\nSecond squash body",
        )
        .await
        .expect("the second squash message completes the rebase");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "Combined three and four\nCombined one and two\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%B"]),
        "Combined three and four\n\nSecond squash body"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an <%ae>|%aI"]),
        third_author,
        "the second squash preserves the first commit of its own group"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an <%ae>|%aI", "HEAD~1"]),
        first_author,
        "the first squash preserves the first commit of its group"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    for index in 1..=4 {
        assert_eq!(
            git_stdout(repo, &["show", &format!("HEAD:feature-{index}.txt")]),
            format!("feature {index}")
        );
    }
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_exec_runs_command_after_selected_commit() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let original_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open exec fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan for exec");
    assert_eq!(plan.len(), 3);
    let mut all_pick = plan
        .iter()
        .map(|commit| todo_instruction(&commit.oid, RebaseTodoAction::Pick))
        .collect::<Vec<_>>();

    all_pick[1].action = RebaseTodoAction::PickAndExec;
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &all_pick,
        )
        .await
        .expect_err("an exec instruction without a command must be rejected");
    assert_eq!(error.code(), "invalid_input");
    all_pick[1].exec_command = Some(" \n\t".into());
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &all_pick,
        )
        .await
        .expect_err("a whitespace-only exec command must be rejected");
    assert_eq!(error.code(), "invalid_input");
    all_pick[1].exec_command = Some("git status\npick deadbeef".into());
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &all_pick,
        )
        .await
        .expect_err("a multiline exec command must be rejected to prevent todo injection");
    assert_eq!(error.code(), "invalid_input");
    let mut stray_command = plan
        .iter()
        .map(|commit| todo_instruction(&commit.oid, RebaseTodoAction::Pick))
        .collect::<Vec<_>>();
    stray_command[1].exec_command = Some("git status".into());
    let error = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &stray_command,
        )
        .await
        .expect_err("a command on a non-exec instruction must be rejected");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), original_head);
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");

    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_exec_instruction(&plan[1].oid, "  git branch ghd-exec-marker  "),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let completed = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a successful exec command lets the rebase complete");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/ghd-exec-marker"]),
        git_stdout(repo, &["rev-parse", "HEAD~1"]),
        "the exec command must run after feature 2 and before feature 3 is replayed"
    );
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_exec_failure_pauses_and_continue_resumes() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open failing exec fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read failing exec plan");
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_exec_instruction(&plan[1].oid, "false"),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let paused = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("an exec failure pause is published as a paused repository view");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(paused.branch.detached);
    assert!(paused.files.is_empty());
    let pause = paused
        .rebase_pause
        .as_ref()
        .expect("exec failure pause detail");
    assert_eq!(pause.kind, RebasePauseKindView::ExecFailed);
    assert_eq!(pause.subject.as_deref(), Some("false"));
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 2\nfeature 1\nmain change\nbase",
        "the commits before the failed exec are applied and the next pick has not run"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    let paused_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let error = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect_err("Skip must be unavailable at an exec failure pause");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), paused_head);

    let completed = service
        .continue_operation(&opened.repository_id, paused.revision)
        .await
        .expect("Continue resumes at the next todo instruction after an exec failure");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_fixup_with_message_pauses_and_uses_custom_messages() {
    let directory = rebase_squash_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open fixup -c fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan for fixup -c");
    assert_eq!(plan.len(), 4);
    let first_author = git_stdout(
        repo,
        &["show", "-s", "--format=%an <%ae>|%aI", plan[0].oid.as_str()],
    );
    let third_author = git_stdout(
        repo,
        &["show", "-s", "--format=%an <%ae>|%aI", plan[2].oid.as_str()],
    );
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::FixupWithMessage),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[3].oid, RebaseTodoAction::FixupWithMessage),
    ];
    let first = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("the first fixup -c message stop is a normal paused start");
    assert_eq!(first.operation, Some(RepositoryOperationView::Rebase));
    assert!(first.branch.detached);
    assert_eq!(
        first
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.staged, file.unstaged))
            .collect::<Vec<_>>(),
        vec![("feature-2.txt", true, false)],
        "the fixup commit's changes are staged for the combination"
    );
    let first_pause = first.rebase_pause.as_ref().expect("first fixup -c pause");
    assert_eq!(first_pause.kind, RebasePauseKindView::FixupMessage);
    assert_eq!(first_pause.subject.as_deref(), Some("feature 2"));
    assert_eq!(
        first_pause.commit_oid.as_deref(),
        Some(plan[1].oid.as_str())
    );
    let first_message = first_pause
        .message
        .as_deref()
        .expect("Git prepared the fixup -c message");
    assert!(first_message.starts_with("# This is a combination of 2 commits."));
    assert!(first_message.contains("# The 1st commit message will be skipped:"));
    assert!(first_message.contains("# feature 1"));
    assert!(first_message.contains("feature 2"));
    assert_eq!(
        git_stdout(repo, &["log", "-3", "--format=%s"]),
        "feature 1\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1"]),
        "A  feature-2.txt"
    );

    let paused_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let error = service
        .fixup_message_paused_commit(&opened.repository_id, first.revision, " \n\t")
        .await
        .expect_err("a whitespace-only fixup -c message must be rejected");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .squash_paused_commit(&opened.repository_id, first.revision, "not a squash stop")
        .await
        .expect_err("the squash-only message path must reject a fixup -c pause");
    assert_eq!(error.code(), "invalid_input");
    let error = service
        .skip_operation(&opened.repository_id, first.revision)
        .await
        .expect_err("Skip must be unavailable at a fixup -c pause");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "HEAD"]),
        paused_head,
        "rejected fixup -c actions must not touch Git"
    );

    let second = service
        .fixup_message_paused_commit(
            &opened.repository_id,
            first.revision,
            "Fixup message for two\n\nCustom fixup body",
        )
        .await
        .expect("applying the first fixup -c message stops at the next one");
    assert_eq!(second.operation, Some(RepositoryOperationView::Rebase));
    assert!(second.branch.detached);
    assert_eq!(
        second
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.staged))
            .collect::<Vec<_>>(),
        vec![("feature-4.txt", true)]
    );
    let second_pause = second.rebase_pause.as_ref().expect("second fixup -c pause");
    assert_eq!(second_pause.kind, RebasePauseKindView::FixupMessage);
    assert_eq!(second_pause.subject.as_deref(), Some("feature 4"));
    assert_eq!(
        second_pause.commit_oid.as_deref(),
        Some(plan[3].oid.as_str())
    );
    let second_message = second_pause
        .message
        .as_deref()
        .expect("Git prepared the second fixup -c message");
    assert!(second_message.starts_with("# This is a combination of 2 commits."));
    assert!(second_message.contains("# feature 3"));
    assert!(second_message.contains("feature 4"));
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nFixup message for two\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1"]),
        "A  feature-4.txt"
    );

    let completed = service
        .fixup_message_paused_commit(
            &opened.repository_id,
            second.revision,
            "Fixup message for four\n\nFinal fixup body",
        )
        .await
        .expect("the second fixup -c message completes the rebase");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "Fixup message for four\nFixup message for two\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%B"]),
        "Fixup message for four\n\nFinal fixup body"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an <%ae>|%aI"]),
        third_author,
        "each fixup -c preserves the first commit of its own group"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an <%ae>|%aI", "HEAD~1"]),
        first_author
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    for index in 1..=4 {
        assert_eq!(
            git_stdout(repo, &["show", &format!("HEAD:feature-{index}.txt")]),
            format!("feature {index}")
        );
    }
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_fixup_with_message_conflict_resumes_to_message_pause() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base conflict file");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature-1.txt"), "feature 1\n").expect("write first feature commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 1"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write conflicting fixup commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 2 conflict"]);
    fs::write(repo.join("feature-3.txt"), "feature 3\n").expect("write trailing feature commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 3"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write conflicting main change");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open fixup -c conflict fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read fixup -c conflict plan");
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::FixupWithMessage),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let conflicted = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a conflict on a fixup -c step is a normal paused start");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Rebase));
    assert_eq!(
        conflicted.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Conflict)
    );
    assert_eq!(
        conflicted
            .files
            .iter()
            .filter(|file| file.conflicted)
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["conflict.txt"]
    );
    assert_eq!(
        conflicted
            .rebase_pause
            .as_ref()
            .and_then(|pause| pause.message.as_deref())
            .map(|message| message.contains("feature 2 conflict")),
        Some(true),
        "the paused message is the prepared fixup -c combination"
    );

    fs::write(repo.join("conflict.txt"), "resolved\n").expect("write conflict resolution");
    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, conflicted.revision, "conflict.txt")
        .await
        .expect("stage the fixup -c conflict resolution");
    assert_eq!(resolved.operation, Some(RepositoryOperationView::Rebase));
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    assert!(
        resolved
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.staged)
    );
    let fixup_pause = resolved
        .rebase_pause
        .as_ref()
        .expect("resolved conflict must expose the fixup -c message pause");
    assert_eq!(fixup_pause.kind, RebasePauseKindView::FixupMessage);
    assert_eq!(fixup_pause.subject.as_deref(), Some("feature 2 conflict"));
    let prepared_message = fixup_pause
        .message
        .as_deref()
        .expect("resolved fixup -c pause has the prepared message");
    assert!(prepared_message.contains("feature 2 conflict"));
    assert!(prepared_message.contains("# feature 1"));

    let completed = service
        .fixup_message_paused_commit(
            &opened.repository_id,
            resolved.revision,
            "Fixup with resolved conflict",
        )
        .await
        .expect("applying the fixup -c message commits the resolution and finishes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nFixup with resolved conflict\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["show", "HEAD~1:conflict.txt"]),
        "resolved"
    );
    assert_eq!(
        git_stdout(repo, &["show", "HEAD~1:feature-1.txt"]),
        "feature 1"
    );
    assert_eq!(
        git_stdout(repo, &["show", "HEAD:feature-3.txt"]),
        "feature 3"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read resolved worktree file"),
        "resolved\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_squash_groups_consecutive_squashes_into_one_message_pause() {
    let directory = rebase_squash_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open consecutive squash fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read consecutive squash plan");
    assert_eq!(plan.len(), 4);
    let first_author = git_stdout(
        repo,
        &["show", "-s", "--format=%an <%ae>|%aI", plan[0].oid.as_str()],
    );
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Squash),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Squash),
        todo_instruction(&plan[3].oid, RebaseTodoAction::Squash),
    ];
    let paused = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("Git groups consecutive squashes into one message-edit pause");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(paused.branch.detached);
    assert_eq!(
        paused
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.staged, file.unstaged))
            .collect::<Vec<_>>(),
        vec![("feature-4.txt", true, false)],
        "only the last commit of the consecutive squash group remains staged"
    );
    let pause = paused.rebase_pause.as_ref().expect("grouped squash pause");
    assert_eq!(pause.kind, RebasePauseKindView::Squash);
    assert_eq!(pause.subject.as_deref(), Some("feature 1"));
    assert_eq!(pause.commit_oid.as_deref(), Some(plan[3].oid.as_str()));
    let message = pause
        .message
        .as_deref()
        .expect("Git prepared the grouped combined message");
    assert!(message.starts_with("# This is a combination of 4 commits."));
    for subject in ["feature 1", "feature 2", "feature 3", "feature 4"] {
        assert!(
            message.contains(subject),
            "the grouped message must contain {subject}:\n{message}"
        );
    }
    assert_eq!(
        git_stdout(repo, &["show", "HEAD:feature-3.txt"]),
        "feature 3",
        "Git already folded the earlier squash steps into the temporary HEAD"
    );
    assert_eq!(
        git_stdout(repo, &["status", "--porcelain=v1"]),
        "A  feature-4.txt"
    );

    let completed = service
        .squash_paused_commit(
            &opened.repository_id,
            paused.revision,
            "Combined all four\n\nOne grouped squash body",
        )
        .await
        .expect("one custom message completes the grouped squash steps");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-3", "--format=%s"]),
        "Combined all four\nmain change\nbase"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%B"]),
        "Combined all four\n\nOne grouped squash body"
    );
    assert_eq!(
        git_stdout(repo, &["log", "-1", "--format=%an <%ae>|%aI"]),
        first_author,
        "the grouped squash preserves the first commit's author and author date"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "3");
    for index in 1..=4 {
        assert_eq!(
            git_stdout(repo, &["show", &format!("HEAD:feature-{index}.txt")]),
            format!("feature {index}")
        );
    }
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_squash_conflict_resumes_to_message_pause() {
    let directory = tempfile::tempdir().expect("temp directory");
    let repo = directory.path();
    init_test_repository(repo);
    fs::write(repo.join("conflict.txt"), "base\n").expect("write base conflict file");
    run_git(repo, &["add", "conflict.txt"]);
    run_git(repo, &["commit", "-q", "-m", "base"]);
    run_git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature-1.txt"), "feature 1\n").expect("write first feature commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 1"]);
    fs::write(repo.join("conflict.txt"), "feature\n").expect("write conflicting squash commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 2 conflict"]);
    fs::write(repo.join("feature-3.txt"), "feature 3\n").expect("write trailing feature commit");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "feature 3"]);
    run_git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("conflict.txt"), "main\n").expect("write conflicting main change");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", "main change"]);
    run_git(repo, &["checkout", "-q", "feature"]);

    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open squash conflict fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read squash conflict plan");
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Squash),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let conflicted = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a conflict on a squash step is a normal paused start");
    assert_eq!(conflicted.operation, Some(RepositoryOperationView::Rebase));
    assert_eq!(
        conflicted.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Conflict)
    );
    assert_eq!(
        conflicted
            .files
            .iter()
            .filter(|file| file.conflicted)
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["conflict.txt"]
    );
    assert_eq!(
        conflicted
            .rebase_pause
            .as_ref()
            .and_then(|pause| pause.message.as_deref())
            .map(|message| message.contains("feature 2 conflict")),
        Some(true),
        "the paused message is the prepared squash combination"
    );

    fs::write(repo.join("conflict.txt"), "resolved\n").expect("write conflict resolution");
    let resolved = service
        .mark_conflict_resolved(&opened.repository_id, conflicted.revision, "conflict.txt")
        .await
        .expect("stage the squash conflict resolution");
    assert_eq!(resolved.operation, Some(RepositoryOperationView::Rebase));
    assert!(resolved.files.iter().all(|file| !file.conflicted));
    assert!(
        resolved
            .files
            .iter()
            .any(|file| file.path == "conflict.txt" && file.staged)
    );
    let squash_pause = resolved
        .rebase_pause
        .as_ref()
        .expect("resolved conflict must expose the squash message pause");
    assert_eq!(squash_pause.kind, RebasePauseKindView::Squash);
    assert_eq!(squash_pause.subject.as_deref(), Some("feature 1"));
    let prepared_message = squash_pause
        .message
        .as_deref()
        .expect("resolved squash pause has the prepared message");
    assert!(prepared_message.contains("feature 1"));
    assert!(prepared_message.contains("feature 2 conflict"));

    let completed = service
        .squash_paused_commit(
            &opened.repository_id,
            resolved.revision,
            "Combined with resolved conflict",
        )
        .await
        .expect("applying the squash message commits the resolution and finishes");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 3\nCombined with resolved conflict\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "4");
    assert_eq!(
        git_stdout(repo, &["show", "HEAD~1:conflict.txt"]),
        "resolved"
    );
    assert_eq!(
        git_stdout(repo, &["show", "HEAD~1:feature-1.txt"]),
        "feature 1"
    );
    assert_eq!(
        git_stdout(repo, &["show", "HEAD:feature-3.txt"]),
        "feature 3"
    );
    assert_eq!(
        fs::read_to_string(repo.join("conflict.txt")).expect("read resolved worktree file"),
        "resolved\n"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_break_pauses_after_selected_commit_and_continue_finishes() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open break-plan fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan for break");
    assert_eq!(plan.len(), 3);
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::PickAndBreak),
        todo_instruction(&plan[2].oid, RebaseTodoAction::Pick),
    ];
    let paused = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a todo break stop is a normal paused start");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(paused.branch.detached);
    assert!(paused.files.is_empty());
    assert_eq!(
        paused.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Break)
    );
    assert_eq!(
        git_stdout(repo, &["log", "-4", "--format=%s"]),
        "feature 2\nfeature 1\nmain change\nbase",
        "the selected commit and all earlier picks are already applied"
    );
    assert_eq!(
        git_stdout(repo, &["rev-list", "--count", "HEAD"]),
        "4",
        "the instruction after the break must not have been replayed yet"
    );
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
    let paused_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let error = service
        .skip_operation(&opened.repository_id, paused.revision)
        .await
        .expect_err("Skip must remain unavailable at a todo Break pause");
    assert_eq!(error.code(), "invalid_input");
    assert_eq!(git_stdout(repo, &["rev-parse", "HEAD"]), paused_head);

    let completed = service
        .continue_operation(&opened.repository_id, paused.revision)
        .await
        .expect("Continue resumes after a todo Break pause");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}

#[tokio::test]
async fn interactive_rebase_todo_break_after_last_commit_pauses_before_finishing() {
    let directory = rebase_stack_fixture();
    let repo = directory.path();
    let main_oid = git_stdout(repo, &["rev-parse", "refs/heads/main"]);
    let original_head = git_stdout(repo, &["rev-parse", "HEAD"]);
    let service = RepositoryService::new(Arc::new(GitCliEngine::default()));
    let opened = service
        .open_repository(repo)
        .await
        .expect("open final-break fixture");
    let plan = service
        .rebase_todo_plan(&opened.repository_id, "refs/heads/main")
        .await
        .expect("read plan for final break");
    let todo = vec![
        todo_instruction(&plan[0].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[1].oid, RebaseTodoAction::Pick),
        todo_instruction(&plan[2].oid, RebaseTodoAction::PickAndBreak),
    ];
    let paused = service
        .rebase_interactive(
            &opened.repository_id,
            opened.revision,
            "refs/heads/main",
            RebaseEmptyMode::Drop,
            &todo,
        )
        .await
        .expect("a break after the final commit is a normal paused start");
    assert_eq!(paused.operation, Some(RepositoryOperationView::Rebase));
    assert!(paused.branch.detached);
    assert!(paused.files.is_empty());
    assert_eq!(
        paused.rebase_pause.as_ref().map(|pause| pause.kind),
        Some(RebasePauseKindView::Break)
    );
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change\nbase",
        "all three picks are already replayed at the final break"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_ne!(git_stdout(repo, &["rev-parse", "HEAD"]), original_head);
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());

    let completed = service
        .continue_operation(&opened.repository_id, paused.revision)
        .await
        .expect("Continue finalizes the branch after the last todo Break");
    assert_eq!(completed.operation, None);
    assert_eq!(completed.rebase_pause, None);
    assert_eq!(completed.branch.head.as_deref(), Some("feature"));
    assert!(!completed.branch.detached);
    assert!(completed.files.is_empty());
    assert_eq!(
        git_stdout(repo, &["log", "-5", "--format=%s"]),
        "feature 3\nfeature 2\nfeature 1\nmain change\nbase"
    );
    assert_eq!(git_stdout(repo, &["rev-list", "--count", "HEAD"]), "5");
    assert_eq!(
        git_stdout(repo, &["rev-parse", "refs/heads/main"]),
        main_oid
    );
    assert_eq!(git_stdout(repo, &["branch", "--show-current"]), "feature");
    assert!(git_stdout(repo, &["status", "--porcelain=v1"]).is_empty());
}
