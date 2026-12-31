use ghd_domain::{BranchKind, BranchRef};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BranchParseError {
    #[error("malformed branch record: {0}")]
    MalformedRecord(String),
}

/// Parse `git for-each-ref` output produced with the five-field NUL format
/// used by the Git CLI adapter.
pub fn parse_branches(stdout: &[u8]) -> Result<Vec<BranchRef>, BranchParseError> {
    let text = String::from_utf8_lossy(stdout);
    let mut branches = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }

        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() != 5 {
            return Err(BranchParseError::MalformedRecord(format!(
                "expected 5 fields, got {}",
                fields.len()
            )));
        }

        let [full_name, target_oid, upstream, head_marker, symref] = fields[..] else {
            unreachable!("field count was checked above");
        };

        // origin/HEAD and similar symbolic refs are not branches.
        if !symref.is_empty() {
            continue;
        }

        let (kind, name) = if let Some(name) = full_name.strip_prefix("refs/heads/") {
            (BranchKind::Local, name)
        } else if let Some(name) = full_name.strip_prefix("refs/remotes/") {
            (BranchKind::Remote, name)
        } else {
            continue;
        };

        if name.is_empty() || target_oid.is_empty() {
            return Err(BranchParseError::MalformedRecord(
                "branch name or target object id is empty".into(),
            ));
        }

        branches.push(BranchRef {
            name: name.to_owned(),
            full_name: full_name.to_owned(),
            target_oid: target_oid.to_owned(),
            upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
            is_head: head_marker == "*",
            kind,
        });
    }

    Ok(branches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_remote_and_skips_symbolic_refs() {
        let output = concat!(
            "refs/heads/main\0aaa\0origin/main\0*\0\n",
            "refs/heads/feature/x\0bbb\0\0\0\n",
            "refs/remotes/origin/main\0ccc\0\0\0\n",
            "refs/remotes/origin/HEAD\0ddd\0\0\0refs/remotes/origin/main\n",
        );

        let branches = parse_branches(output.as_bytes()).expect("valid branch records");

        assert_eq!(branches.len(), 3);
        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(branches[0].is_head);
        assert_eq!(branches[0].kind, BranchKind::Local);
        assert_eq!(branches[1].kind, BranchKind::Local);
        assert_eq!(branches[1].name, "feature/x");
        assert_eq!(branches[2].kind, BranchKind::Remote);
        assert_eq!(branches[2].full_name, "refs/remotes/origin/main");
        assert!(!branches[2].is_head);
    }

    #[test]
    fn rejects_a_truncated_record() {
        let error = parse_branches(b"refs/heads/main\0aaa\0origin/main\n")
            .expect_err("truncated record must fail");

        assert!(matches!(error, BranchParseError::MalformedRecord(_)));
    }
}
