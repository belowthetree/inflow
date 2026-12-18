//! Deterministic zero-dependency line diff calculation for webpage change summaries.

use std::collections::HashMap;

use inflow_domain::limits;

/// Bounded change diff summary between two normalized webpage Markdown snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPageDiff {
    pub added_lines: usize,
    pub removed_lines: usize,
    pub changed_chars: usize,
    pub diff_block: String,
    pub first_added_line: Option<String>,
}

const MAX_LCS_CELLS: usize = 360_000;

/// Compute a readable `+`/`-` diff and changed non-whitespace char count between `old_text` and `new_text`.
#[must_use]
pub fn compute_line_diff(old_text: &str, new_text: &str) -> WebPageDiff {
    let old_lines: Vec<&str> = old_text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let new_lines: Vec<&str> = new_text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let old_mid = &old_lines[prefix..old_end];
    let new_mid = &new_lines[prefix..new_end];

    let ops = if old_mid.len().saturating_mul(new_mid.len()) <= MAX_LCS_CELLS {
        lcs_diff(old_mid, new_mid)
    } else {
        multiset_fallback_diff(old_mid, new_mid)
    };

    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    let mut first_added_line: Option<String> = None;
    let mut rendered_lines: Vec<String> = Vec::new();
    let mut total_change_lines = 0usize;

    for op in &ops {
        match op {
            DiffLine::Added(line) => {
                added_lines += 1;
                if first_added_line.is_none() {
                    first_added_line = Some(line.trim().to_owned());
                }
                total_change_lines += 1;
                if rendered_lines.len() < limits::MAX_WEBPAGE_DIFF_LINES {
                    rendered_lines.push(format!("+ {line}"));
                }
            }
            DiffLine::Removed(line) => {
                removed_lines += 1;
                total_change_lines += 1;
                if rendered_lines.len() < limits::MAX_WEBPAGE_DIFF_LINES {
                    rendered_lines.push(format!("- {line}"));
                }
            }
        }
    }

    let changed_chars = compute_changed_chars(&ops);

    if total_change_lines > limits::MAX_WEBPAGE_DIFF_LINES {
        rendered_lines.push(format!(
            "... ({} more changed lines omitted)",
            total_change_lines - limits::MAX_WEBPAGE_DIFF_LINES
        ));
    }

    WebPageDiff {
        added_lines,
        removed_lines,
        changed_chars,
        diff_block: rendered_lines.join("\n"),
        first_added_line,
    }
}

/// Combine head-window and tail-window diffs while enforcing [`limits::MAX_WEBPAGE_DIFF_LINES`].
#[must_use]
pub fn merge_line_diffs(head: WebPageDiff, tail: WebPageDiff) -> WebPageDiff {
    if tail.added_lines == 0 && tail.removed_lines == 0 && tail.changed_chars == 0 {
        return head;
    }
    if head.added_lines == 0 && head.removed_lines == 0 && head.changed_chars == 0 {
        return tail;
    }

    let added_lines = head.added_lines.saturating_add(tail.added_lines);
    let removed_lines = head.removed_lines.saturating_add(tail.removed_lines);
    let changed_chars = head.changed_chars.saturating_add(tail.changed_chars);
    let first_added_line = head.first_added_line.or(tail.first_added_line);

    let mut combined_lines: Vec<String> = Vec::new();
    for block in [&head.diff_block, &tail.diff_block] {
        for line in block.lines() {
            if line.starts_with("... (") && line.ends_with(" more changed lines omitted)") {
                continue;
            }
            if combined_lines.len() >= limits::MAX_WEBPAGE_DIFF_LINES {
                break;
            }
            combined_lines.push(line.to_owned());
        }
    }
    let total_change_lines = added_lines.saturating_add(removed_lines);
    if total_change_lines > limits::MAX_WEBPAGE_DIFF_LINES {
        combined_lines.push(format!(
            "... ({} more changed lines omitted)",
            total_change_lines - limits::MAX_WEBPAGE_DIFF_LINES
        ));
    }

    WebPageDiff {
        added_lines,
        removed_lines,
        changed_chars,
        diff_block: combined_lines.join("\n"),
        first_added_line,
    }
}

enum DiffLine<'a> {
    Added(&'a str),
    Removed(&'a str),
}

fn count_non_ws_chars(line: &str) -> usize {
    line.chars().filter(|c| !c.is_whitespace()).count()
}

/// Measure effective changed non-whitespace characters, pairing consecutive
/// Removed -> Added blocks so a 1-character tweak on a long line counts as
/// 1-2 changed chars rather than twice the whole line length.
fn compute_changed_chars(ops: &[DiffLine<'_>]) -> usize {
    let mut total = 0usize;
    let mut idx = 0usize;
    while idx < ops.len() {
        let mut removed_run: Vec<&str> = Vec::new();
        while idx < ops.len() {
            if let DiffLine::Removed(line) = ops[idx] {
                removed_run.push(line);
                idx += 1;
            } else {
                break;
            }
        }
        let mut added_run: Vec<&str> = Vec::new();
        while idx < ops.len() {
            if let DiffLine::Added(line) = ops[idx] {
                added_run.push(line);
                idx += 1;
            } else {
                break;
            }
        }
        let paired = removed_run.len().min(added_run.len());
        for p in 0..paired {
            total = total.saturating_add(line_pair_changed_chars(removed_run[p], added_run[p]));
        }
        for line in &removed_run[paired..] {
            total = total.saturating_add(count_non_ws_chars(line));
        }
        for line in &added_run[paired..] {
            total = total.saturating_add(count_non_ws_chars(line));
        }
    }
    total
}

fn line_pair_changed_chars(old_line: &str, new_line: &str) -> usize {
    let old_chars: Vec<char> = old_line.chars().filter(|c| !c.is_whitespace()).collect();
    let new_chars: Vec<char> = new_line.chars().filter(|c| !c.is_whitespace()).collect();
    let mut prefix = 0usize;
    while prefix < old_chars.len()
        && prefix < new_chars.len()
        && old_chars[prefix] == new_chars[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_chars.len();
    let mut new_end = new_chars.len();
    while old_end > prefix && new_end > prefix && old_chars[old_end - 1] == new_chars[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    (old_end - prefix) + (new_end - prefix)
}

fn lcs_diff<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffLine<'a>> {
    let m = old.len();
    let n = new.len();
    let width = n + 1;
    let mut dp = vec![0u32; (m + 1) * width];

    for i in (0..m).rev() {
        for j in (0..n).rev() {
            let cell = if old[i] == new[j] {
                dp[(i + 1) * width + (j + 1)] + 1
            } else {
                dp[(i + 1) * width + j].max(dp[i * width + (j + 1)])
            };
            dp[i * width + j] = cell;
        }
    }

    let mut ops = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < m && j < n {
        if old[i] == new[j] {
            i += 1;
            j += 1;
        } else if dp[(i + 1) * width + j] >= dp[i * width + (j + 1)] {
            ops.push(DiffLine::Removed(old[i]));
            i += 1;
        } else {
            ops.push(DiffLine::Added(new[j]));
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffLine::Removed(old[i]));
        i += 1;
    }
    while j < n {
        ops.push(DiffLine::Added(new[j]));
        j += 1;
    }
    ops
}

fn multiset_fallback_diff<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffLine<'a>> {
    let mut new_counts: HashMap<&str, usize> = HashMap::new();
    for line in new {
        *new_counts.entry(*line).or_insert(0) += 1;
    }
    let mut old_counts: HashMap<&str, usize> = HashMap::new();
    for line in old {
        *old_counts.entry(*line).or_insert(0) += 1;
    }

    let mut ops = Vec::new();
    for line in old {
        if let Some(cnt) = new_counts.get_mut(line).filter(|c| **c > 0) {
            *cnt -= 1;
        } else {
            ops.push(DiffLine::Removed(line));
        }
    }
    for line in new {
        if let Some(cnt) = old_counts.get_mut(line).filter(|c| **c > 0) {
            *cnt -= 1;
        } else {
            ops.push(DiffLine::Added(line));
        }
    }
    ops
}
