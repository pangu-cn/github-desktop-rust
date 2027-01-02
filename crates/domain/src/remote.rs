//! Remote synchronization vocabulary shared by the application boundary and
//! adapters. These types describe outcomes and failures only; they contain no
//! I/O, transport detail, or Git command syntax.

use std::fmt;

/// A remote Git command supported by the first remote slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOperation {
    Fetch,
    Pull,
    Push,
}

impl RemoteOperation {
    /// Lower-case command name used in messages and Git adapters.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::Push => "push",
        }
    }
}

impl fmt::Display for RemoteOperation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Structured classification of a failed remote command.
///
/// The classification is deliberately coarse. Adapters derive it from Git's
/// stable English (`LC_ALL=C`) messages; the original, credential-redacted
/// message travels alongside it so the caller never has to parse stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteFailureKind {
    /// Credentials, SSH authentication, a protected credential path, or host
    /// key verification were rejected. Re-authenticating is a user action; the
    /// application never retries automatically.
    Authentication,
    /// The remote refused the update: non-fast-forward/fetch-first, or a remote
    /// hook or policy rejected the ref.
    Rejected,
    /// The remote could not be resolved, reached, or identified as a Git
    /// repository.
    Unreachable,
    /// Any other Git failure, including a missing upstream and an adapter that
    /// does not implement the operation.
    Other,
}

impl RemoteFailureKind {
    /// Stable machine-readable code for shell/UI error mapping.
    pub fn code(self) -> &'static str {
        match self {
            Self::Authentication => "remote_authentication_failed",
            Self::Rejected => "remote_rejected",
            Self::Unreachable => "remote_unreachable",
            Self::Other => "remote_command_failed",
        }
    }
}

/// Result of one completed remote command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSyncOutcome {
    pub operation: RemoteOperation,
    /// Remote name or URL named by the caller. `None` means the adapter used
    /// the current branch's configured upstream.
    pub remote: Option<String>,
    /// Branch named by the caller. For fetch this limits the fetched ref, for
    /// pull it is the remote branch merged into the current branch, and for
    /// push it is the local branch pushed to the same-named remote branch.
    /// `None` means the adapter used the configured upstream.
    pub branch: Option<String>,
    /// Whether this operation changed local refs (fetch/pull) or updated a
    /// remote ref (push). `false` is an up-to-date no-op.
    pub updated: bool,
    /// Credential-redacted, bounded summary of Git's standard output.
    pub summary: String,
}

/// Coarse phase vocabulary for future progress reporting.
///
/// This slice does not emit intermediate progress: the CLI adapter runs each
/// remote command to completion and reports only its outcome. The model is
/// shared already so a streaming adapter and UI can be added without changing
/// the outcome contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteProgressPhase {
    Connecting,
    ReceivingObjects,
    ResolvingDeltas,
    WritingObjects,
    UpdatingRefs,
    Completed,
}

/// One progress observation. Counts are present only when Git reported them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProgress {
    pub operation: RemoteOperation,
    pub phase: RemoteProgressPhase,
    pub processed_objects: Option<u32>,
    pub total_objects: Option<u32>,
}

/// True when an HTTP(S) remote URL embeds a userinfo component.
///
/// `https://user:pw@host/repo` and `https://token@host/repo` would put a
/// credential in Git's command line (and usually in Git's echoed messages).
/// SSH URLs use the userinfo part for the login name (`ssh://git@host/repo`)
/// and scp-like syntax (`git@host:org/repo`) has no URL userinfo; neither is
/// treated as a credential-bearing URL.
pub fn remote_embeds_url_credentials(remote: &str) -> bool {
    let Some((scheme, rest)) = remote.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    authority.contains('@')
}

/// Minimal argument guard for a remote name or URL passed to a Git command.
///
/// The application layer rejects these values with `invalid_input` before any
/// write guard is taken. Adapters call this again as defense in depth so a
/// direct port caller cannot inject an option-like value or a credential URL.
/// Empty values, option-like values, control characters, and HTTP(S) URLs
/// with userinfo are rejected. Spaces are allowed because local repository
/// paths may contain them; arguments are always passed as separate argv
/// entries and never through a shell.
pub fn is_safe_remote_argument(remote: &str) -> bool {
    !remote.is_empty()
        && !remote.starts_with('-')
        && !remote.chars().any(char::is_control)
        && !remote_embeds_url_credentials(remote)
}

/// Minimal argv guard for a branch name passed to a remote Git command.
///
/// The application layer performs full local branch-name validation before
/// calling an adapter. This guard keeps direct port calls from turning the
/// branch into an option or a revision expression with whitespace/control
/// characters or `..`/`@{` syntax.
pub fn is_safe_remote_branch_argument(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.chars().any(char::is_control)
        && !branch.chars().any(char::is_whitespace)
        && !branch.contains("..")
        && !branch.contains("@{")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_operation_labels_and_failure_codes_are_stable() {
        assert_eq!(RemoteOperation::Fetch.label(), "fetch");
        assert_eq!(RemoteOperation::Pull.to_string(), "pull");
        assert_eq!(RemoteOperation::Push.label(), "push");
        assert_eq!(
            RemoteFailureKind::Authentication.code(),
            "remote_authentication_failed"
        );
        assert_eq!(RemoteFailureKind::Rejected.code(), "remote_rejected");
        assert_eq!(RemoteFailureKind::Unreachable.code(), "remote_unreachable");
        assert_eq!(RemoteFailureKind::Other.code(), "remote_command_failed");
    }

    #[test]
    fn credential_bearing_http_urls_are_detected_but_ssh_login_names_are_not() {
        assert!(remote_embeds_url_credentials(
            "https://alice:pw@example.invalid/org/repo.git"
        ));
        assert!(remote_embeds_url_credentials(
            "https://token@example.invalid/org/repo.git"
        ));
        assert!(!remote_embeds_url_credentials(
            "HTTPS://example.invalid/org/repo.git?x=1&next=https://a@b"
        ));
        assert!(remote_embeds_url_credentials(
            "https://user:pw@example.invalid"
        ));
        assert!(!remote_embeds_url_credentials(
            "https://example.invalid/repo.git"
        ));
        assert!(!remote_embeds_url_credentials(
            "ssh://git@github.com/org/repo.git"
        ));
        assert!(!remote_embeds_url_credentials(
            "git@github.com:org/repo.git"
        ));
        assert!(!remote_embeds_url_credentials(
            "file:///C:/remotes/repo.git"
        ));
        assert!(!remote_embeds_url_credentials("origin"));
        assert!(!remote_embeds_url_credentials(
            r"C:\Users\Some One\remotes\repo.git"
        ));
    }

    #[test]
    fn remote_argument_guard_rejects_option_like_control_and_credential_values() {
        assert!(is_safe_remote_argument("origin"));
        assert!(is_safe_remote_argument("file:///C:/remotes/repo.git"));
        assert!(is_safe_remote_argument("ssh://git@github.com/org/repo.git"));
        assert!(is_safe_remote_argument(
            r"C:\Users\Some One\remotes\repo.git"
        ));
        assert!(!is_safe_remote_argument(""));
        assert!(!is_safe_remote_argument("--upload-pack=evil"));
        assert!(!is_safe_remote_argument("-oProxyCommand=evil"));
        assert!(!is_safe_remote_argument("origin\nnext"));
        assert!(!is_safe_remote_argument("origin\0"));
        assert!(!is_safe_remote_argument(
            "https://alice:pw@example.invalid/repo.git"
        ));
    }

    #[test]
    fn branch_argument_guard_rejects_options_whitespace_and_revision_syntax() {
        assert!(is_safe_remote_branch_argument("main"));
        assert!(is_safe_remote_branch_argument("feature/remote-sync"));
        assert!(!is_safe_remote_branch_argument(""));
        assert!(!is_safe_remote_branch_argument("--all"));
        assert!(!is_safe_remote_branch_argument("main branch"));
        assert!(!is_safe_remote_branch_argument("main\nnext"));
        assert!(!is_safe_remote_branch_argument("main..other"));
        assert!(!is_safe_remote_branch_argument("main@{0}"));
    }
}
