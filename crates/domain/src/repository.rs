use std::fmt;
use std::path::{Path, PathBuf};

/// Stable, application-assigned identity for an opened repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepositoryId(String);

impl RepositoryId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A path to the root of a Git working tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepositoryRoot(PathBuf);

impl RepositoryRoot {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }
}

/// A lock key for Git state shared by the main working tree and worktrees.
///
/// This is intentionally based on the Git common directory rather than the
/// worktree path: linked worktrees share refs and objects and must not mutate
/// them concurrently through different display repositories.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepositoryKey(PathBuf);

impl RepositoryKey {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// A Git path as emitted by Git: an arbitrary non-NUL byte sequence.
///
/// It must not be forced through UTF-8 in the core. Presentation layers may
/// render a lossy display form until the wire format carries raw bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GitPath(Vec<u8>);

impl GitPath {
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn to_string_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }
}

impl fmt::Display for GitPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_path_preserves_non_utf8_bytes() {
        let path = GitPath::from_bytes(vec![b'a', 0xff, b'b']);

        assert_eq!(path.as_bytes(), &[b'a', 0xff, b'b']);
        assert_eq!(path.to_string_lossy(), "a\u{fffd}b");
        assert_eq!(path.into_bytes(), vec![b'a', 0xff, b'b']);
    }
}
