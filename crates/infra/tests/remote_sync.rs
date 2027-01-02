//! Real-Git integration tests for the remote slice.
//!
//! Every test uses local repositories only: one bare "remote" and two clones
//! on the same machine. No network, SSH, credential helper, or GitHub API is
//! involved. Git is the system CLI, exactly as in production.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ghd_application::{GitEngine, RemoteSyncError};
use ghd_domain::{RemoteFailureKind, RemoteOperation, RepositoryRoot};
use ghd_infra::GitCliEngine;

fn run_git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("Git must be runnable for this test");
    assert!(
        output.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("Git must be runnable for this test");
    assert!(
        output.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn configure_test_user(repo: &Path, name: &str, email: &str) {
    run_git(repo, &["config", "user.name", name]);
    run_git(repo, &["config", "user.email", email]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
}

fn init_test_repository(repo: &Path) {
    fs::create_dir_all(repo).expect("create repository directory");
    run_git(repo, &["init", "-q", "-b", "main"]);
    configure_test_user(repo, "Remote Test", "remote-test@example.invalid");
}

fn commit_file(repo: &Path, name: &str, content: &str, message: &str) {
    fs::write(repo.join(name), content).expect("write test file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "-q", "-m", message]);
}

/// A bare remote, a local clone that pushed first (and therefore has an
/// upstream), and a peer clone that pushes competing commits.
struct RemoteFixture {
    // Keeps the temporary directory alive for the whole test.
    directory: tempfile::TempDir,
    bare: PathBuf,
    local: PathBuf,
    peer: PathBuf,
}

impl RemoteFixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temp directory");
        let base = directory.path();
        let bare = base.join("remote.git");
        let local = base.join("local");
        let peer = base.join("peer");
        let bare_arg = bare.to_string_lossy().into_owned();
        let peer_arg = peer.to_string_lossy().into_owned();

        run_git(base, &["init", "-q", "--bare", "-b", "main", &bare_arg]);
        init_test_repository(&local);
        commit_file(&local, "base.txt", "base\n", "base");
        run_git(&local, &["remote", "add", "origin", &bare_arg]);
        run_git(&local, &["push", "-q", "-u", "origin", "main"]);
        run_git(base, &["clone", "-q", &bare_arg, &peer_arg]);
        configure_test_user(&peer, "Peer User", "peer@example.invalid");

        Self {
            directory,
            bare,
            local,
            peer,
        }
    }

    async fn root(&self, engine: &GitCliEngine) -> RepositoryRoot {
        engine
            .discover(&self.local)
            .await
            .expect("discover local fixture repository")
    }

    fn head(&self, repo: &Path) -> String {
        git_stdout(repo, &["rev-parse", "HEAD"])
    }

    fn head_of(&self, repo: &Path, reference: &str) -> String {
        git_stdout(repo, &["rev-parse", reference])
    }

    /// Commit in the peer clone and push it to the bare remote. Returns the new
    /// remote head.
    fn peer_commit_and_push(&self, name: &str, content: &str, message: &str) -> String {
        commit_file(&self.peer, name, content, message);
        run_git(&self.peer, &["push", "-q", "origin", "main"]);
        self.head(&self.peer)
    }
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Install a `pre-receive` hook that records each push attempt and rejects it.
/// A retry would append a second line, so the counter proves the adapter made
/// exactly one attempt.
fn write_rejecting_pre_receive_hook(fixture: &RemoteFixture, counter: &Path) {
    let hook = fixture.bare.join("hooks").join("pre-receive");
    let counter = counter.to_string_lossy().replace('\\', "/");
    let script = format!(
        "#!/bin/sh\nprintf 'attempt\\n' >> {}\necho 'ghd remote test: rejecting push' >&2\nexit 1\n",
        shell_single_quote(&counter)
    );
    fs::write(&hook, script).expect("write pre-receive hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&hook).expect("hook metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&hook, permissions).expect("make hook executable");
    }
}

fn expect_remote_error(result: Result<impl std::fmt::Debug, RemoteSyncError>) -> RemoteSyncError {
    match result {
        Ok(value) => panic!("expected a remote error, got {value:?}"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn fetch_updates_remote_tracking_refs_and_reports_whether_anything_changed() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let initial_tracking = fixture.head_of(&fixture.local, "origin/main");
    let initial_head = fixture.head(&fixture.local);
    let peer_head = fixture.peer_commit_and_push("peer.txt", "from peer\n", "peer change");

    let first = engine
        .fetch(&root, "origin", None)
        .await
        .expect("fetch origin");
    assert_eq!(first.operation, RemoteOperation::Fetch);
    assert_eq!(first.remote.as_deref(), Some("origin"));
    assert_eq!(first.branch, None);
    assert!(first.updated);
    assert!(!first.summary.is_empty());
    assert_eq!(
        fixture.head_of(&fixture.local, "origin/main"),
        peer_head,
        "fetch must move the remote-tracking ref"
    );
    assert_eq!(
        fixture.head(&fixture.local),
        initial_head,
        "fetch must not move the local branch"
    );
    assert_ne!(initial_tracking, peer_head);

    let second = engine
        .fetch(&root, "origin", None)
        .await
        .expect("fetch origin again");
    assert!(!second.updated, "a second fetch is an up-to-date no-op");
    assert_eq!(fixture.head(&fixture.local), initial_head);
    assert_eq!(fixture.head_of(&fixture.local, "origin/main"), peer_head);
}

#[tokio::test]
async fn fetch_of_an_explicit_branch_updates_its_remote_tracking_ref() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let peer_head = fixture.peer_commit_and_push("peer.txt", "from peer\n", "peer change");

    let first = engine
        .fetch(&root, "origin", Some("main"))
        .await
        .expect("fetch origin main");
    assert!(first.updated);
    assert_eq!(first.remote.as_deref(), Some("origin"));
    assert_eq!(first.branch.as_deref(), Some("main"));
    assert_eq!(fixture.head_of(&fixture.local, "origin/main"), peer_head);

    // An up-to-date explicit-branch fetch still prints a FETCH_HEAD line, so
    // `updated` must come from comparing the remote-tracking refs, not stdout.
    let second = engine
        .fetch(&root, "origin", Some("main"))
        .await
        .expect("fetch origin main again");
    assert!(
        !second.updated,
        "an up-to-date explicit-branch fetch must report no update"
    );
    assert_eq!(fixture.head_of(&fixture.local, "origin/main"), peer_head);
}

#[tokio::test]
async fn pull_fast_forwards_and_an_up_to_date_pull_is_a_no_op() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let peer_head = fixture.peer_commit_and_push("peer.txt", "from peer\n", "peer change");

    let first = engine
        .pull(&root, Some("origin"), Some("main"))
        .await
        .expect("pull origin main");
    assert_eq!(first.operation, RemoteOperation::Pull);
    assert!(first.updated);
    assert_eq!(first.remote.as_deref(), Some("origin"));
    assert_eq!(first.branch.as_deref(), Some("main"));
    assert_eq!(fixture.head(&fixture.local), peer_head);
    assert_eq!(
        fs::read_to_string(fixture.local.join("peer.txt")).expect("peer file exists after pull"),
        "from peer\n"
    );
    assert!(
        first.summary.contains("Fast-forward"),
        "summary should carry Git's fast-forward output: {:?}",
        first.summary
    );

    let second = engine
        .pull(&root, Some("origin"), Some("main"))
        .await
        .expect("pull origin main again");
    assert!(!second.updated);
    assert!(
        second
            .summary
            .to_ascii_lowercase()
            .contains("already up to date")
    );

    // `(None, None)` lets Git use the current branch's configured upstream.
    let upstream_head =
        fixture.peer_commit_and_push("peer-2.txt", "second\n", "second peer change");
    let upstream = engine.pull(&root, None, None).await.expect("pull upstream");
    assert!(upstream.updated);
    assert_eq!(upstream.remote, None);
    assert_eq!(upstream.branch, None);
    assert_eq!(fixture.head(&fixture.local), upstream_head);
}

#[tokio::test]
async fn push_fast_forwards_to_the_bare_remote_and_reports_up_to_date() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let remote_before = fixture.head(&fixture.bare);
    commit_file(&fixture.local, "local.txt", "local\n", "local change");
    let local_head = fixture.head(&fixture.local);

    let first = engine
        .push(&root, Some("origin"), Some("main"))
        .await
        .expect("push origin main");
    assert_eq!(first.operation, RemoteOperation::Push);
    assert!(first.updated);
    assert_eq!(first.remote.as_deref(), Some("origin"));
    assert_eq!(first.branch.as_deref(), Some("main"));
    assert_eq!(fixture.head(&fixture.bare), local_head);
    assert_ne!(remote_before, local_head);
    assert_eq!(
        fixture.head_of(&fixture.local, "origin/main"),
        local_head,
        "push must update the remote-tracking ref"
    );
    assert!(
        first.summary.contains("main -> main"),
        "summary should mention the pushed ref: {:?}",
        first.summary
    );

    let second = engine
        .push(&root, Some("origin"), Some("main"))
        .await
        .expect("push origin main again");
    assert!(!second.updated);
    assert!(
        second
            .summary
            .to_ascii_lowercase()
            .contains("everything up-to-date")
    );

    commit_file(
        &fixture.local,
        "local-2.txt",
        "local 2\n",
        "second local change",
    );
    let upstream_head = fixture.head(&fixture.local);
    let upstream = engine.push(&root, None, None).await.expect("push upstream");
    assert!(upstream.updated);
    assert_eq!(upstream.remote, None);
    assert_eq!(upstream.branch, None);
    assert_eq!(fixture.head(&fixture.bare), upstream_head);
}

#[tokio::test]
async fn non_fast_forward_push_is_rejected_and_the_remote_is_unchanged() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let remote_head = fixture.peer_commit_and_push("peer.txt", "peer\n", "peer change");
    commit_file(&fixture.local, "local.txt", "local\n", "local change");
    let local_head = fixture.head(&fixture.local);

    let error = expect_remote_error(engine.push(&root, Some("origin"), Some("main")).await);
    assert_eq!(error.operation, RemoteOperation::Push);
    assert_eq!(error.kind, RemoteFailureKind::Rejected);
    assert!(error.exit_code.is_some());
    let message = error.message.to_ascii_lowercase();
    assert!(message.contains("rejected"), "message: {}", error.message);
    assert!(
        message.contains("non-fast-forward") || message.contains("fetch first"),
        "message: {}",
        error.message
    );
    assert!(
        !message.contains("force"),
        "the adapter must not advise or perform a forced push: {}",
        error.message
    );
    assert_eq!(
        fixture.head(&fixture.bare),
        remote_head,
        "a rejected push must leave the remote branch unchanged"
    );
    assert_eq!(fixture.head(&fixture.local), local_head);
    assert_eq!(
        git_stdout(&fixture.bare, &["show", "refs/heads/main:peer.txt"]),
        "peer"
    );
}

#[tokio::test]
async fn diverged_pull_is_rejected_without_creating_a_merge() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let remote_head = fixture.peer_commit_and_push("peer.txt", "peer\n", "peer change");
    commit_file(&fixture.local, "local.txt", "local\n", "local change");
    let local_head = fixture.head(&fixture.local);

    let error = expect_remote_error(engine.pull(&root, Some("origin"), Some("main")).await);
    assert_eq!(error.operation, RemoteOperation::Pull);
    assert_eq!(error.kind, RemoteFailureKind::Rejected);
    assert!(
        error.message.contains("Not possible to fast-forward"),
        "message: {}",
        error.message
    );
    assert_eq!(
        fixture.head(&fixture.local),
        local_head,
        "a rejected fast-forward-only pull must not move HEAD"
    );
    assert_eq!(fixture.head(&fixture.bare), remote_head);
    let merge_head = Command::new("git")
        .current_dir(&fixture.local)
        .args(["rev-parse", "--verify", "-q", "MERGE_HEAD"])
        .output()
        .expect("Git must be runnable");
    assert!(
        !merge_head.status.success(),
        "a diverged pull must not start a merge"
    );
}

#[tokio::test]
async fn missing_upstream_is_classified_as_other_and_changes_no_refs() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    run_git(&fixture.local, &["branch", "--unset-upstream"]);
    // Pin the default so this test does not depend on the machine's global
    // push.default. `simple` is Git's documented default.
    run_git(&fixture.local, &["config", "push.default", "simple"]);
    let local_head = fixture.head(&fixture.local);
    let remote_head = fixture.head(&fixture.bare);

    let pull_error = expect_remote_error(engine.pull(&root, None, None).await);
    assert_eq!(pull_error.operation, RemoteOperation::Pull);
    assert_eq!(pull_error.kind, RemoteFailureKind::Other);
    assert!(pull_error.exit_code.is_some());
    assert!(
        pull_error
            .message
            .to_ascii_lowercase()
            .contains("no tracking information"),
        "message: {}",
        pull_error.message
    );

    let push_error = expect_remote_error(engine.push(&root, None, None).await);
    assert_eq!(push_error.operation, RemoteOperation::Push);
    assert_eq!(push_error.kind, RemoteFailureKind::Other);
    assert!(push_error.exit_code.is_some());
    assert!(
        push_error
            .message
            .to_ascii_lowercase()
            .contains("no upstream branch"),
        "message: {}",
        push_error.message
    );

    assert_eq!(fixture.head(&fixture.local), local_head);
    assert_eq!(fixture.head(&fixture.bare), remote_head);
}

#[tokio::test]
async fn missing_remote_is_classified_as_unreachable() {
    let fixture = RemoteFixture::new();
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let local_head = fixture.head(&fixture.local);
    let missing = fixture.directory.path().join("missing.git");
    let missing_arg = missing.to_string_lossy().into_owned();

    let error = expect_remote_error(engine.fetch(&root, &missing_arg, None).await);
    assert_eq!(error.operation, RemoteOperation::Fetch);
    assert_eq!(error.kind, RemoteFailureKind::Unreachable);
    assert!(error.exit_code.is_some());
    let message = error.message.to_ascii_lowercase();
    assert!(
        message.contains("does not appear to be a git repository")
            || message.contains("could not read from remote repository"),
        "message: {}",
        error.message
    );
    assert_eq!(fixture.head(&fixture.local), local_head);
}

#[tokio::test]
async fn a_rejected_push_reaches_the_remote_once_and_is_not_replayed() {
    let fixture = RemoteFixture::new();
    let counter = fixture.directory.path().join("push-attempts.txt");
    write_rejecting_pre_receive_hook(&fixture, &counter);
    let engine = GitCliEngine::default();
    let root = fixture.root(&engine).await;
    let remote_head = fixture.head(&fixture.bare);
    commit_file(&fixture.local, "local.txt", "local\n", "local change");

    let error = expect_remote_error(engine.push(&root, Some("origin"), Some("main")).await);
    assert_eq!(error.operation, RemoteOperation::Push);
    assert_eq!(error.kind, RemoteFailureKind::Rejected);
    let message = error.message.to_ascii_lowercase();
    assert!(
        message.contains("remote rejected"),
        "message: {}",
        error.message
    );
    assert!(
        error.message.contains("ghd remote test: rejecting push"),
        "the hook's stderr must be preserved: {}",
        error.message
    );

    let attempts = fs::read_to_string(&counter).expect("hook must have run");
    assert_eq!(
        attempts.lines().count(),
        1,
        "a rejected push must be attempted exactly once, not replayed; log: {attempts:?}"
    );
    assert_eq!(
        fixture.head(&fixture.bare),
        remote_head,
        "the rejected push must leave the remote branch unchanged"
    );
    assert_eq!(
        fs::read_to_string(fixture.local.join("local.txt")).expect("local file"),
        "local\n"
    );
}

#[tokio::test]
async fn adapter_rejects_unsafe_arguments_before_spawning_git() {
    let fixture = RemoteFixture::new();
    let root = fixture.root(&GitCliEngine::default()).await;
    // Point the engine at a program that does not exist. If argument validation
    // tried to spawn Git, the error would be a spawn failure instead of the
    // argument message below.
    let engine = GitCliEngine::new(fixture.directory.path().join("no-such-git-program"));

    let credential = expect_remote_error(
        engine
            .fetch(&root, "https://alice:pw@example.invalid/repo.git", None)
            .await,
    );
    assert_eq!(credential.kind, RemoteFailureKind::Other);
    assert_eq!(credential.exit_code, None);
    assert!(
        credential
            .message
            .contains("invalid remote target (remote)"),
        "message: {}",
        credential.message
    );
    assert!(credential.message.contains("no Git command was run"));
    assert!(!credential.message.contains("alice"));
    assert!(!credential.message.contains("pw@"));

    let option_branch = expect_remote_error(engine.fetch(&root, "origin", Some("--all")).await);
    assert!(
        option_branch
            .message
            .contains("invalid remote target (branch)"),
        "message: {}",
        option_branch.message
    );
    let option_remote = expect_remote_error(
        engine
            .pull(&root, Some("--upload-pack=evil"), Some("main"))
            .await,
    );
    assert!(
        option_remote
            .message
            .contains("invalid remote target (remote)"),
        "message: {}",
        option_remote.message
    );
    let half_target = expect_remote_error(engine.push(&root, Some("origin"), None).await);
    assert!(half_target.message.contains("must be provided together"));

    // A valid target reaches the (missing) program: the spawn failure is
    // reported as an `Other` remote failure without an exit code.
    let spawn_error = expect_remote_error(engine.fetch(&root, "origin", None).await);
    assert_eq!(spawn_error.kind, RemoteFailureKind::Other);
    assert_eq!(spawn_error.exit_code, None);
    assert!(
        spawn_error.message.contains("could not run Git fetch"),
        "message: {}",
        spawn_error.message
    );
}
