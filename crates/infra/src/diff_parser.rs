use ghd_domain::{
    CombinedConflictDiff, CombinedConflictHunk, CombinedConflictLine, DiffHunk, DiffLine,
    DiffLineKind, DiffLineSelection, FileDiff,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DiffParseError {
    #[error("invalid unified diff hunk header: {0}")]
    InvalidHunkHeader(String),

    #[error("combined diffs are not supported by the read slice")]
    CombinedDiff,

    #[error("a patch can contain only one file diff")]
    MultipleFilePatch,

    #[error("only added or removed lines can be selected")]
    InvalidLineSelection,

    #[error("the selected lines would change an unselected final-newline boundary")]
    UnsupportedLineSelection,
}

#[derive(Debug, Clone)]
struct HunkHeader {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    section_heading: Option<String>,
}

/// Parse the subset of unified diff output used for a single file.
///
/// The caller requests the patch explicitly. Combined diffs (`@@@`) are a
/// different format and are rejected rather than silently mis-rendered.
pub fn parse_unified_diff(stdout: &[u8]) -> Result<FileDiff, DiffParseError> {
    let lines: Vec<&[u8]> = stdout.split(|byte| *byte == b'\n').collect();
    let mut diff = FileDiff::default();
    let mut index = 0;

    while index < lines.len() {
        let line = strip_cr(lines[index]);

        if is_binary_marker(line) {
            diff.is_binary = true;
            index += 1;
            continue;
        }

        if line.starts_with(b"@@@") {
            return Err(DiffParseError::CombinedDiff);
        }

        if let Some(header) = parse_hunk_header(line)? {
            index += 1;
            let (hunk, next_index) = parse_hunk(&lines, index, header)?;
            diff.hunks.push(hunk);
            index = next_index;
            continue;
        }

        index += 1;
    }

    Ok(diff)
}

/// Build a one-file patch containing the selected hunks from raw Git diff
/// output, preserving the original bytes (including CRLF line endings and
/// no-newline notes).
///
/// Indices are sorted and deduplicated so patch hunks stay in file order.
/// `None` means at least one requested hunk index is not present. The caller
/// already knows which side of the diff it requested; with `--reverse` the
/// same patch unstages only the selected changes.
pub(crate) fn extract_hunks_patch(
    stdout: &[u8],
    hunk_indices: &[usize],
) -> Result<Option<Vec<u8>>, DiffParseError> {
    let Some(layout) = RawHunkLayout::scan(stdout)? else {
        return Ok(None);
    };
    let mut selected = hunk_indices.to_vec();
    selected.sort_unstable();
    selected.dedup();
    if selected.is_empty()
        || selected
            .iter()
            .any(|index| *index >= layout.hunk_starts.len())
    {
        return Ok(None);
    }

    let mut patch = Vec::new();
    for raw in &layout.lines[..layout.header_end] {
        patch.extend_from_slice(raw);
    }
    for hunk_index in selected {
        let start = layout.hunk_starts[hunk_index];
        let end = layout.hunk_end(hunk_index);
        for raw in &layout.lines[start..end] {
            patch.extend_from_slice(raw);
        }
    }
    Ok(Some(patch))
}

/// Build one patch that applies only the selected added/removed lines.
///
/// `source_staged == false` starts from the unstaged diff and builds a forward
/// index patch (the index is the old side). `source_staged == true` starts
/// from the staged diff and builds a patch from the current index back toward
/// HEAD (the index is the old side), so the caller applies it forward without
/// `--reverse`. In both cases unselected change lines are turned into context
/// or omitted, hunk counts are recalculated, and starts account for earlier
/// selected hunks. CRLF and no-newline notes are copied from the original raw
/// diff bytes. `None` means a requested hunk/line is outside the current diff.
pub(crate) fn extract_lines_patch(
    stdout: &[u8],
    source_staged: bool,
    line_selections: &[DiffLineSelection],
) -> Result<Option<Vec<u8>>, DiffParseError> {
    let mut selected = line_selections.to_vec();
    selected.sort_unstable();
    selected.dedup();
    if selected.is_empty() {
        return Ok(None);
    }
    let Some(layout) = RawHunkLayout::scan(stdout)? else {
        return Ok(None);
    };
    let mut by_hunk: Vec<Vec<usize>> = vec![Vec::new(); layout.hunk_starts.len()];
    for selection in selected {
        let Some(lines) = by_hunk.get_mut(selection.hunk_index) else {
            return Ok(None);
        };
        lines.push(selection.line_index);
    }

    let mut patch = Vec::new();
    for raw in &layout.lines[..layout.header_end] {
        patch.extend_from_slice(raw);
    }
    let mut line_delta = 0i64;
    for (hunk_index, &hunk_start) in layout.hunk_starts.iter().enumerate() {
        let selected_lines = &by_hunk[hunk_index];
        if selected_lines.is_empty() {
            continue;
        }
        let hunk_end = layout.hunk_end(hunk_index);
        let raw_lines = collect_raw_hunk_lines(&layout.lines, hunk_start, hunk_end);
        for line_index in selected_lines {
            let Some(raw) = raw_lines.get(*line_index) else {
                return Ok(None);
            };
            let line = strip_line_ending(raw);
            if !matches!(line.first(), Some(b'+') | Some(b'-')) {
                return Err(DiffParseError::InvalidLineSelection);
            }
        }
        let header = parse_hunk_header(strip_line_ending(layout.lines[hunk_start]))?
            .ok_or_else(|| DiffParseError::InvalidHunkHeader("missing hunk header".into()))?;
        let mut output = Vec::new();
        let mut old_count = 0u32;
        let mut new_count = 0u32;
        let mut old_closed = false;
        let mut new_closed = false;
        let mut previous_kept = false;
        let mut last_prefix = b' ';

        for (line_index, raw) in raw_lines.iter().enumerate() {
            let line = strip_line_ending(raw);
            let kind = line[0];
            let is_selected = selected_lines.binary_search(&line_index).is_ok();
            match kind {
                b' ' => {
                    if old_closed || new_closed {
                        return Err(DiffParseError::UnsupportedLineSelection);
                    }
                    output.extend_from_slice(raw);
                    old_count += 1;
                    new_count += 1;
                    last_prefix = b' ';
                    previous_kept = true;
                }
                b'+' => {
                    if source_staged {
                        if is_selected {
                            if old_closed {
                                return Err(DiffParseError::UnsupportedLineSelection);
                            }
                            output.push(b'-');
                            output.extend_from_slice(&raw[1..]);
                            old_count += 1;
                            last_prefix = b'-';
                            previous_kept = true;
                        } else {
                            if old_closed || new_closed {
                                return Err(DiffParseError::UnsupportedLineSelection);
                            }
                            output.push(b' ');
                            output.extend_from_slice(&raw[1..]);
                            old_count += 1;
                            new_count += 1;
                            last_prefix = b' ';
                            previous_kept = true;
                        }
                    } else if is_selected {
                        if new_closed {
                            return Err(DiffParseError::UnsupportedLineSelection);
                        }
                        output.extend_from_slice(raw);
                        new_count += 1;
                        last_prefix = b'+';
                        previous_kept = true;
                    } else {
                        previous_kept = false;
                    }
                }
                b'-' => {
                    if source_staged {
                        if is_selected {
                            if new_closed {
                                return Err(DiffParseError::UnsupportedLineSelection);
                            }
                            output.push(b'+');
                            output.extend_from_slice(&raw[1..]);
                            new_count += 1;
                            last_prefix = b'+';
                            previous_kept = true;
                        } else {
                            previous_kept = false;
                        }
                    } else if is_selected {
                        if old_closed {
                            return Err(DiffParseError::UnsupportedLineSelection);
                        }
                        output.extend_from_slice(raw);
                        old_count += 1;
                        last_prefix = b'-';
                        previous_kept = true;
                    } else {
                        if old_closed || new_closed {
                            return Err(DiffParseError::UnsupportedLineSelection);
                        }
                        output.push(b' ');
                        output.extend_from_slice(&raw[1..]);
                        old_count += 1;
                        new_count += 1;
                        last_prefix = b' ';
                        previous_kept = true;
                    }
                }
                b'\\' => {
                    if previous_kept {
                        output.extend_from_slice(raw);
                        match last_prefix {
                            b' ' => {
                                old_closed = true;
                                new_closed = true;
                            }
                            b'-' => old_closed = true,
                            b'+' => new_closed = true,
                            _ => {}
                        }
                    }
                    previous_kept = false;
                }
                _ => break,
            }
        }

        let (old_start, expected_old_count) = if source_staged {
            (header.new_start, header.new_count)
        } else {
            (header.old_start, header.old_count)
        };
        if old_count != expected_old_count {
            return Err(DiffParseError::InvalidHunkHeader(format!(
                "hunk recount mismatch: expected {expected_old_count} old-side lines, got {old_count}"
            )));
        }
        let new_start = patch_new_start(old_start, old_count, new_count, line_delta);
        let mut hunk_header =
            format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@").into_bytes();
        if let Some(heading) = header.section_heading.as_deref() {
            hunk_header.push(b' ');
            hunk_header.extend_from_slice(heading.as_bytes());
        }
        hunk_header.push(b'\n');
        patch.extend_from_slice(&hunk_header);
        patch.extend_from_slice(&output);
        line_delta += i64::from(new_count) - i64::from(old_count);
    }
    Ok(Some(patch))
}

struct RawHunkLayout<'a> {
    lines: Vec<&'a [u8]>,
    header_end: usize,
    hunk_starts: Vec<usize>,
}

impl<'a> RawHunkLayout<'a> {
    fn scan(stdout: &'a [u8]) -> Result<Option<Self>, DiffParseError> {
        let lines: Vec<&[u8]> = stdout.split_inclusive(|byte| *byte == b'\n').collect();
        let mut header_end = None;
        let mut hunk_starts = Vec::new();
        let mut file_headers = 0usize;
        for (index, raw) in lines.iter().enumerate() {
            let line = strip_line_ending(raw);
            if line.starts_with(b"@@@") {
                return Err(DiffParseError::CombinedDiff);
            }
            if line.starts_with(b"diff --git ") {
                file_headers += 1;
            }
            if parse_hunk_header(line)?.is_some() {
                if header_end.is_none() {
                    header_end = Some(index);
                }
                hunk_starts.push(index);
            }
        }
        if file_headers > 1 {
            return Err(DiffParseError::MultipleFilePatch);
        }
        let Some(header_end) = header_end else {
            return Ok(None);
        };
        Ok(Some(Self {
            lines,
            header_end,
            hunk_starts,
        }))
    }

    fn hunk_end(&self, hunk_index: usize) -> usize {
        self.hunk_starts
            .get(hunk_index + 1)
            .copied()
            .unwrap_or(self.lines.len())
    }
}

fn collect_raw_hunk_lines<'a>(
    lines: &[&'a [u8]],
    hunk_start: usize,
    hunk_end: usize,
) -> Vec<&'a [u8]> {
    let mut result = Vec::new();
    let Some(candidates) = lines.get(hunk_start + 1..hunk_end) else {
        return result;
    };
    for raw in candidates {
        let line = strip_line_ending(raw);
        if line.is_empty() || !matches!(line[0], b' ' | b'+' | b'-' | b'\\') {
            break;
        }
        result.push(*raw);
    }
    result
}

fn patch_new_start(old_start: u32, old_count: u32, new_count: u32, delta_before: i64) -> u32 {
    let base = i64::from(old_start) + delta_before;
    let value = if old_count == 0 {
        base + 1
    } else if new_count == 0 {
        base - 1
    } else {
        base
    };
    value.clamp(0, i64::from(u32::MAX)) as u32
}

fn strip_line_ending(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Parse the combined (`git diff --cc`) format used for conflicted files.
///
/// Each content line starts with one column per combined parent. A standard
/// two-parent conflict therefore has a two-character prefix such as `++`, ` +`,
/// or `+ `. The raw prefix is preserved for display; the hunk header is kept
/// verbatim because its repeated range syntax is easier to audit than a lossy
/// reconstructed summary.
pub fn parse_combined_diff(stdout: &[u8]) -> CombinedConflictDiff {
    let lines: Vec<&[u8]> = stdout.split(|byte| *byte == b'\n').collect();
    let mut diff = CombinedConflictDiff::default();
    let mut index = 0;

    while index < lines.len() {
        let line = strip_cr(lines[index]);
        index += 1;
        if is_binary_marker(line) {
            diff.is_binary = true;
            continue;
        }
        if line.starts_with(b"* Unmerged path ") {
            diff.unmerged_path = true;
            continue;
        }

        let at_count = line.iter().take_while(|byte| **byte == b'@').count();
        if at_count < 3 {
            continue;
        }
        let parent_count = at_count - 1;
        let header = decode(line);
        let mut hunk_lines = Vec::new();
        while index < lines.len() {
            let raw = lines[index];
            let next = strip_cr(raw);
            if next.is_empty() {
                index += 1;
                break;
            }
            if next.starts_with(b"@@@")
                || next.starts_with(b"diff --cc ")
                || next.starts_with(b"diff --git ")
            {
                break;
            }
            if let Some(rest) = next.strip_prefix(b"\\") {
                hunk_lines.push(CombinedConflictLine {
                    prefix: "\\".into(),
                    content: decode(rest).trim_start().to_owned(),
                });
                index += 1;
                continue;
            }
            if next.len() < parent_count {
                // A malformed or truncated line is still shown verbatim rather
                // than silently dropping the visible conflict content.
                hunk_lines.push(CombinedConflictLine {
                    prefix: String::new(),
                    content: decode(next),
                });
                index += 1;
                continue;
            }
            let (prefix, content) = next.split_at(parent_count);
            hunk_lines.push(CombinedConflictLine {
                prefix: decode(prefix),
                content: decode(content),
            });
            index += 1;
        }
        diff.hunks.push(CombinedConflictHunk {
            header,
            lines: hunk_lines,
        });
    }

    diff
}

fn parse_hunk(
    lines: &[&[u8]],
    mut index: usize,
    header: HunkHeader,
) -> Result<(DiffHunk, usize), DiffParseError> {
    let mut old_line = header.old_start;
    let mut new_line = header.new_start;
    let mut hunk_lines = Vec::new();

    while index < lines.len() {
        let line = strip_cr(lines[index]);
        if line.starts_with(b"@@ ") || line.starts_with(b"@@@") || line.starts_with(b"diff --git ")
        {
            break;
        }
        if line.is_empty() {
            index += 1;
            break;
        }

        match line[0] {
            b' ' => {
                hunk_lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    content: decode(&line[1..]),
                    old_line: Some(old_line),
                    new_line: Some(new_line),
                });
                old_line = old_line.saturating_add(1);
                new_line = new_line.saturating_add(1);
            }
            b'+' => {
                hunk_lines.push(DiffLine {
                    kind: DiffLineKind::Addition,
                    content: decode(&line[1..]),
                    old_line: None,
                    new_line: Some(new_line),
                });
                new_line = new_line.saturating_add(1);
            }
            b'-' => {
                hunk_lines.push(DiffLine {
                    kind: DiffLineKind::Deletion,
                    content: decode(&line[1..]),
                    old_line: Some(old_line),
                    new_line: None,
                });
                old_line = old_line.saturating_add(1);
            }
            b'\\' => {
                hunk_lines.push(DiffLine {
                    kind: DiffLineKind::Note,
                    content: decode(line),
                    old_line: None,
                    new_line: None,
                });
            }
            _ => break,
        }
        index += 1;
    }

    Ok((
        DiffHunk {
            old_start: header.old_start,
            old_count: header.old_count,
            new_start: header.new_start,
            new_count: header.new_count,
            section_heading: header.section_heading,
            lines: hunk_lines,
        },
        index,
    ))
}

fn parse_hunk_header(line: &[u8]) -> Result<Option<HunkHeader>, DiffParseError> {
    if !line.starts_with(b"@@ ") {
        return Ok(None);
    }

    let text = std::str::from_utf8(line)
        .map_err(|_| DiffParseError::InvalidHunkHeader("header is not UTF-8".into()))?;
    let rest = text
        .strip_prefix("@@ -")
        .ok_or_else(|| DiffParseError::InvalidHunkHeader(text.to_owned()))?;
    let (old_part, rest) = rest
        .split_once(" +")
        .ok_or_else(|| DiffParseError::InvalidHunkHeader(text.to_owned()))?;
    let (new_part, rest) = rest
        .split_once(" @@")
        .ok_or_else(|| DiffParseError::InvalidHunkHeader(text.to_owned()))?;
    let (old_start, old_count) = parse_range(old_part, text)?;
    let (new_start, new_count) = parse_range(new_part, text)?;
    let section = rest.trim_start();
    let section_heading = (!section.is_empty()).then(|| section.to_owned());

    Ok(Some(HunkHeader {
        old_start,
        old_count,
        new_start,
        new_count,
        section_heading,
    }))
}

fn parse_range(value: &str, full_header: &str) -> Result<(u32, u32), DiffParseError> {
    let (start, count) = match value.split_once(',') {
        Some((start, count)) => (start, Some(count)),
        None => (value, None),
    };
    let start = start
        .parse::<u32>()
        .map_err(|_| DiffParseError::InvalidHunkHeader(full_header.to_owned()))?;
    let count = match count {
        Some(count) => count
            .parse::<u32>()
            .map_err(|_| DiffParseError::InvalidHunkHeader(full_header.to_owned()))?,
        None => 1,
    };
    Ok((start, count))
}

fn is_binary_marker(line: &[u8]) -> bool {
    line == b"GIT binary patch"
        || (line.starts_with(b"Binary files ") && line.ends_with(b" differ"))
}

fn strip_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(lines: &[&str]) -> Vec<u8> {
        lines.join("\n").into_bytes()
    }

    #[test]
    fn parses_hunks_line_numbers_counts_and_no_newline_note() {
        let output = patch(&[
            "diff --git a/tracked.txt b/tracked.txt",
            "index 1111111..2222222 100644",
            "--- a/tracked.txt",
            "+++ b/tracked.txt",
            "@@ -1,3 +1,4 @@ fn demo()",
            " one",
            "-two",
            "+TWO",
            " three",
            "+four",
            "\\ No newline at end of file",
        ]);

        let diff = parse_unified_diff(&output).expect("valid diff");

        assert!(!diff.is_binary);
        assert_eq!(diff.hunks.len(), 1);
        let hunk = &diff.hunks[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count
            ),
            (1, 3, 1, 4)
        );
        assert_eq!(hunk.lines.len(), 6);
        assert_eq!(hunk.lines[0].kind, DiffLineKind::Context);
        assert_eq!(hunk.lines[1].kind, DiffLineKind::Deletion);
        assert_eq!(hunk.lines[1].old_line, Some(2));
        assert_eq!(hunk.lines[2].new_line, Some(2));
        assert_eq!(hunk.lines[5].kind, DiffLineKind::Note);
        assert_eq!(diff.added_line_count(), 2);
        assert_eq!(diff.removed_line_count(), 1);
    }

    #[test]
    fn detects_binary_diff_markers() {
        let output = patch(&[
            "diff --git a/image.png b/image.png",
            "Binary files a/image.png and b/image.png differ",
        ]);

        let diff = parse_unified_diff(&output).expect("valid binary diff");

        assert!(diff.is_binary);
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn parses_a_second_hunk_without_an_omitted_count() {
        let output = patch(&[
            "@@ -1,2 +1,2 @@",
            " same",
            "-old",
            "+new",
            "@@ -9 +9 @@ heading",
            "-nine",
            "+NINE",
        ]);

        let diff = parse_unified_diff(&output).expect("valid diff");

        assert_eq!(diff.hunks.len(), 2);
        assert_eq!(diff.hunks[0].section_heading, None);
        assert_eq!(diff.hunks[1].old_start, 9);
        assert_eq!(diff.hunks[1].old_count, 1);
        assert_eq!(diff.hunks[1].section_heading.as_deref(), Some("heading"));
    }

    #[test]
    fn rejects_combined_diff_output() {
        let output = patch(&[
            "diff --cc conflict.txt",
            "@@@ -1,1 -1,1 +1,2 @@@",
            "++<<<<<<< HEAD",
        ]);

        assert_eq!(
            parse_unified_diff(&output),
            Err(DiffParseError::CombinedDiff)
        );
    }

    #[test]
    fn parses_combined_two_parent_prefixes_and_hunk_headers() {
        let output = patch(&[
            "diff --cc conflict.txt",
            "index 1111111,2222222..0000000",
            "--- a/conflict.txt",
            "+++ b/conflict.txt",
            "@@@ -1,1 -1,1 +1,5 @@@",
            "++<<<<<<< HEAD",
            " +main",
            "++=======",
            "+ feature",
            "++>>>>>>> feature",
        ]);

        let diff = parse_combined_diff(&output);

        assert!(!diff.is_binary);
        assert!(!diff.unmerged_path);
        assert_eq!(diff.hunks.len(), 1);
        let hunk = &diff.hunks[0];
        assert_eq!(hunk.header, "@@@ -1,1 -1,1 +1,5 @@@");
        assert_eq!(
            hunk.lines
                .iter()
                .map(|line| (line.prefix.as_str(), line.content.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("++", "<<<<<<< HEAD"),
                (" +", "main"),
                ("++", "======="),
                ("+ ", "feature"),
                ("++", ">>>>>>> feature"),
            ]
        );

        let with_note = parse_combined_diff(&patch(&[
            "diff --cc conflict.txt",
            "@@@ -1,1 -1,1 +1,2 @@@",
            "++one",
            "\\ No newline at end of file",
        ]));
        assert_eq!(with_note.hunks[0].lines[1].prefix, "\\");
        assert_eq!(
            with_note.hunks[0].lines[1].content,
            "No newline at end of file"
        );

        let crlf = parse_combined_diff(b"@@@ -1,1 -1,1 +1,2 @@@\r\n++one\r\n+ two\r\n");
        assert_eq!(crlf.hunks[0].lines[0].prefix, "++");
        assert_eq!(crlf.hunks[0].lines[0].content, "one");
        assert_eq!(crlf.hunks[0].lines[1].prefix, "+ ");
        assert_eq!(crlf.hunks[0].lines[1].content, "two");
    }

    #[test]
    fn combined_diff_recognizes_binary_and_unmerged_path_markers() {
        let binary = parse_combined_diff(&patch(&[
            "diff --cc bin.dat",
            "index 1111111,2222222..0000000",
            "Binary files differ",
        ]));
        assert!(binary.is_binary);
        assert!(binary.hunks.is_empty());
        assert!(!binary.unmerged_path);

        let unmerged = parse_combined_diff(b"* Unmerged path delete-me.txt\n");
        assert!(unmerged.unmerged_path);
        assert!(unmerged.hunks.is_empty());
        assert!(!unmerged.is_binary);
    }

    #[test]
    fn extracts_one_hunk_with_original_crlf_and_no_newline_bytes() {
        let raw: Vec<u8> = [
            b"diff --git a/notes.txt b/notes.txt\n".as_slice(),
            b"index 1111111..2222222 100644\n",
            b"--- a/notes.txt\n",
            b"+++ b/notes.txt\n",
            b"@@ -1,3 +1,3 @@\n",
            b" one\r\n",
            b"-two\r\n",
            b"+TWO\r\n",
            b" three\r\n",
            b"@@ -20,2 +20,2 @@ heading\n",
            b" twenty\n",
            b"-last\n",
            b"+LAST\n",
            b"\\ No newline at end of file\n",
        ]
        .concat();

        let first = extract_hunks_patch(&raw, &[0])
            .expect("parse the first hunk")
            .expect("first hunk exists");
        let first = String::from_utf8(first).expect("patch is UTF-8 in this fixture");
        assert!(first.starts_with("diff --git a/notes.txt b/notes.txt\n"));
        assert!(
            first.contains("+TWO\r\n"),
            "CRLF bytes are preserved in the selected hunk"
        );
        assert!(!first.contains("+LAST"), "the second hunk is not included");

        let second = extract_hunks_patch(&raw, &[1])
            .expect("parse the second hunk")
            .expect("second hunk exists");
        let second = String::from_utf8(second).expect("patch is UTF-8 in this fixture");
        assert!(second.starts_with("diff --git a/notes.txt b/notes.txt\n"));
        assert!(second.contains("@@ -20,2 +20,2 @@ heading\n"));
        assert!(second.ends_with("\\ No newline at end of file\n"));
        assert!(!second.contains("+TWO"), "the first hunk is not included");
        let both = extract_hunks_patch(&raw, &[1, 0])
            .expect("parse both hunks")
            .expect("both hunks exist");
        let both = String::from_utf8(both).expect("patch is UTF-8 in this fixture");
        assert_eq!(both.matches("diff --git ").count(), 1);
        assert!(
            both.find("@@ -1,3 +1,3 @@").expect("first header")
                < both
                    .find("@@ -20,2 +20,2 @@ heading")
                    .expect("second header"),
            "selected hunks are emitted in file order even when requested out of order"
        );
        assert!(both.contains("+TWO\r\n"));
        assert!(both.ends_with("\\ No newline at end of file\n"));
        assert_eq!(
            extract_hunks_patch(&raw, &[2]).expect("out-of-range is not an error"),
            None
        );
        assert_eq!(
            extract_hunks_patch(&raw, &[0, 2]).expect("mixed valid and invalid indices"),
            None
        );
    }

    #[test]
    fn hunk_patch_rejects_combined_and_multifile_and_accepts_binary_as_no_hunk() {
        assert_eq!(
            extract_hunks_patch(b"diff --cc c.txt\n@@@ -1,1 -1,1 +1,1 @@@\n", &[0]),
            Err(DiffParseError::CombinedDiff)
        );
        assert_eq!(
            extract_hunks_patch(
                b"diff --git a/a b/a\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/b b/b\n@@ -1 +1 @@\n-c\n+d\n",
                &[0]
            ),
            Err(DiffParseError::MultipleFilePatch)
        );
        assert_eq!(
            extract_hunks_patch(
                b"diff --git a/image.bin b/image.bin\nBinary files a/image.bin and b/image.bin differ\n",
                &[0]
            )
            .expect("binary diff needs no hunk"),
            None
        );
    }

    #[test]
    fn line_patch_stages_and_unstages_selected_change_lines_with_recounted_hunks() {
        let mut raw = patch(&[
            "diff --git a/notes.txt b/notes.txt",
            "index 1111111..2222222 100644",
            "--- a/notes.txt",
            "+++ b/notes.txt",
            "@@ -1,5 +1,5 @@",
            " one",
            "-two",
            "+TWO",
            " three",
            " four",
            " five",
            "@@ -20,4 +20,4 @@ heading",
            " twenty",
            "-twentyone",
            "+TWENTYONE",
            " twentytwo",
            " twentythree",
        ]);
        raw.push(b'\n');
        let selections = [
            DiffLineSelection {
                hunk_index: 1,
                line_index: 1,
            },
            DiffLineSelection {
                hunk_index: 0,
                line_index: 2,
            },
            DiffLineSelection {
                hunk_index: 1,
                line_index: 1,
            },
        ];

        let staged = extract_lines_patch(&raw, false, &selections)
            .expect("partial stage patch")
            .expect("selected lines exist");
        assert_eq!(
            String::from_utf8(staged).expect("UTF-8 test patch"),
            concat!(
                "diff --git a/notes.txt b/notes.txt\n",
                "index 1111111..2222222 100644\n",
                "--- a/notes.txt\n",
                "+++ b/notes.txt\n",
                "@@ -1,5 +1,6 @@\n",
                " one\n",
                " two\n",
                "+TWO\n",
                " three\n",
                " four\n",
                " five\n",
                "@@ -20,4 +21,3 @@ heading\n",
                " twenty\n",
                "-twentyone\n",
                " twentytwo\n",
                " twentythree\n",
            ),
            "unselected deletion becomes context, unselected addition is omitted, and the second start follows the first delta"
        );

        let unstaged = extract_lines_patch(&raw, true, &selections)
            .expect("partial unstage patch")
            .expect("selected lines exist");
        assert_eq!(
            String::from_utf8(unstaged).expect("UTF-8 test patch"),
            concat!(
                "diff --git a/notes.txt b/notes.txt\n",
                "index 1111111..2222222 100644\n",
                "--- a/notes.txt\n",
                "+++ b/notes.txt\n",
                "@@ -1,5 +1,4 @@\n",
                " one\n",
                "-TWO\n",
                " three\n",
                " four\n",
                " five\n",
                "@@ -20,4 +19,5 @@ heading\n",
                " twenty\n",
                "+twentyone\n",
                " TWENTYONE\n",
                " twentytwo\n",
                " twentythree\n",
            ),
            "unstage builds a forward patch from the current index, flipping selected additions/deletions"
        );
    }

    #[test]
    fn line_patch_preserves_crlf_and_no_newline_notes_and_rejects_unselected_boundaries() {
        let crlf: Vec<u8> = [
            b"diff --git a/crlf.txt b/crlf.txt\n".as_slice(),
            b"index 1111111..2222222 100644\n",
            b"--- a/crlf.txt\n",
            b"+++ b/crlf.txt\n",
            b"@@ -1,2 +1,2 @@\n",
            b" keep\r\n",
            b"-last\r\n",
            b"+LAST\r\n",
            b"\\ No newline at end of file\n",
        ]
        .concat();
        let no_newline_addition = [DiffLineSelection {
            hunk_index: 0,
            line_index: 2,
        }];
        let addition_patch = extract_lines_patch(&crlf, false, &no_newline_addition)
            .expect("partial addition patch")
            .expect("the addition exists");
        let addition_text = String::from_utf8(addition_patch).expect("UTF-8 test patch");
        assert!(addition_text.contains("@@ -1,2 +1,3 @@\n"));
        assert!(addition_text.contains(" keep\r\n last\r\n+LAST\r\n"));
        assert!(addition_text.ends_with("\\ No newline at end of file\n"));

        let no_newline_deletion = [DiffLineSelection {
            hunk_index: 0,
            line_index: 1,
        }];
        let deletion_patch = extract_lines_patch(&crlf, false, &no_newline_deletion)
            .expect("partial deletion patch")
            .expect("the deletion exists");
        let deletion_text = String::from_utf8(deletion_patch).expect("UTF-8 test patch");
        assert!(deletion_text.contains("@@ -1,2 +1,1 @@\n"));
        assert!(deletion_text.ends_with(" keep\r\n-last\r\n"));
        assert!(!deletion_text.contains("No newline"));

        let boundary: Vec<u8> = [
            b"diff --git a/nonewline.txt b/nonewline.txt\n".as_slice(),
            b"index 1111111..2222222 100644\n",
            b"--- a/nonewline.txt\n",
            b"+++ b/nonewline.txt\n",
            b"@@ -1,2 +1,2 @@\n",
            b" keep\n",
            b"-last\n",
            b"\\ No newline at end of file\n",
            b"+LAST\n",
        ]
        .concat();
        let addition = [DiffLineSelection {
            hunk_index: 0,
            line_index: 3,
        }];
        let deletion = [DiffLineSelection {
            hunk_index: 0,
            line_index: 1,
        }];
        assert_eq!(
            extract_lines_patch(&boundary, false, &addition),
            Err(DiffParseError::UnsupportedLineSelection)
        );
        assert_eq!(
            extract_lines_patch(&boundary, true, &deletion),
            Err(DiffParseError::UnsupportedLineSelection)
        );
        assert!(
            extract_lines_patch(&boundary, false, &deletion)
                .expect("deleting the old no-newline line is representable")
                .is_some()
        );
        assert!(
            extract_lines_patch(&boundary, true, &addition)
                .expect("removing the staged addition is representable")
                .is_some()
        );
    }

    #[test]
    fn line_patch_rejects_non_change_targets_and_missing_lines() {
        let mut raw = patch(&[
            "diff --git a/a.txt b/a.txt",
            "@@ -1,2 +1,2 @@",
            " one",
            "-two",
            "+TWO",
        ]);
        raw.push(b'\n');
        let context = [DiffLineSelection {
            hunk_index: 0,
            line_index: 0,
        }];
        assert_eq!(
            extract_lines_patch(&raw, false, &context),
            Err(DiffParseError::InvalidLineSelection)
        );
        assert_eq!(extract_lines_patch(&raw, false, &[]), Ok(None));
        assert_eq!(
            extract_lines_patch(
                &raw,
                false,
                &[DiffLineSelection {
                    hunk_index: 9,
                    line_index: 0,
                }]
            ),
            Ok(None)
        );
        assert_eq!(
            extract_lines_patch(
                &raw,
                false,
                &[DiffLineSelection {
                    hunk_index: 0,
                    line_index: 99,
                }]
            ),
            Ok(None)
        );
        assert_eq!(
            extract_lines_patch(
                b"diff --cc c.txt\n@@@ -1,1 -1,1 +1,1 @@@\n",
                false,
                &[DiffLineSelection {
                    hunk_index: 0,
                    line_index: 0,
                }]
            ),
            Err(DiffParseError::CombinedDiff)
        );
    }
}
