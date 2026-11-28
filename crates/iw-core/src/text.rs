//! Deterministic structure-aware chunking and local text classification (M1.5).
//!
//! ## Chunking
//!
//! [`chunk_text`] is a port of `src/infoworld/parsing/chunking.py` (algorithm
//! version [`CHUNKER_VERSION`] = `"1"`): Markdown ATX headings and the common
//! Chinese/English numbered headings start a new chunk, short blocks are merged
//! up to `max_chars`, an oversized paragraph is split near a sentence boundary,
//! and no canonical text is dropped. Offsets are measured in Unicode scalar
//! values (the same unit as Python's `len(str)`), so a stored span always points
//! at the characters the chunk was built from.
//!
//! The version string is what invalidates an index generation (plan §9.5).
//! M3 moves this module into `iw-parsing`; moving it must not silently change
//! the version, because existing chunks would then be silently rebuilt.
//!
//! Two properties of the Python algorithm are kept on purpose, even though they
//! may look surprising:
//!
//! * a heading block is a **label**, not body text — it becomes
//!   [`ChunkDraft::heading`] (and is therefore indexed with the chunk by
//!   `iw-storage`'s `chunks_fts` body) but is not repeated inside the content;
//! * a document consisting only of headings yields no chunks, exactly like the
//!   baseline.
//!
//! ## Classification
//!
//! [`classify_text`] is the text-capture path of
//! `src/infoworld/classification.py`: category [`CATEGORY_NOTE`], format
//! [`ItemFormat::Text`] (because the capture channel is inline text) and the
//! existing keyword tag table applied to the title plus the first
//! [`MAX_TEXT_SCAN_CHARS`] characters of the body. It never calls the network and
//! is deterministic for the same input.

use std::collections::HashSet;

use iw_domain::enums::ItemFormat;
use iw_domain::limits;
use iw_domain::models::Document;
use iw_domain::{IwError, Result};
use iw_storage::index::{ChunkDraft, Chunker};

/// Chunking algorithm version; bound to an index generation (plan §9.5).
pub const CHUNKER_VERSION: &str = limits::CHUNKER_VERSION;

/// Category assigned to every captured text (`CATEGORY_NOTE` in Python).
pub const CATEGORY_NOTE: &str = "笔记";

/// Longest block still treated as a heading label, in characters.
const MAX_HEADING_CHARS: usize = 120;

/// Characters a long paragraph is split at, near a sentence boundary.
///
/// Order is irrelevant (the furthest match wins); the set is the Python
/// `_SENTENCE_CHARS` string.
const SENTENCE_CHARS: [char; 10] = ['。', '！', '？', '!', '?', '；', ';', '.', '\n', ' '];

/// Longest prefix of the body scanned for keyword tags.
pub const MAX_TEXT_SCAN_CHARS: usize = 20_000;

/// Maximum number of keyword tags produced for one text.
pub const MAX_TAGS: usize = 8;

/// Maximum length of one keyword tag, in characters.
pub const MAX_TAG_LENGTH: usize = 32;

/// Keyword -> tag table, copied verbatim from `classification.py`.
///
/// Matching is case-insensitive and Chinese needs no spaces, so a single
/// `contains` over the folded haystack is enough.
const KEYWORD_TAGS: &[(&str, &[&str])] = &[
    ("会议", &["会议", "纪要", "meeting", "minutes"]),
    ("报告", &["报告", "汇报", "report"]),
    ("合同", &["合同", "协议", "contract", "agreement"]),
    ("发票", &["发票", "收据", "invoice", "receipt"]),
    ("简历", &["简历", "resume", "curriculum vitae"]),
    ("方案", &["方案", "提案", "计划书", "proposal"]),
    ("预算", &["预算", "budget"]),
    ("需求", &["需求", "prd", "requirement"]),
    ("设计", &["设计", "原型", "design"]),
    ("总结", &["总结", "复盘", "summary", "retrospective"]),
    ("教程", &["教程", "指南", "手册", "tutorial", "guide"]),
    ("论文", &["论文", "研究", "paper", "research"]),
    ("代码", &["代码", "源码", "api", "函数", "code"]),
];

/// The [`Chunker`] used by [`IwCore`](crate::IwCore) for canonical text.
///
/// The default target size is [`limits::DEFAULT_MAX_CHARS`] (1200 characters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextChunker {
    max_chars: usize,
}

impl TextChunker {
    /// A chunker with the default target size.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_chars: limits::DEFAULT_MAX_CHARS,
        }
    }

    /// A chunker with a custom target size, at least [`limits::MIN_MAX_CHARS`].
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"] = "max_chars"` when the size is
    /// below the minimum.
    pub fn with_max_chars(max_chars: usize) -> Result<Self> {
        validate_max_chars(max_chars)?;
        Ok(Self { max_chars })
    }

    /// The target chunk size, in characters.
    #[must_use]
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }
}

impl Default for TextChunker {
    fn default() -> Self {
        Self::new()
    }
}

impl Chunker for TextChunker {
    fn version(&self) -> &str {
        CHUNKER_VERSION
    }

    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
        chunk_text(document.canonical_text(), self.max_chars)
    }
}

/// Split canonical text into ordered, non-overlapping chunks.
///
/// Blank text produces no chunks. Every other text is covered by at least one
/// chunk unless it consists only of headings (see the module docs).
///
/// # Errors
///
/// `validation_error` for a `max_chars` below [`limits::MIN_MAX_CHARS`], plus
/// `ChunkDraft` validation failures (blank content or an inverted span), which
/// cannot happen for text produced by this algorithm.
pub fn chunk_text(text: &str, max_chars: usize) -> Result<Vec<ChunkDraft>> {
    validate_max_chars(max_chars)?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }

    let chars: Vec<char> = text.chars().collect();
    let mut builder = ChunkBuilder::default();
    for block in split_blocks(&chars) {
        if let Some(heading) = heading_of(&block.text) {
            builder.flush()?;
            builder.heading = Some(heading);
            continue;
        }

        let block_chars = block.text.chars().count();
        if block_chars > max_chars {
            builder.flush()?;
            let heading = builder.heading.clone();
            for piece in split_long(&block.text, max_chars) {
                let start = to_u32(block.start + piece.start)?;
                let end = to_u32(block.start + piece.end)?;
                builder.chunks.push(ChunkDraft::new(
                    &piece.text,
                    heading.as_deref(),
                    start,
                    end,
                )?);
            }
            continue;
        }

        let added = block_chars + if builder.parts.is_empty() { 0 } else { 2 };
        if !builder.parts.is_empty()
            && (builder.end.is_none() || span_len(&builder.parts) + added > max_chars)
        {
            builder.flush()?;
        }
        if builder.start.is_none() {
            builder.start = Some(block.start);
        }
        builder.parts.push(block.text);
        builder.end = Some(block.end);
    }
    builder.flush()?;
    cap_chunks(text, builder.chunks)
}

/// Accumulates blocks into chunks while a document is scanned.
#[derive(Default)]
struct ChunkBuilder {
    chunks: Vec<ChunkDraft>,
    parts: Vec<String>,
    start: Option<usize>,
    end: Option<usize>,
    /// Heading of the section the current chunk belongs to.
    heading: Option<String>,
}

impl ChunkBuilder {
    /// Emit the accumulated blocks as one chunk, then reset the accumulator.
    ///
    /// The heading *context* survives a flush: text after a heading belongs to
    /// that section until the next heading arrives.
    fn flush(&mut self) -> Result<()> {
        let (Some(start), Some(end)) = (self.start, self.end) else {
            self.reset();
            return Ok(());
        };
        if self.parts.is_empty() {
            self.reset();
            return Ok(());
        }
        let joined = self
            .parts
            .iter()
            .map(|part| part.trim())
            .collect::<Vec<_>>()
            .join("\n\n");
        let content = joined.trim().to_owned();
        if !content.is_empty() {
            let heading = self.heading.clone();
            self.chunks.push(ChunkDraft::new(
                &content,
                heading.as_deref(),
                to_u32(start)?,
                to_u32(end)?,
            )?);
        }
        self.reset();
        Ok(())
    }

    fn reset(&mut self) {
        self.parts.clear();
        self.start = None;
        self.end = None;
    }
}

/// One paragraph block: its stripped text and its span in the source text.
struct Block {
    text: String,
    start: usize,
    end: usize,
}

/// One piece of an oversized paragraph.
struct Piece {
    text: String,
    start: usize,
    end: usize,
}

/// Split a document into non-empty paragraph blocks with character offsets.
///
/// Mirrors `chunking.py::_iter_blocks`: a block is a run of non-blank lines, its
/// `end` is the offset of the blank line (or of the end of the text) that
/// terminates it, so it includes the last line's line ending.
fn split_blocks(chars: &[char]) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut offset = 0usize;
    let mut block_start: Option<usize> = None;
    let mut lines: Vec<char> = Vec::new();
    let mut index = 0usize;

    while index < chars.len() {
        let line_start = index;
        while index < chars.len() && !is_line_boundary(chars[index]) {
            index += 1;
        }
        if index < chars.len() {
            let skip = if chars[index] == '\r' && chars.get(index + 1) == Some(&'\n') {
                2
            } else {
                1
            };
            index += skip;
        }

        let blank = chars[line_start..index]
            .iter()
            .all(|character| character.is_whitespace());
        if blank {
            if let Some(start) = block_start.take() {
                blocks.push(Block {
                    text: stripped(&lines),
                    start,
                    end: offset,
                });
                lines.clear();
            }
        } else {
            if block_start.is_none() {
                block_start = Some(offset);
            }
            lines.extend_from_slice(&chars[line_start..index]);
        }
        offset = index;
    }

    if let Some(start) = block_start {
        blocks.push(Block {
            text: stripped(&lines),
            start,
            end: offset,
        });
    }
    blocks
}

/// Python `str.splitlines` boundaries; `\r\n` counts once, not twice.
fn is_line_boundary(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

fn stripped(chars: &[char]) -> String {
    chars.iter().collect::<String>().trim().to_owned()
}

/// The heading label of a block, or `None` when the block is body text.
fn heading_of(block_text: &str) -> Option<String> {
    if block_text.contains('\n') {
        return None;
    }
    let line = block_text.trim();
    if line.is_empty() || line.chars().count() > MAX_HEADING_CHARS {
        return None;
    }
    if let Some(heading) = markdown_heading(line) {
        let heading = heading.trim();
        if !heading.is_empty() {
            return Some(heading.to_owned());
        }
        return None;
    }
    if numbered_heading(line) {
        return Some(line.to_owned());
    }
    None
}

/// Match `^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$` and return the captured title.
fn markdown_heading(line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0usize;
    while index < chars.len() && index < 3 && chars[index].is_whitespace() {
        index += 1;
    }
    let mut hashes = 0usize;
    while index < chars.len() && chars[index] == '#' && hashes < 6 {
        index += 1;
        hashes += 1;
    }
    if hashes == 0 {
        return None;
    }
    // `\s+` is required, so `#标题` stays body text.
    if index >= chars.len() || !chars[index].is_whitespace() {
        return None;
    }
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    // `(.+?)` needs at least one character.
    if index >= chars.len() {
        return None;
    }

    let rest = &chars[index..];
    let mut end = rest.len();
    // The regex strips trailing whitespace, then trailing `#`, then whitespace
    // again — but never below one captured character.
    while end > 1 && rest[end - 1].is_whitespace() {
        end -= 1;
    }
    while end > 1 && rest[end - 1] == '#' {
        end -= 1;
    }
    while end > 1 && rest[end - 1].is_whitespace() {
        end -= 1;
    }
    Some(rest[..end].iter().collect())
}

/// Match the numbered-heading alternatives of `chunking.py::_NUMBERED_HEADING_RE`.
fn numbered_heading(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let mut start = 0usize;
    while start < chars.len() && chars[start].is_whitespace() {
        start += 1;
    }

    // `第[0-9一二三四五六七八九十百千]+[章节篇部]`
    if chars.get(start) == Some(&'第') {
        let mut index = start + 1;
        while index < chars.len() && is_section_number(chars[index]) {
            index += 1;
        }
        if index > start + 1 && matches!(chars.get(index), Some('章' | '节' | '篇' | '部')) {
            return true;
        }
    }

    // `[一二三四五六七八九十]+、`
    let mut index = start;
    while index < chars.len() && is_chinese_numeral(chars[index]) {
        index += 1;
    }
    if index > start && chars.get(index) == Some(&'、') {
        return true;
    }

    // `[0-9]+(?:\.[0-9]+){0,3}[、.．]\s*\S`
    let mut index = start;
    while index < chars.len() && chars[index].is_ascii_digit() {
        index += 1;
    }
    if index == start {
        return false;
    }
    for _ in 0..3 {
        let Some(dot) = chars.get(index) else {
            break;
        };
        if *dot != '.' {
            break;
        }
        let Some(next) = chars.get(index + 1) else {
            break;
        };
        if !next.is_ascii_digit() {
            break;
        }
        index += 1;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
    }
    if !matches!(chars.get(index), Some('、' | '.' | '．')) {
        return false;
    }
    let mut rest = index + 1;
    while rest < chars.len() && chars[rest].is_whitespace() {
        rest += 1;
    }
    rest < chars.len()
}

fn is_section_number(character: char) -> bool {
    character.is_ascii_digit() || is_chinese_numeral(character) || matches!(character, '百' | '千')
}

fn is_chinese_numeral(character: char) -> bool {
    matches!(
        character,
        '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十'
    )
}

/// Split an oversized paragraph into pieces of at most `max_chars` characters.
///
/// Mirrors `chunking.py::_split_long`: the cut happens at the furthest
/// sentence character in the second half of the window, and the returned spans
/// exclude the whitespace stripped from each piece.
fn split_long(text: &str, max_chars: usize) -> Vec<Piece> {
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut start = 0usize;
    while start < length {
        let mut end = (start + max_chars).min(length);
        if end < length {
            let floor = start + max_chars / 2;
            let mut cut: Option<usize> = None;
            for sentence in SENTENCE_CHARS {
                if let Some(found) = (floor..end).rev().find(|index| chars[*index] == sentence) {
                    if cut.is_none_or(|current| found > current) {
                        cut = Some(found);
                    }
                }
            }
            if let Some(cut) = cut {
                end = cut + 1;
            }
        }

        let raw = &chars[start..end];
        let left = raw
            .iter()
            .take_while(|character| character.is_whitespace())
            .count();
        let right = raw.len()
            - raw
                .iter()
                .rev()
                .take_while(|character| character.is_whitespace())
                .count();
        let piece = raw.iter().collect::<String>();
        let piece = piece.trim();
        if !piece.is_empty() {
            pieces.push(Piece {
                text: piece.to_owned(),
                start: start + left,
                end: start + right,
            });
        }
        start = end;
    }
    pieces
}

/// Cap the chunk count without losing text: the remainder is appended to the
/// last kept chunk (mirrors `chunking.py::_cap_chunks`).
fn cap_chunks(text: &str, chunks: Vec<ChunkDraft>) -> Result<Vec<ChunkDraft>> {
    if chunks.len() <= limits::MAX_CHUNKS {
        return Ok(chunks);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut kept: Vec<ChunkDraft> = chunks.into_iter().take(limits::MAX_CHUNKS).collect();
    let Some(last) = kept.last() else {
        return Ok(kept);
    };
    let cut = usize::try_from(last.char_end).map_or(chars.len(), |value| value.min(chars.len()));
    let remainder: String = chars[cut..].iter().collect();
    let remainder = remainder.trim();
    if remainder.is_empty() {
        return Ok(kept);
    }

    let content = format!("{}\n\n{remainder}", last.content);
    let heading = last.heading.clone();
    let start = last.char_start;
    let end = to_u32(chars.len())?;
    if let Some(slot) = kept.last_mut() {
        *slot = ChunkDraft::new(&content, heading.as_deref(), start, end)?;
    }
    Ok(kept)
}

/// Length of the merged text of `parts` (pieces joined with a blank line).
fn span_len(parts: &[String]) -> usize {
    let text: usize = parts.iter().map(|part| part.trim().chars().count()).sum();
    text + 2 * parts.len().saturating_sub(1)
}

fn to_u32(value: usize) -> Result<u32> {
    u32::try_from(value).map_err(|_| IwError::internal("a chunk offset does not fit in 32 bits"))
}

fn validate_max_chars(max_chars: usize) -> Result<()> {
    if max_chars < limits::MIN_MAX_CHARS {
        return Err(IwError::validation(
            "max_chars",
            format!("max_chars must be at least {}", limits::MIN_MAX_CHARS),
        ));
    }
    Ok(())
}

/// The deterministic classification of one captured text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// Display category; [`CATEGORY_NOTE`] for inline text.
    pub category: &'static str,
    /// Keyword tags in table order, deduplicated case-insensitively.
    pub tags: Vec<String>,
    /// Intrinsic format; [`ItemFormat::Text`] for inline text.
    pub format: ItemFormat,
}

/// Classify one captured text locally: category, format and keyword tags.
///
/// This is the text path of `classification.py::classify_item` with
/// `source_kind="text"` and `item_type="note"`. Only the title and the first
/// [`MAX_TEXT_SCAN_CHARS`] characters of the body are scanned, at most
/// [`MAX_TAGS`] tags are kept, and no tag longer than [`MAX_TAG_LENGTH`]
/// characters is produced.
#[must_use]
pub fn classify_text(title: &str, text: &str) -> Classification {
    let scanned: String = text.chars().take(MAX_TEXT_SCAN_CHARS).collect();
    let mut parts: Vec<&str> = Vec::with_capacity(2);
    if !title.is_empty() {
        parts.push(title);
    }
    if !scanned.is_empty() {
        parts.push(&scanned);
    }
    let haystack = parts.join(" ").to_lowercase();

    let mut tags: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (tag, keywords) in KEYWORD_TAGS {
        if tags.len() >= MAX_TAGS {
            break;
        }
        let matched = keywords
            .iter()
            .any(|keyword| haystack.contains(&keyword.to_lowercase()));
        if !matched {
            continue;
        }
        let cleaned = tag.trim();
        if cleaned.is_empty() || cleaned.chars().count() > MAX_TAG_LENGTH {
            continue;
        }
        if !seen.insert(cleaned.to_lowercase()) {
            continue;
        }
        tags.push(cleaned.to_owned());
    }

    Classification {
        category: CATEGORY_NOTE,
        tags,
        format: ItemFormat::Text,
    }
}
