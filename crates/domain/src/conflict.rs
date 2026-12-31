#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConflictStage {
    Base,
    Ours,
    Theirs,
}

impl ConflictStage {
    pub fn number(self) -> u8 {
        match self {
            Self::Base => 1,
            Self::Ours => 2,
            Self::Theirs => 3,
        }
    }

    pub fn from_number(number: u8) -> Option<Self> {
        match number {
            1 => Some(Self::Base),
            2 => Some(Self::Ours),
            3 => Some(Self::Theirs),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictStageContent {
    pub stage: ConflictStage,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictDetails {
    pub stages: Vec<ConflictStageContent>,
    pub worktree_present: bool,
    pub worktree_content: Option<Vec<u8>>,
    pub worktree_has_conflict_markers: bool,
    pub combined_diff: CombinedConflictDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CombinedConflictDiff {
    pub hunks: Vec<CombinedConflictHunk>,
    pub is_binary: bool,
    pub unmerged_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedConflictHunk {
    pub header: String,
    pub lines: Vec<CombinedConflictLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedConflictLine {
    pub prefix: String,
    pub content: String,
}

/// Advisory check for Git's standard conflict-marker lines in a worktree file.
///
/// This is intentionally only a hint: `===` or `<<<<<<<` can be legitimate
/// text, Git's diff drivers can customize markers, and only Git plus the user
/// can decide whether a conflict is truly resolved.
pub fn contains_conflict_markers(content: &[u8]) -> bool {
    const MARKERS: [&[u8]; 4] = [b"<<<<<<<", b"=======", b">>>>>>>", b"|||||||"];
    content.split(|byte| *byte == b'\n').any(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        MARKERS.iter().any(|marker| {
            line.strip_prefix(*marker)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(b" "))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_marker_hint_recognizes_standard_markers_only_at_line_starts() {
        assert!(contains_conflict_markers(
            b"<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\n"
        ));
        assert!(contains_conflict_markers(
            b"base\r\n||||||| merged common ancestors\r\nbase\r\n=======\r\nother\r\n"
        ));
        assert!(!contains_conflict_markers(b"a normal line\n"));
        assert!(!contains_conflict_markers(b"prefix <<<<<<< not a marker\n"));
        assert!(!contains_conflict_markers(b"<<<<<<<< eight equals\n"));
        assert!(contains_conflict_markers(b"=======\n"));
    }
}
