//! The small diff `edit` and `write` report, so the screen can show what
//! changed. One hunk runs from the first to the last changed line; inside
//! it, a longest-common-subsequence comparison keeps unchanged lines as
//! context, so a small change is not shown as a block removed and re-added.

use std::path::Path;

const CONTEXT_LINES: usize = 3;
const MAX_LINES: usize = 200;
/// Above this many line pairs the comparison table gets too large; the
/// changed block is then shown as removed and added whole.
const MAX_COMPARED_PAIRS: usize = 1_000_000;

/// `@@ <path>:<first changed line>`, then up to three unchanged lines, the
/// removed lines (`-`), the added lines (`+`) and up to three unchanged
/// lines after. Empty `old` text gives all `+` lines, as for a new file.
/// `None` when nothing changed.
pub(crate) fn unified(label: &str, old: &str, new: &str) -> Option<String> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let same_start = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(left, right)| left == right)
        .count();
    let same_end = old_lines[same_start..]
        .iter()
        .rev()
        .zip(new_lines[same_start..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    let removed = &old_lines[same_start..old_lines.len() - same_end];
    let added = &new_lines[same_start..new_lines.len() - same_end];
    if removed.is_empty() && added.is_empty() {
        return None;
    }
    let after_start = old_lines.len() - same_end;
    let after_end = (after_start + CONTEXT_LINES).min(old_lines.len());
    let mut body = Vec::new();
    prefixed(
        &mut body,
        ' ',
        &old_lines[same_start.saturating_sub(CONTEXT_LINES)..same_start],
    );
    changed_lines(&mut body, removed, added);
    prefixed(&mut body, ' ', &old_lines[after_start..after_end]);
    if body.len() > MAX_LINES {
        let left_out = body.len() - MAX_LINES;
        body.truncate(MAX_LINES);
        body.push(format!(" … {left_out} more lines"));
    }
    Some(format!(
        "@@ {label}:{}\n{}",
        same_start + 1,
        body.join("\n")
    ))
}

/// The changed block, line by line: unchanged lines as context, and each
/// run of changes as its removed lines followed by its added lines.
fn changed_lines(body: &mut Vec<String>, removed: &[&str], added: &[&str]) {
    if removed.len() * added.len() > MAX_COMPARED_PAIRS {
        prefixed(body, '-', removed);
        prefixed(body, '+', added);
        return;
    }
    // common[i][j]: the longest common subsequence of removed[i..] and added[j..].
    let mut common = vec![vec![0_usize; added.len() + 1]; removed.len() + 1];
    for i in (0..removed.len()).rev() {
        for j in (0..added.len()).rev() {
            common[i][j] = if removed[i] == added[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut pending_added = Vec::new();
    while i < removed.len() || j < added.len() {
        if i < removed.len() && j < added.len() && removed[i] == added[j] {
            prefixed(body, '+', &std::mem::take(&mut pending_added));
            prefixed(body, ' ', &[removed[i]]);
            i += 1;
            j += 1;
        } else if j < added.len() && (i == removed.len() || common[i][j + 1] >= common[i + 1][j]) {
            pending_added.push(added[j]);
            j += 1;
        } else {
            prefixed(body, '-', &[removed[i]]);
            i += 1;
        }
    }
    prefixed(body, '+', &pending_added);
}

fn prefixed(body: &mut Vec<String>, prefix: char, lines: &[&str]) {
    for line in lines {
        body.push(format!("{prefix}{line}"));
    }
}

/// The path as the header shows it: relative to the project when inside it.
pub(crate) fn label(path: &Path, project_dir: &Path) -> String {
    path.strip_prefix(project_dir)
        .unwrap_or(path)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_shows_context_removed_and_added_lines() {
        let old = "1\n2\n3\n4\nold\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nnew\nmore\n6\n7\n8\n9\n";
        assert_eq!(
            unified("a.rs", old, new).unwrap(),
            "@@ a.rs:5\n 2\n 3\n 4\n-old\n+new\n+more\n 6\n 7\n 8"
        );
    }

    #[test]
    fn a_new_file_is_all_added_and_no_change_is_none() {
        assert_eq!(unified("n", "", "a\nb").unwrap(), "@@ n:1\n+a\n+b");
        assert_eq!(unified("n", "same", "same"), None);
    }

    #[test]
    fn long_diffs_are_capped() {
        let new = "x\n".repeat(250);
        let diff = unified("big", "", &new).unwrap();
        assert_eq!(diff.lines().count(), 1 + MAX_LINES + 1);
        assert!(diff.ends_with(" … 50 more lines"));
    }

    #[test]
    fn unchanged_lines_inside_the_change_stay_context() {
        let old = "def sub(a, b):\n    return a - b\n\nprint(add(2, 3))\n";
        let new = "def sub(a, b):\n    \"\"\"Doc.\"\"\"\n    return a - b\n\nprint(add(2, 3))\nprint(sub(5, 2))\n";
        assert_eq!(
            unified("c.py", old, new).unwrap(),
            "@@ c.py:2\n def sub(a, b):\n+    \"\"\"Doc.\"\"\"\n     return a - b\n \n print(add(2, 3))\n+print(sub(5, 2))"
        );
    }

    #[test]
    fn paths_inside_the_project_are_shown_relative() {
        assert_eq!(label(Path::new("/p/src/a.rs"), Path::new("/p")), "src/a.rs");
        assert_eq!(
            label(Path::new("/etc/hosts"), Path::new("/p")),
            "/etc/hosts"
        );
    }
}
