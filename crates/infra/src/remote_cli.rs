//! Pure helpers for the remote Git CLI adapter: structured failure
//! classification and credential redaction of captured Git text.
//!
//! Classification runs on Git's stable English messages (`LC_ALL=C`). It is a
//! best-effort mapping of the common cases in the four public categories; the
//! original stderr is always returned (redacted and bounded) alongside the
//! category so a wrong guess still leaves the user the real message.

use ghd_domain::RemoteFailureKind;

/// Upper bound for Git text that crosses the adapter boundary. Matches the
/// local adapter's stderr bound.
pub(crate) const MAX_REMOTE_TEXT_CHARS: usize = 8_000;

/// Map credential, SSH-authentication, host-key, and permission failures.
const AUTHENTICATION_PATTERNS: &[&str] = &[
    "authentication failed",
    "could not read username",
    "could not read password",
    "terminal prompts disabled",
    "permission denied (publickey",
    "permission denied, please try again",
    "permission to ",
    "invalid username or password",
    "http basic: access denied",
    "authorization failed",
    "support for password authentication was removed",
    "requested url returned error: 401",
    "requested url returned error: 403",
    "host key verification failed",
    "remote: repository not found",
    "remote: the project you were looking for could not be found or you don't have permission",
];

/// Map refusals that are not credential failures: non-fast-forward / fetch
/// first, fast-forward-only pull divergence, and remote hook or policy
/// rejections.
const REJECTED_PATTERNS: &[&str] = &[
    "non-fast-forward",
    "fetch first",
    "updates were rejected because",
    "[remote rejected]",
    "failed to push some refs",
    "not possible to fast-forward",
    "diverging branches can't be fast-forwarded",
    "tip of your current branch is behind",
    "a pushed branch tip is behind its remote counterpart",
];

/// Map transport failures and remotes that cannot be identified as a Git
/// repository.
const UNREACHABLE_PATTERNS: &[&str] = &[
    "could not resolve host",
    "could not resolve hostname",
    "connection timed out",
    "connection refused",
    "network is unreachable",
    "no route to host",
    "failed to connect",
    "operation timed out",
    "does not appear to be a git repository",
    "could not read from remote repository",
    "the remote end hung up unexpectedly",
    "unable to access",
    "ssl_connect",
    "gnutls_handshake",
    "schannel: failed to receive handshake",
    "unable to connect to",
    "requested url returned error: 5",
];

/// Classify one failed remote Git command from its stderr text.
///
/// Checks run in this order: authentication, rejection, unreachable, other.
/// Authentication wins when Git reports both an authentication failure and a
/// generic "could not read from remote repository" hint. Missing-upstream
/// messages ("no upstream branch", "no tracking information") deliberately
/// fall through to `Other`.
pub(crate) fn classify_remote_failure(stderr: &str) -> RemoteFailureKind {
    let text = stderr.to_ascii_lowercase();
    if contains_any(&text, AUTHENTICATION_PATTERNS) {
        return RemoteFailureKind::Authentication;
    }
    if contains_any(&text, REJECTED_PATTERNS) {
        return RemoteFailureKind::Rejected;
    }
    if contains_any(&text, UNREACHABLE_PATTERNS) {
        return RemoteFailureKind::Unreachable;
    }
    RemoteFailureKind::Other
}

fn contains_any(haystack: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|pattern| haystack.contains(pattern))
}

/// Redact credential material from captured Git text before it is returned,
/// displayed, or (if ever) logged.
///
/// Two forms are removed:
/// - URL userinfo for every `scheme://...` occurrence, e.g.
///   `https://alice:pw@host/repo` becomes `https://***@host/repo`.
///   This also masks `ssh://git@host`, which is harmless; scp-like
///   `git@host:org/repo` has no `://` and is left untouched.
/// - The rest of any line containing an `Authorization:` header.
///
/// This is deliberately a text-level safety net, not a general secret scanner.
/// The adapter never supplies credentials in argv or URLs and never enables Git
/// tracing; see ADR-0005 for the remaining boundary.
pub(crate) fn redact_credentials(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            redacted.push('\n');
        }
        let line = redact_url_userinfo(line);
        redacted.push_str(&redact_authorization_header(&line));
    }
    redacted
}

fn redact_url_userinfo(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut cursor = 0;
    while let Some(relative) = line[cursor..].find("://") {
        let separator = cursor + relative;
        let authority_start = separator + 3;
        let authority_end = line[authority_start..]
            .char_indices()
            .find(|(_, character)| {
                character.is_whitespace()
                    || matches!(
                        character,
                        '/' | '?' | '#' | '\'' | '"' | '`' | ')' | ']' | '>' | ','
                    )
            })
            .map(|(offset, _)| authority_start + offset)
            .unwrap_or(line.len());
        let authority = &line[authority_start..authority_end];
        output.push_str(&line[cursor..authority_start]);
        if let Some(at) = authority.rfind('@') {
            output.push_str("***@");
            output.push_str(&authority[at + 1..]);
        } else {
            output.push_str(authority);
        }
        cursor = authority_end;
    }
    output.push_str(&line[cursor..]);
    output
}

fn redact_authorization_header(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let Some(index) = lower.find("authorization:") else {
        return line.to_owned();
    };
    format!("{} ***", &line[..index + "authorization:".len()])
}

/// Decode bounded Git stderr, trim it, redact credentials, and cap its length.
pub(crate) fn sanitize_git_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let redacted = redact_credentials(text.trim());
    redacted.chars().take(MAX_REMOTE_TEXT_CHARS).collect()
}

/// Decode bounded Git stdout with the same redaction and bound. Leading and
/// trailing whitespace is trimmed; interior newlines are kept so multi-line
/// ref summaries stay readable.
pub(crate) fn summarize_git_stdout(bytes: &[u8]) -> String {
    sanitize_git_text(bytes)
}

/// Combine successful Git stdout and stderr into one redacted, bounded summary.
///
/// Git prints fetch and push ref summaries on stderr while pull's merge/stat
/// summary is on stdout; both streams carry part of the user-visible result.
pub(crate) fn summarize_git_output(stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = summarize_git_stdout(stdout);
    let stderr = sanitize_git_text(stderr);
    let mut summary = String::new();
    if !stdout.is_empty() {
        summary.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&stderr);
    }
    summary.chars().take(MAX_REMOTE_TEXT_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_authentication_variants() {
        let samples = [
            "fatal: Authentication failed for 'https://github.com/org/repo.git/'",
            "git@github.com: Permission denied (publickey).\r\nfatal: Could not read from remote repository.",
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "Host key verification failed.\r\nfatal: Could not read from remote repository.",
            "remote: Invalid username or password.\r\nfatal: Authentication failed for 'https://github.com/org/repo.git/'",
            "fatal: unable to access 'https://github.com/org/repo.git/': The requested URL returned error: 401",
            "remote: Permission to org/repo.git denied to alice.\r\nfatal: unable to access 'https://github.com/org/repo.git/': The requested URL returned error: 403",
            "remote: Repository not found.\r\nfatal: repository 'https://github.com/org/private.git/' not found",
            "ERROR: Permission to org/repo.git denied to alice.",
        ];
        for sample in samples {
            assert_eq!(
                classify_remote_failure(sample),
                RemoteFailureKind::Authentication,
                "sample: {sample}"
            );
        }
    }

    #[test]
    fn classifies_rejection_variants() {
        let samples = [
            "To /tmp/remote.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to '/tmp/remote.git'\nhint: Updates were rejected because the remote contains work that you do not\nhint: have locally.",
            "To /tmp/remote.git\n ! [rejected]        main -> main (non-fast-forward)\nerror: failed to push some refs to '/tmp/remote.git'",
            "hint: Diverging branches can't be fast-forwarded, you need to either:\nfatal: Not possible to fast-forward, aborting.",
            "To /tmp/remote.git\n ! [remote rejected] main -> main (pre-receive hook declined)\nerror: failed to push some refs to '/tmp/remote.git'",
            "remote: error: GH006: Protected branch update failed for refs/heads/main.\n ! [remote rejected] main -> main (protected branch hook declined)\nerror: failed to push some refs",
            " ! [rejected]        feature -> feature (non-fast-forward)\nerror: failed to push some refs to 'origin'",
        ];
        for sample in samples {
            assert_eq!(
                classify_remote_failure(sample),
                RemoteFailureKind::Rejected,
                "sample: {sample}"
            );
        }
    }

    #[test]
    fn classifies_unreachable_variants() {
        let samples = [
            "fatal: '/tmp/missing.git' does not appear to be a git repository\nfatal: Could not read from remote repository.",
            "ssh: Could not resolve hostname github.com: No such host\r\nfatal: Could not read from remote repository.",
            "ssh: connect to host github.com port 22: Connection refused\r\nfatal: Could not read from remote repository.",
            "fatal: unable to access 'https://github.com/org/repo.git/': Could not resolve host: github.com",
            "fatal: unable to access 'https://github.com/org/repo.git/': Failed to connect to github.com port 443 after 10 ms: Connection refused",
            "fatal: unable to access 'https://github.com/org/repo.git/': The requested URL returned error: 502",
            "ssh: connect to host github.com port 22: Network is unreachable\r\nfatal: Could not read from remote repository.",
            "fatal: the remote end hung up unexpectedly",
        ];
        for sample in samples {
            assert_eq!(
                classify_remote_failure(sample),
                RemoteFailureKind::Unreachable,
                "sample: {sample}"
            );
        }
    }

    #[test]
    fn missing_upstream_and_unknown_failures_are_other() {
        let samples = [
            "fatal: The current branch main has no upstream branch.\nTo push the current branch and set the remote as upstream, use\n\n    git push --set-upstream origin main",
            "There is no tracking information for the current branch.\nPlease specify which branch you want to merge with.",
            "fatal: No configured push destination.",
            "fatal: bad config line 1 in file .git/config",
            "error: cannot lock ref 'refs/remotes/origin/main': Unable to create '/tmp/x.lock': File exists.",
        ];
        for sample in samples {
            assert_eq!(
                classify_remote_failure(sample),
                RemoteFailureKind::Other,
                "sample: {sample}"
            );
        }
        assert_eq!(classify_remote_failure(""), RemoteFailureKind::Other);
    }

    #[test]
    fn redacts_url_userinfo_and_authorization_headers() {
        let text = "fatal: unable to access 'https://alice:pw@example.invalid/org/repo.git/': Could not resolve host: example.invalid\nFrom https://token@example.invalid/org/repo.git";
        let redacted = redact_credentials(text);
        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("pw@"));
        assert!(!redacted.contains("token@"));
        assert!(redacted.contains("https://***@example.invalid/org/repo.git/"));
        assert!(redacted.contains("From https://***@example.invalid/org/repo.git"));
        assert!(redacted.contains("Could not resolve host: example.invalid"));

        let mixed = "remote: HTTP Basic: Access denied\nAuthorization: Basic c2VjcmV0OnBhc3N3b3Jk\nfatal: Authentication failed";
        let redacted = redact_credentials(mixed);
        assert!(!redacted.contains("c2VjcmV0OnBhc3N3b3Jk"));
        assert!(redacted.contains("Authorization: ***"));
        assert!(redacted.contains("fatal: Authentication failed"));

        // scp-like SSH remotes and local paths have no URL userinfo and stay
        // readable.
        assert_eq!(
            redact_credentials("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
        assert_eq!(
            redact_credentials(r"C:\Users\Some One\remote.git"),
            r"C:\Users\Some One\remote.git"
        );
        assert_eq!(
            redact_credentials("ssh://git@github.com/org/repo.git"),
            "ssh://***@github.com/org/repo.git"
        );
    }

    #[test]
    fn combined_output_keeps_both_streams_redacted_and_bounded() {
        let stdout = b"Fast-forward\n file.txt | 1 +\n";
        let stderr =
            b"From https://alice:pw@example.invalid/r.git\n   abc..def  main -> origin/main\n";
        let summary = summarize_git_output(stdout, stderr);
        assert!(summary.starts_with("Fast-forward\n file.txt | 1 +\nFrom"));
        assert!(summary.contains("https://***@example.invalid/r.git"));
        assert!(!summary.contains("alice"));
        assert!(!summary.contains("pw@"));
        assert!(summary.contains("main -> origin/main"));

        assert_eq!(summarize_git_output(b"", b""), "");
        assert_eq!(summarize_git_output(b"only stdout\r\n", b""), "only stdout");
        assert_eq!(
            summarize_git_output(b"", b" only stderr\r\n"),
            "only stderr"
        );

        let mut large_stdout = vec![b'a'; MAX_REMOTE_TEXT_CHARS];
        large_stdout.extend_from_slice(b"\nTAIL");
        let bounded = summarize_git_output(&large_stdout, b"stderr");
        assert_eq!(bounded.chars().count(), MAX_REMOTE_TEXT_CHARS);
    }

    #[test]
    fn sanitized_git_text_is_redacted_trimmed_and_bounded() {
        let mut bytes =
            b"  fatal: Authentication failed for 'https://alice:pw@example.invalid/r.git/'  \n"
                .to_vec();
        bytes.extend(std::iter::repeat_n(b'x', MAX_REMOTE_TEXT_CHARS + 500));
        let text = sanitize_git_text(&bytes);
        assert!(!text.contains("alice"));
        assert!(!text.contains("pw@"));
        assert!(
            text.starts_with(
                "fatal: Authentication failed for 'https://***@example.invalid/r.git/'"
            )
        );
        assert_eq!(text.chars().count(), MAX_REMOTE_TEXT_CHARS);
    }
}
