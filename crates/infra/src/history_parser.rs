use ghd_domain::CommitSummary;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HistoryParseError {
    #[error("truncated Git log output: missing NUL-terminated field")]
    Truncated,

    #[error("invalid commit object id in Git log: {0}")]
    InvalidOid(String),
}

const FIELDS_PER_COMMIT: usize = 7;

/// Parse the custom NUL-delimited `git log` format used by the adapter.
///
/// Field order: oid, parents, author name, author email, author date, subject,
/// body. Commit records are separated by the newline emitted by `format:` and
/// are skipped between records, so message newlines stay inside the body.
pub fn parse_history(stdout: &[u8]) -> Result<Vec<CommitSummary>, HistoryParseError> {
    let mut cursor = 0;
    let mut commits = Vec::new();

    while cursor < stdout.len() {
        while cursor < stdout.len() && matches!(stdout[cursor], b'\r' | b'\n') {
            cursor += 1;
        }
        if cursor >= stdout.len() {
            break;
        }

        let mut fields = Vec::with_capacity(FIELDS_PER_COMMIT);
        for _ in 0..FIELDS_PER_COMMIT {
            fields.push(read_nul_field(stdout, &mut cursor)?);
        }

        let oid = decode(fields[0]);
        if !is_full_oid(&oid) {
            return Err(HistoryParseError::InvalidOid(oid));
        }

        let parent_oids = decode(fields[1])
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if parent_oids.iter().any(|oid| !is_full_oid(oid)) {
            return Err(HistoryParseError::InvalidOid(parent_oids.join(" ")));
        }

        commits.push(CommitSummary {
            oid,
            parent_oids,
            author_name: decode(fields[2]),
            author_email: decode(fields[3]),
            authored_at: decode(fields[4]),
            subject: decode(fields[5]),
            body: decode(fields[6]),
        });
    }

    Ok(commits)
}

fn read_nul_field<'a>(input: &'a [u8], cursor: &mut usize) -> Result<&'a [u8], HistoryParseError> {
    let start = *cursor;
    let Some(offset) = input[start..].iter().position(|byte| *byte == 0) else {
        return Err(HistoryParseError::Truncated);
    };
    let end = start + offset;
    *cursor = end + 1;
    Ok(&input[start..end])
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn is_full_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(
        oid: &str,
        parents: &str,
        author: &str,
        email: &str,
        date: &str,
        subject: &str,
        body: &str,
    ) -> Vec<u8> {
        let mut output = Vec::new();
        for field in [oid, parents, author, email, date, subject, body] {
            output.extend_from_slice(field.as_bytes());
            output.push(0);
        }
        output.push(b'\n');
        output
    }

    #[test]
    fn parses_multiple_commits_and_preserves_body_newlines() {
        let second = record(
            "2222222222222222222222222222222222222222",
            "1111111111111111111111111111111111111111",
            "Test User",
            "test@example.invalid",
            "2026-12-28T21:00:00+08:00",
            "Second commit",
            "Body line 1\nBody line 2\n",
        );
        let first = record(
            "1111111111111111111111111111111111111111",
            "",
            "Test User",
            "test@example.invalid",
            "2026-12-28T20:00:00+08:00",
            "First commit",
            "",
        );
        let mut output = second;
        output.extend_from_slice(&first);

        let commits = parse_history(&output).expect("valid history");

        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].subject, "Second commit");
        assert_eq!(commits[0].parent_oids.len(), 1);
        assert_eq!(commits[0].body, "Body line 1\nBody line 2\n");
        assert!(commits[1].parent_oids.is_empty());
        assert_eq!(commits[1].author_email, "test@example.invalid");
    }

    #[test]
    fn rejects_truncated_commit_output() {
        let error = parse_history(b"only-one-field\0").expect_err("missing fields must fail");

        assert_eq!(error, HistoryParseError::Truncated);
    }

    #[test]
    fn rejects_an_invalid_object_id() {
        let output = record(
            "not-an-oid",
            "",
            "Test",
            "test@example.invalid",
            "date",
            "s",
            "",
        );

        assert!(matches!(
            parse_history(&output),
            Err(HistoryParseError::InvalidOid(_))
        ));
    }
}
