use ghd_domain::{
    AheadBehind, BranchState, FileChange, FileChangeKind, GitPath, WorkingDirectoryStatus,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StatusParseError {
    #[error("malformed Git status record: {0}")]
    MalformedRecord(&'static str),

    #[error("renamed/copied status record has no original path")]
    MissingOriginalPath,
}

/// Parse `git status --porcelain=2 --branch -z` output.
///
/// Paths are kept as raw Git bytes in the domain. The `-z` form is deliberate:
/// it avoids path quoting, newline ambiguity, and spaces in file names.
pub fn parse_porcelain_v2(stdout: &[u8]) -> Result<WorkingDirectoryStatus, StatusParseError> {
    let mut status = WorkingDirectoryStatus::default();
    let mut pending_original_path: Option<FileChange> = None;

    for record in stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }

        if let Some(mut change) = pending_original_path.take() {
            change.original_path = Some(GitPath::from_bytes(record.to_vec()));
            status.files.push(change);
            continue;
        }

        if let Some(header) = record.strip_prefix(b"# ") {
            parse_header(&mut status.branch, header)?;
            continue;
        }

        match record[0] {
            b'1' => status.files.push(parse_ordinary(record)?),
            b'2' => pending_original_path = Some(parse_renamed_or_copied(record)?),
            b'u' => status.files.push(parse_unmerged(record)?),
            b'?' => status.files.push(parse_untracked(record)?),
            b'!' => {
                // Ignored entries are not requested by the status invocation.
                // Tolerating them keeps the parser safe if that changes later.
            }
            _ => return Err(StatusParseError::MalformedRecord("unknown entry kind")),
        }
    }

    if pending_original_path.is_some() {
        return Err(StatusParseError::MissingOriginalPath);
    }

    Ok(status)
}

fn parse_header(branch: &mut BranchState, header: &[u8]) -> Result<(), StatusParseError> {
    if let Some(value) = header.strip_prefix(b"branch.oid ") {
        let value = String::from_utf8_lossy(value);
        if value == "(initial)" {
            branch.unborn = true;
            branch.oid = None;
        } else {
            branch.oid = Some(value.into_owned());
            branch.unborn = false;
        }
    } else if let Some(value) = header.strip_prefix(b"branch.head ") {
        let value = String::from_utf8_lossy(value);
        if value == "(detached)" {
            branch.detached = true;
            branch.head = None;
        } else {
            branch.head = Some(value.into_owned());
            branch.detached = false;
        }
    } else if let Some(value) = header.strip_prefix(b"branch.upstream ") {
        branch.upstream = Some(String::from_utf8_lossy(value).into_owned());
    } else if let Some(value) = header.strip_prefix(b"branch.ab ") {
        branch.ahead_behind = Some(parse_ahead_behind(value)?);
    }

    // Newer Git versions can add headers (for example branch.base). Ignoring
    // unknown headers keeps the reader forward-compatible.
    Ok(())
}

fn parse_ahead_behind(value: &[u8]) -> Result<AheadBehind, StatusParseError> {
    let value = String::from_utf8_lossy(value);
    let mut parts = value.split_ascii_whitespace();
    let ahead = parse_signed_count(parts.next(), '+').ok_or(StatusParseError::MalformedRecord(
        "invalid branch.ab ahead count",
    ))?;
    let behind = parse_signed_count(parts.next(), '-').ok_or(StatusParseError::MalformedRecord(
        "invalid branch.ab behind count",
    ))?;

    if parts.next().is_some() {
        return Err(StatusParseError::MalformedRecord(
            "unexpected trailing branch.ab fields",
        ));
    }

    Ok(AheadBehind { ahead, behind })
}

fn parse_signed_count(value: Option<&str>, sign: char) -> Option<u32> {
    value?.strip_prefix(sign)?.parse::<u32>().ok()
}

fn fields(record: &[u8], expected: usize) -> Result<Vec<&[u8]>, StatusParseError> {
    let fields: Vec<_> = record.splitn(expected, |byte| *byte == b' ').collect();
    if fields.len() != expected {
        return Err(StatusParseError::MalformedRecord(
            "record has fewer fields than expected",
        ));
    }
    Ok(fields)
}

fn parse_xy(field: &[u8]) -> Result<(u8, u8), StatusParseError> {
    let [x, y] = field else {
        return Err(StatusParseError::MalformedRecord(
            "XY status must have two characters",
        ));
    };
    for value in [*x, *y] {
        if !matches!(
            value,
            b'.' | b'M' | b'T' | b'A' | b'D' | b'R' | b'C' | b'U' | b'?' | b'!'
        ) {
            return Err(StatusParseError::MalformedRecord(
                "XY status contains an unknown character",
            ));
        }
    }
    Ok((*x, *y))
}

fn parse_ordinary(record: &[u8]) -> Result<FileChange, StatusParseError> {
    let fields = fields(record, 9)?;
    let (x, y) = parse_xy(fields[1])?;
    Ok(FileChange {
        path: GitPath::from_bytes(fields[8].to_vec()),
        original_path: None,
        kind: classify_xy(x, y),
        staged: x != b'.',
        unstaged: y != b'.',
        conflicted: classify_xy(x, y) == FileChangeKind::Conflicted,
    })
}

fn parse_renamed_or_copied(record: &[u8]) -> Result<FileChange, StatusParseError> {
    let fields = fields(record, 10)?;
    let (x, y) = parse_xy(fields[1])?;
    let kind = if x == b'C' || y == b'C' {
        FileChangeKind::Copied
    } else {
        FileChangeKind::Renamed
    };

    Ok(FileChange {
        path: GitPath::from_bytes(fields[9].to_vec()),
        original_path: None,
        kind,
        staged: x != b'.',
        unstaged: y != b'.',
        conflicted: false,
    })
}

fn parse_unmerged(record: &[u8]) -> Result<FileChange, StatusParseError> {
    let fields = fields(record, 11)?;
    parse_xy(fields[1])?;
    Ok(FileChange {
        path: GitPath::from_bytes(fields[10].to_vec()),
        original_path: None,
        kind: FileChangeKind::Conflicted,
        // An unmerged index entry is not a normal staged change. The
        // conflicted flag is the authoritative presentation signal.
        staged: false,
        unstaged: false,
        conflicted: true,
    })
}

fn parse_untracked(record: &[u8]) -> Result<FileChange, StatusParseError> {
    let fields = fields(record, 2)?;
    Ok(FileChange {
        path: GitPath::from_bytes(fields[1].to_vec()),
        original_path: None,
        kind: FileChangeKind::Untracked,
        staged: false,
        unstaged: true,
        conflicted: false,
    })
}

fn classify_xy(x: u8, y: u8) -> FileChangeKind {
    let status = if x != b'.' { x } else { y };
    match status {
        b'A' => FileChangeKind::Added,
        b'M' => FileChangeKind::Modified,
        b'D' => FileChangeKind::Deleted,
        b'R' => FileChangeKind::Renamed,
        b'C' => FileChangeKind::Copied,
        b'T' => FileChangeKind::TypeChanged,
        b'U' => FileChangeKind::Conflicted,
        _ => FileChangeKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(parts: &[&[u8]]) -> Vec<u8> {
        let mut output = Vec::new();
        for part in parts {
            output.extend_from_slice(part);
            output.push(0);
        }
        output
    }

    #[test]
    fn parses_branch_headers_ordinary_renamed_unmerged_and_untracked_entries() {
        let output = records(&[
            b"# branch.oid 0123456789012345678901234567890123456789",
            b"# branch.head main",
            b"# branch.upstream origin/main",
            b"# branch.ab +2 -1",
            b"1 .M N... 100644 100644 100644 aaa bbb tracked.txt",
            b"1 A. N... 100644 100644 100644 aaa bbb staged.txt",
            b"2 R. N... 100644 100644 100644 aaa bbb R100 new.txt",
            b"old.txt",
            b"u UU N... 100644 100644 100644 100644 aaa bbb ccc conflict.txt",
            b"? untracked.txt",
        ]);

        let status = parse_porcelain_v2(&output).expect("valid status");

        assert_eq!(status.branch.head.as_deref(), Some("main"));
        assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!(
            status.branch.ahead_behind,
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
        assert_eq!(status.files.len(), 5);
        assert_eq!(status.files[0].kind, FileChangeKind::Modified);
        assert!(!status.files[0].staged);
        assert!(status.files[0].unstaged);
        assert_eq!(status.files[1].kind, FileChangeKind::Added);
        assert!(status.files[1].staged);
        assert_eq!(status.files[2].kind, FileChangeKind::Renamed);
        assert_eq!(
            status.files[2]
                .original_path
                .as_ref()
                .unwrap()
                .to_string_lossy(),
            "old.txt"
        );
        assert!(status.files[3].conflicted);
        assert_eq!(status.files[4].kind, FileChangeKind::Untracked);
        assert!(status.files[4].unstaged);
    }

    #[test]
    fn handles_unborn_and_detached_heads() {
        let unborn = records(&[
            b"# branch.oid (initial)",
            b"# branch.head main",
            b"? first.txt",
        ]);
        let status = parse_porcelain_v2(&unborn).expect("unborn status");
        assert!(status.branch.unborn);
        assert_eq!(status.branch.oid, None);

        let detached = records(&[
            b"# branch.oid 0123456789012345678901234567890123456789",
            b"# branch.head (detached)",
        ]);
        let status = parse_porcelain_v2(&detached).expect("detached status");
        assert!(status.branch.detached);
        assert_eq!(status.branch.head, None);
    }

    #[test]
    fn rejects_a_renamed_record_without_its_original_path() {
        let output = records(&[
            b"# branch.oid 0123456789012345678901234567890123456789",
            b"# branch.head main",
            b"2 R. N... 100644 100644 100644 aaa bbb R100 new.txt",
        ]);

        assert_eq!(
            parse_porcelain_v2(&output),
            Err(StatusParseError::MissingOriginalPath)
        );
    }
}
