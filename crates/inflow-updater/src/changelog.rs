/// Extract release notes for `version` from a Keep-a-Changelog formatted `CHANGELOG.md`.
///
/// Matches level-2 headings such as `## [0.1.6] - 2026-12-15`, `## [v0.1.6]`,
/// `## 0.1.6`, or `## v0.1.6`, returning the trimmed body up to the next `## ` heading.
pub fn extract_changelog_section(markdown: &str, version: &str) -> Option<String> {
    let target = version.trim().trim_start_matches(['v', 'V']);
    if target.is_empty() {
        return None;
    }

    let mut capturing = false;
    let mut lines = Vec::new();

    for raw_line in markdown.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(heading) = line.strip_prefix("## ") {
            if capturing {
                break;
            }
            if heading_matches_version(heading, target) {
                capturing = true;
            }
            continue;
        }
        if capturing {
            lines.push(line);
        }
    }

    if !capturing {
        return None;
    }
    let body = lines.join("\n").trim().to_owned();
    if body.is_empty() {
        None
    } else {
        Some(body)
    }
}

fn heading_matches_version(heading: &str, target_version: &str) -> bool {
    let trimmed = heading.trim();
    let token = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.split_once(']') {
            Some((inner, _)) => inner.trim(),
            None => return false,
        }
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    let normalized = token.trim_start_matches(['v', 'V']);
    normalized == target_version
}

#[cfg(test)]
mod tests {
    use super::extract_changelog_section;

    const SAMPLE: &str = r#"# 更新日志

## [Unreleased]

### 新增
- 未发布内容

## [0.1.6-rc.1] - 2026-12-15

### 新增
- 预发布说明 A
- 预发布说明 B

## [0.1.5] - 2026-12-14

### 修复
- 修复流水线语法
"#;

    #[test]
    fn extracts_exact_section_and_ignores_others() {
        let sec = extract_changelog_section(SAMPLE, "0.1.6-rc.1").unwrap();
        assert_eq!(sec, "### 新增\n- 预发布说明 A\n- 预发布说明 B");

        let sec_stable = extract_changelog_section(SAMPLE, "0.1.5").unwrap();
        assert_eq!(sec_stable, "### 修复\n- 修复流水线语法");

        assert!(extract_changelog_section(SAMPLE, "0.1.4").is_none());
        assert!(extract_changelog_section(SAMPLE, "0.1.6").is_none());
    }

    #[test]
    fn matches_v_prefixed_and_unbracketed_headings() {
        let md = "## v0.2.0 - 2026-12-20\n- Item 1\n## 0.1.9\n- Item 0\n";
        assert_eq!(
            extract_changelog_section(md, "0.2.0").as_deref(),
            Some("- Item 1")
        );
        assert_eq!(
            extract_changelog_section(md, "0.1.9").as_deref(),
            Some("- Item 0")
        );
    }
}
