#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchKind {
    Local,
    Remote,
}

/// A branch reference as returned by `git for-each-ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    pub name: String,
    pub full_name: String,
    pub target_oid: String,
    pub upstream: Option<String>,
    pub is_head: bool,
    pub kind: BranchKind,
}
