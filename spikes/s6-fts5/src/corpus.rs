//! Deterministic Chinese-paragraph corpus extracted from the repository docs.
//!
//! The benchmark must be reproducible from the checkout alone, so the corpus is
//! derived (never committed) by a fixed pipeline:
//!
//! 1. enumerate `docs/*.md` and `docs/modules/*.md`, sorted by relative path;
//! 2. drop fenced code blocks, headings and table rows;
//! 3. split the remaining prose on blank lines into paragraph blocks;
//! 4. keep blocks whose whitespace-free length is at least
//!    [`MIN_PARAGRAPH_CHARS`] and whose CJK character ratio is strictly above
//!    [`MIN_CJK_RATIO`] (so English-only prose and YAML/JSON snippets drop out);
//! 5. drop exact duplicates (the docs repeat boilerplate paragraphs);
//! 6. if more than [`MAX_PARAGRAPHS`] survive, keep every `stride`-th block so
//!    the sample stays 300–600 paragraphs without cherry-picking.
//!
//! Paragraph ids are 1-based positions in the final order, which is exactly the
//! order they are inserted into SQLite, so `docs.id == fts.rowid` for every
//! benchmark row.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Minimum whitespace-free paragraph length, in characters.
pub const MIN_PARAGRAPH_CHARS: usize = 30;
/// Minimum CJK ratio (CJK chars / non-whitespace chars) for a paragraph.
pub const MIN_CJK_RATIO: f64 = 0.30;
/// Upper bound on the sample; larger inputs keep every `stride`-th block.
pub const MAX_PARAGRAPHS: usize = 600;
/// Lower bound the tests enforce: below this the benchmark is not meaningful.
pub const MIN_PARAGRAPHS: usize = 300;

/// One indexed paragraph.
#[derive(Debug, Clone)]
pub struct Paragraph {
    /// 1-based id, also used as the FTS5 `rowid`.
    pub id: i64,
    /// Repository-relative source path with `/` separators.
    pub source: String,
    /// Paragraph text as written in the docs.
    pub body: String,
}

/// How many paragraphs one Markdown file contributed.
#[derive(Debug, Clone)]
pub struct FileStat {
    pub source: String,
    pub kept: usize,
}

/// The extracted corpus plus enough provenance to print a reproducible report.
#[derive(Debug, Clone)]
pub struct Corpus {
    pub paragraphs: Vec<Paragraph>,
    pub files: Vec<FileStat>,
    pub markdown_files: usize,
    pub raw_blocks: usize,
    pub duplicates: usize,
    pub sampled_away: usize,
    /// Total non-whitespace characters in the sample.
    pub chars: usize,
    /// FNV-1a of every `source` + `body`, so a report can be tied to the exact
    /// documentation revision it was produced from (the docs are living files).
    pub fingerprint: String,
}

impl Corpus {
    #[must_use]
    pub fn len(&self) -> usize {
        self.paragraphs.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paragraphs.is_empty()
    }

    /// Human-readable provenance line used by the report and the tests.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} 段 / {} 个 Markdown 文件 / {} 非空白字符（原始段落 {}，去重 {}，抽样丢弃 {}），语料指纹 `{}`",
            self.paragraphs.len(),
            self.markdown_files,
            self.chars,
            self.raw_blocks,
            self.duplicates,
            self.sampled_away,
            self.fingerprint
        )
    }
}

/// Enumerate the corpus sources in a stable order (`docs/*.md`, then
/// `docs/modules/*.md`, each lexicographically sorted).
pub fn markdown_files(repo_root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut rel: Vec<String> = Vec::new();
    for dir in ["docs", "docs/modules"] {
        let path = repo_root.join(dir);
        for entry in fs::read_dir(&path)? {
            let entry = entry?;
            let file = entry.path();
            if file.extension().is_some_and(|ext| ext == "md") {
                rel.push(format!(
                    "{dir}/{}",
                    file.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
        }
    }
    rel.sort();
    Ok(rel.into_iter().map(|p| repo_root.join(&p)).collect())
}

/// Run the extraction pipeline against the checkout at `repo_root`.
pub fn load(repo_root: &Path) -> io::Result<Corpus> {
    let paths = markdown_files(repo_root)?;
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut raw_blocks = 0usize;
    for path in &paths {
        let source = relative_source(repo_root, path);
        let text = fs::read_to_string(path)?;
        for block in blocks_of(&text) {
            raw_blocks += 1;
            if is_kept(&block) {
                blocks.push((source.clone(), block));
            }
        }
    }

    let candidates = blocks.len();
    let mut seen: HashSet<String> = HashSet::with_capacity(candidates);
    blocks.retain(|(_, body)| seen.insert(body.clone()));
    let duplicates = candidates - blocks.len();

    let stride = blocks.len().div_ceil(MAX_PARAGRAPHS).max(1);
    let selected: Vec<(String, String)> = if stride == 1 {
        blocks
    } else {
        blocks.into_iter().step_by(stride).collect()
    };
    let sampled_away = seen.len().saturating_sub(selected.len());

    let mut files: Vec<FileStat> = Vec::new();
    for (source, _) in &selected {
        match files.iter_mut().find(|stat| &stat.source == source) {
            Some(stat) => stat.kept += 1,
            None => files.push(FileStat {
                source: source.clone(),
                kept: 1,
            }),
        }
    }

    let chars = selected
        .iter()
        .map(|(_, body)| body.chars().filter(|c| !c.is_whitespace()).count())
        .sum();
    let paragraphs: Vec<Paragraph> = selected
        .into_iter()
        .enumerate()
        .map(|(index, (source, body))| Paragraph {
            id: index as i64 + 1,
            source,
            body,
        })
        .collect();

    let fingerprint = fingerprint(&paragraphs);
    Ok(Corpus {
        paragraphs,
        files,
        markdown_files: paths.len(),
        raw_blocks,
        duplicates,
        sampled_away,
        chars,
        fingerprint,
    })
}

/// FNV-1a over `source` + `body` of every paragraph, as 16 hex digits.
fn fingerprint(paragraphs: &[Paragraph]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for paragraph in paragraphs {
        for byte in paragraph.source.bytes().chain(paragraph.body.bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Split Markdown prose into paragraph blocks.
///
/// Fenced code blocks are removed entirely; headings, table rows and blank
/// lines all terminate the current block. Lines of one block are joined with
/// `\n` so list items stay distinguishable in snippets.
fn blocks_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            flush(&mut current, &mut out);
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('|') {
            flush(&mut current, &mut out);
            continue;
        }
        current.push(trimmed);
    }
    flush(&mut current, &mut out);
    out
}

fn flush(current: &mut Vec<&str>, out: &mut Vec<String>) {
    if !current.is_empty() {
        out.push(current.join("\n"));
        current.clear();
    }
}

/// Apply the length and CJK-ratio filters.
fn is_kept(block: &str) -> bool {
    let text: String = block.chars().filter(|c| !c.is_whitespace()).collect();
    text.chars().count() >= MIN_PARAGRAPH_CHARS && cjk_ratio(&text) > MIN_CJK_RATIO
}

/// CJK characters divided by all characters (callers pass whitespace-free text).
fn cjk_ratio(text: &str) -> f64 {
    let total = text.chars().count();
    if total == 0 {
        return 0.0;
    }
    let cjk = text.chars().filter(|c| is_cjk(*c)).count();
    cjk as f64 / total as f64
}

/// CJK Unified Ideographs plus Extension A and the compatibility block, i.e.
/// everything a Chinese reader would call a Chinese character.
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn relative_source(repo_root: &Path, path: &Path) -> String {
    path.strip_prefix(repo_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_drop_code_headings_and_tables() {
        let md = "# 标题\n\n```rust\nlet 记忆 = 1;\n```\n\n第一段很长的中文内容用来测试切段逻辑是否正确。\n\n| 表 | 格 |\n| --- | --- |\n\n- 列表项一\n- 列表项二\n";
        let blocks = blocks_of(md);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].starts_with("第一段"));
        assert!(blocks[1].contains("列表项一"));
    }

    #[test]
    fn filters_reject_short_and_english_blocks() {
        assert!(!is_kept("太短了"));
        assert!(!is_kept(
            "This is a long English paragraph that clearly exceeds thirty characters."
        ));
        assert!(is_kept(
            "这是一段足够长的中文段落，用来验证长度与中文字符占比过滤是否按预期生效。"
        ));
    }

    #[test]
    fn fingerprint_is_stable_hex_and_detects_edits() {
        let root = crate::repo_root();
        let first = load(&root).expect("docs are readable");
        let second = load(&root).expect("docs are readable");
        assert_eq!(first.fingerprint.len(), 16);
        assert!(first.fingerprint.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            first.fingerprint, second.fingerprint,
            "same docs => same fingerprint"
        );
        assert_ne!(first.fingerprint, fingerprint(&[]), "empty corpus differs");
    }

    #[test]
    fn paragraph_ids_are_dense_and_ordered() {
        let root = crate::repo_root();
        let corpus = load(&root).expect("docs are readable");
        assert_eq!(
            corpus.paragraphs.len(),
            corpus.files.iter().map(|f| f.kept).sum()
        );
        for (index, paragraph) in corpus.paragraphs.iter().enumerate() {
            assert_eq!(paragraph.id, index as i64 + 1);
        }
    }
}
