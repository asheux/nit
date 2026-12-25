//! Prepare display rows on the Git worker. Selections, line numbers, hunk
//! navigation and Follow up all use the same preview row indices.
use nit_core::state::ChangeReview;

/// Git prefixes both sides of a patch path and may C-quote their bytes.
fn unquote(line: &str) -> Option<String> {
    let raw = line.trim_end_matches('\t');
    let decoded = if let Some(raw) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut bytes = Vec::new();
        let mut it = raw.bytes();
        while let Some(b) = it.next() {
            if b != b'\\' {
                bytes.push(b);
                continue;
            }
            let n = it.next()?;
            bytes.push(match n {
                b'0'..=b'3' => {
                    let lo = it.next()?.checked_sub(b'0')?;
                    let hi = it.next()?.checked_sub(b'0')?;
                    if lo > 7 || hi > 7 {
                        return None;
                    }
                    ((n - b'0') << 6) | (lo << 3) | hi
                }
                b't' => b'\t',
                b'n' => b'\n',
                b'r' => b'\r',
                b'v' => 11,
                b'f' => 12,
                b'a' => 7,
                b'b' => 8,
                b'"' | b'\\' => n,
                _ => return None,
            });
        }
        String::from_utf8(bytes).ok()?
    } else {
        raw.to_owned()
    };
    Some(decoded)
}

pub(crate) fn path_header(line: &str) -> Option<String> {
    let decoded = unquote(line)?;
    decoded
        .strip_prefix("b/")
        .or_else(|| decoded.strip_prefix("a/"))
        .map(str::to_owned)
}

// A pure rename, a mode change or a binary patch has no ---/+++ pair.
// In the equal-path case the two prefixed names have identical byte lengths,
// even when the name itself contains " b/" or a quoted escape.
pub(super) fn filename(header: &[String]) -> Option<String> {
    for row in header.iter().rev() {
        if let Some(raw) = row
            .strip_prefix("+++ ")
            .or_else(|| row.strip_prefix("--- "))
        {
            if let Some(name) = path_header(raw) {
                return Some(name);
            }
        }
        if let Some(raw) = row
            .strip_prefix("rename to ")
            .or_else(|| row.strip_prefix("copy to "))
        {
            return unquote(raw);
        }
    }
    let pair = header.first()?.strip_prefix("diff --git ")?;
    let middle = pair.len() / 2;
    let old = path_header(pair.get(..middle)?)?;
    let new = path_header(pair.get(middle + 1..)?)?;
    (old == new).then_some(new)
}

fn section(row: &str) -> bool {
    row.starts_with("diff --") || matches!(row, "Staged" | "Unstaged" | "Merge conflict")
}

fn range_start(raw: &str, sign: char) -> Option<usize> {
    raw.strip_prefix(sign)?.split(',').next()?.parse().ok()
}

pub(crate) fn ranges(row: &str) -> Option<(usize, usize)> {
    let mut parts = row.strip_prefix("@@ ")?.split_whitespace();
    let old = range_start(parts.next()?, '-')?;
    let new = range_start(parts.next()?, '+')?;
    (parts.next()? == "@@").then_some((old, new))
}

fn heading(raw: &str) -> String {
    let marker = if raw.starts_with("@@@") { "@@@" } else { "@@" };
    let Some((range, context)) = raw[marker.len()..].split_once(marker) else {
        return raw.to_owned();
    };
    let context = context.trim();
    if context.is_empty() {
        range.trim().into()
    } else {
        format!("{}  ·  {context}", range.trim())
    }
}

pub(crate) fn prepare(review: &mut ChangeReview) {
    let rows = std::mem::take(&mut review.preview);
    let history = review.preview_commit.is_some();
    let both = rows.iter().any(|s| s == "Staged") && rows.iter().any(|s| s == "Unstaged");
    let mut skipped_path = false;
    for block in rows.chunk_by(|_, row| !section(row)) {
        let mut numbers = None;
        let header_end = block
            .iter()
            .position(|r| r.starts_with("@@"))
            .unwrap_or(block.len());
        // A literal Git pathspec can also select descendants when a file
        // becomes a directory or vice versa. Check the real path before
        // discarding headers or assigning a hunk to the selected file.
        if !history && block[0].starts_with("diff --") {
            if let Some(selected) = review.preview_path.as_deref() {
                let path = filename(&block[..header_end]);
                if path.as_deref().map(std::path::Path::new) != Some(selected) {
                    skipped_path = true;
                    continue;
                }
            }
        }
        let mut known = !history;
        if history && block[0].starts_with("diff --") {
            let path = filename(&block[..header_end]).unwrap_or_default();
            // If the path cannot be decoded, retain the Git header and
            // prevent Follow up from borrowing the preceding file's path.
            known = !path.is_empty();
            let start = review.preview.len();
            // The first path already appears in the sticky heading.
            if start > 0 && known {
                review.preview.push(format!("File · {path}"));
                review.line_numbers.push((0, 0));
            }
            review.preview_files.insert(start, path);
        }
        for (offset, row) in block.iter().enumerate() {
            let mut coords = (0, 0);
            let text = if offset < header_end {
                let redundant = row.starts_with("diff --")
                    || row.starts_with("index ")
                    || row.starts_with("--- ")
                    || row.starts_with("+++ ");
                if (known && redundant) || (!both && matches!(row.as_str(), "Staged" | "Unstaged"))
                {
                    continue;
                }
                row.clone()
            } else if row.starts_with("@@") {
                review.hunks.insert(review.preview.len(), row.clone());
                numbers = ranges(row);
                heading(row)
            } else {
                if let Some((old, new)) = &mut numbers {
                    if row.starts_with(['-', ' ']) {
                        coords.0 = *old;
                        *old = old.saturating_add(1);
                    }
                    if row.starts_with(['+', ' ']) {
                        coords.1 = *new;
                        *new = new.saturating_add(1);
                    }
                }
                row.clone()
            };
            review.preview.push(text);
            review.line_numbers.push(coords);
        }
    }
    if skipped_path
        && review
            .preview
            .iter()
            .all(|row| matches!(row.as_str(), "Staged" | "Unstaged" | "Merge conflict"))
    {
        review
            .preview
            .push("Cannot isolate the selected file’s patch".into());
        review.line_numbers.push((0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_moves_modes_binary_changes_and_truncation_without_raw_headers() {
        let mut review = ChangeReview {
            preview_commit: Some("revision".into()),
            preview: [
                "diff --git a/old name b/new name",
                "similarity index 100%",
                "rename from old name",
                "rename to new name",
                "diff --git a/path b/a b/path b/a",
                "old mode 100644",
                "new mode 100755",
                "diff --git a/icon.png b/icon.png",
                "index 76fe..da6b 100644",
                "Binary files a/icon.png and b/icon.png differ",
                "… patch preview truncated",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        };
        prepare(&mut review);
        let paths: Vec<_> = review.preview_files.values().map(String::as_str).collect();
        assert_eq!(paths, ["new name", "path b/a", "icon.png"]);
        let patch = review.preview.join("\n");
        for text in [
            "rename from old name",
            "rename to new name",
            "old mode 100644",
            "new mode 100755",
            "Binary files",
            "preview truncated",
        ] {
            assert!(patch.contains(text), "{patch}");
        }
        assert!(!patch.contains("diff --git") && !patch.contains("index 76fe"));
        assert_eq!(review.line_numbers.len(), review.preview.len());
    }

    #[test]
    fn deleted_quoted_path_and_source_like_headers_keep_their_real_coordinates() {
        let mut review = ChangeReview {
            preview_commit: Some("revision".into()),
            preview: [
                "diff --git a/old b/old",
                "deleted file mode 100644",
                r#"--- "a/old\040file""#,
                "+++ /dev/null",
                "@@ -7,2 +0,0 @@",
                "--- a/source",
                "-final",
                r#"\ No newline at end of file"#,
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        };
        prepare(&mut review);
        assert_eq!(review.preview_files[&0], "old file");
        assert_eq!(review.hunks[&1], "@@ -7,2 +0,0 @@");
        assert_eq!(review.preview[2], "--- a/source");
        assert_eq!(
            review.line_numbers,
            [(0, 0), (0, 0), (7, 0), (8, 0), (0, 0)]
        );
    }
}
