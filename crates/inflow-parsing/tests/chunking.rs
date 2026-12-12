//! Chunking parity with `tests/test_parsing_chunking.py` (algorithm version 1).
//!
//! Covers every assertion of the legacy suite plus the M1.5 edge cases: heading
//! forms, CRLF spans, sentence-boundary splitting without loss, merging, the
//! 10,000-chunk cap and the storage [`Chunker`] trait.

use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::limits;
use inflow_domain::models::Document;
use inflow_parsing::chunking::{chunk_text, TextChunker, CHUNKER_VERSION};
use inflow_storage::index::{ChunkDraft, Chunker};

fn document(text: &str) -> Document {
    Document::from_parts(
        DocumentId::new_v7(),
        ItemId::new_v7(),
        1,
        text,
        "core.text",
        "1",
        "0000000000000000000000000000000000000000000000000000000000000000",
        inflow_domain::validate::utc_now(),
        None,
    )
    .expect("build a document")
}

fn headings(chunks: &[ChunkDraft]) -> Vec<Option<String>> {
    chunks.iter().map(|chunk| chunk.heading.clone()).collect()
}

fn contents(chunks: &[ChunkDraft]) -> Vec<String> {
    chunks.iter().map(|chunk| chunk.content.clone()).collect()
}

/// The characters `[start, end)` of `text`, counted like the chunker counts.
fn span(text: &str, start: u32, end: u32) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = usize::try_from(start).expect("start fits");
    let end = usize::try_from(end).expect("end fits");
    chars[start..end].iter().collect()
}

#[test]
fn the_algorithm_version_is_still_one() {
    assert_eq!(CHUNKER_VERSION, "1");
    assert_eq!(CHUNKER_VERSION, limits::CHUNKER_VERSION);
    assert_eq!(TextChunker::new().version(), CHUNKER_VERSION);
    assert_eq!(TextChunker::new().max_chars(), limits::DEFAULT_MAX_CHARS);
    assert_eq!(limits::DEFAULT_MAX_CHARS, 1200);
    assert_eq!(limits::MIN_MAX_CHARS, 100);
}

#[test]
fn empty_or_blank_text_has_no_chunks() {
    for blank in ["", " ", "\n\n\t", "  \r\n  "] {
        let chunks = chunk_text(blank, limits::DEFAULT_MAX_CHARS).expect("chunk blank");
        assert!(chunks.is_empty(), "{blank:?} must not produce chunks");
    }
}

#[test]
fn short_text_is_one_chunk_with_offsets() {
    let text = "一条简短笔记。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.content, text);
    assert_eq!(chunk.char_start, 0);
    assert_eq!(
        chunk.char_end,
        u32::try_from(text.chars().count()).expect("fits")
    );
    assert!(chunk.heading.is_none());
    assert_eq!(span(text, chunk.char_start, chunk.char_end), text);
}

#[test]
fn markdown_headings_start_new_chunks_and_carry_the_heading() {
    let text =
        "# 项目计划\n\n第一段介绍。\n\n## 里程碑\n\n第二段内容。\n\n### 风险\n\n第三段内容。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(
        headings(&chunks),
        vec![
            Some("项目计划".to_owned()),
            Some("里程碑".to_owned()),
            Some("风险".to_owned()),
        ]
    );
    assert!(chunks[0].content.contains("第一段介绍。"));
    assert!(chunks[1].content.contains("第二段内容。"));
    assert!(chunks[2].content.contains("第三段内容。"));
    // The heading text itself is not duplicated into the chunk body.
    assert!(!chunks[1].content.contains("## 里程碑"));
    assert!(!chunks[0].content.contains("# 项目计划"));
}

#[test]
fn numbered_section_headings_are_recognised() {
    let text = "一、背景\n\n背景正文。\n\n2.1 目标\n\n目标正文。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(
        headings(&chunks),
        vec![Some("一、背景".to_owned()), Some("2.1 目标".to_owned())]
    );
    assert_eq!(chunks.len(), 2);
    assert_eq!(contents(&chunks), vec!["背景正文。", "目标正文。"]);

    let chapter = "第一章 概述\n\n正文甲。\n\n1.2. 方法\n\n正文乙。";
    let chunks = chunk_text(chapter, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(
        headings(&chunks),
        vec![Some("第一章 概述".to_owned()), Some("1.2. 方法".to_owned())]
    );

    // `1.2 方法` is a heading too: the legacy regex's optional `.2` group is
    // given back so `1.` is followed by text (`re` verified against
    // `src/infoworld/parsing/chunking.py`).
    let plain = chunk_text("1.2 方法\n\n正文。", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&plain), vec![Some("1.2 方法".to_owned())]);
    assert_eq!(contents(&plain), vec!["正文。"]);

    // `2.` alone has nothing after its punctuation, so it stays body text.
    let bare = chunk_text("2.\n\n正文。", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&bare), vec![None]);
    assert_eq!(contents(&bare), vec!["2.\n\n正文。"]);
}

#[test]
fn six_hashes_are_a_heading_and_seven_are_body_text() {
    let six = chunk_text("###### 六标题\n\n正文一。", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&six), vec![Some("六标题".to_owned())]);
    assert_eq!(contents(&six), vec!["正文一。"]);

    let seven = chunk_text("####### 七标题\n\n正文二。", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&seven), vec![None]);
    assert_eq!(contents(&seven), vec!["####### 七标题\n\n正文二。"]);

    let bare = chunk_text("#\n\n#real", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&bare), vec![None]);
    assert_eq!(contents(&bare), vec!["#\n\n#real"]);
}

#[test]
fn a_document_of_only_headings_produces_no_chunks() {
    // Kept from the baseline on purpose: headings are labels, not body text.
    let chunks = chunk_text("# 只有标题\n\n## 第二个标题\n", limits::DEFAULT_MAX_CHARS)
        .expect("chunk headings");
    assert!(chunks.is_empty());
}

#[test]
fn a_long_paragraph_is_split_near_punctuation_without_losing_text() {
    let sentence = "这是一个用于测试分块的句子。";
    let text = sentence.repeat(200);
    let chunks = chunk_text(&text, 220).expect("chunk long paragraph");

    assert!(chunks.len() > 1);
    assert!(chunks
        .iter()
        .all(|chunk| chunk.content.chars().count() <= 220));
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| chunk.content.matches("这是一个").count())
            .sum::<usize>(),
        200,
        "no occurrence may be dropped"
    );
    assert_eq!(chunks[0].char_start, 0);
    assert_eq!(
        chunks.last().expect("last").char_end,
        u32::try_from(text.chars().count()).expect("fits")
    );
    for chunk in &chunks {
        let spanned = span(&text, chunk.char_start, chunk.char_end);
        assert_eq!(spanned.trim(), chunk.content);
    }
}

#[test]
fn paragraph_merging_respects_the_maximum() {
    let paragraphs = vec!["段落".repeat(30); 20];
    let text = paragraphs.join("\n\n");
    let chunks = chunk_text(&text, 300).expect("chunk paragraphs");
    assert!(chunks
        .iter()
        .all(|chunk| chunk.content.chars().count() <= 300));
    assert!(chunks.len() >= 2);
}

#[test]
fn small_paragraphs_are_merged_into_one_chunk() {
    let first = "甲".repeat(500);
    let second = "乙".repeat(500);
    let text = format!("{first}\n\n{second}");
    let chunks = chunk_text(&text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].content, text);
}

#[test]
fn crlf_offsets_point_into_the_original_text() {
    let text = "# 标题\r\n\r\n第一段。\r\n\r\n第二段。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk crlf");
    assert!(!chunks.is_empty());
    for chunk in &chunks {
        let spanned = span(text, chunk.char_start, chunk.char_end);
        let normalized_chunk: String = chunk
            .content
            .chars()
            .filter(|character| *character != '\r' && *character != '\n')
            .collect();
        let normalized_span: String = spanned
            .chars()
            .filter(|character| *character != '\r' && *character != '\n')
            .collect();
        assert!(
            normalized_span.contains(&normalized_chunk),
            "chunk {:?} must point into {:?}",
            chunk.content,
            spanned
        );
    }
    assert_eq!(chunks[0].heading.as_deref(), Some("标题"));
    assert!(chunks[0].char_start <= chunks.last().expect("last").char_end);
}

#[test]
fn unicode_spans_are_counted_in_scalars() {
    let text = "😀 记忆系统\n\nαβγ 数据库设计。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(contents(&chunks), vec![text.to_owned()]);
    assert_eq!(chunks[0].char_start, 0);
    assert_eq!(
        chunks[0].char_end,
        u32::try_from(text.chars().count()).expect("fits")
    );

    let sectioned = "# 🚀 发射\n\n😀 记忆系统。\n\n# 乙\n\nαβγ 数据库设计。";
    let chunks = chunk_text(sectioned, limits::DEFAULT_MAX_CHARS).expect("chunk sectioned");
    assert_eq!(
        headings(&chunks),
        vec![Some("🚀 发射".to_owned()), Some("乙".to_owned())]
    );
    assert_eq!(contents(&chunks), vec!["😀 记忆系统。", "αβγ 数据库设计。"]);
    for chunk in &chunks {
        assert_eq!(
            span(sectioned, chunk.char_start, chunk.char_end).trim(),
            chunk.content
        );
    }
}

#[test]
fn the_chunk_cap_keeps_the_remainder_instead_of_truncating() {
    let text = "x".repeat(1_000_100);
    let chunks = chunk_text(&text, limits::MIN_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), limits::MAX_CHUNKS);
    let last = chunks.last().expect("at least one chunk");
    assert_eq!(
        usize::try_from(last.char_end).expect("fits"),
        text.chars().count()
    );
    assert_eq!(
        last.content.chars().count(),
        limits::MIN_MAX_CHARS + 2 + 100
    );
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| chunk
                .content
                .chars()
                .filter(|character| *character == 'x')
                .count())
            .sum::<usize>(),
        text.chars().count(),
        "no text may be dropped"
    );
}

#[test]
fn invalid_target_sizes_are_rejected() {
    let error = chunk_text("正文", limits::MIN_MAX_CHARS - 1).expect_err("too small");
    assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "max_chars");
    assert!(TextChunker::with_max_chars(limits::MIN_MAX_CHARS - 1).is_err());
    assert!(TextChunker::with_max_chars(limits::MIN_MAX_CHARS).is_ok());
    assert_eq!(
        TextChunker::with_max_chars(300).expect("valid").max_chars(),
        300
    );
}

#[test]
fn the_chunker_splits_documents_through_the_storage_trait() {
    let text = format!("# 小节\n\n{}", "内容。".repeat(600));
    let chunks = TextChunker::new()
        .chunk(&document(&text))
        .expect("chunk a document");
    assert!(chunks.len() >= 2);
    assert_eq!(chunks[0].heading.as_deref(), Some("小节"));
    for chunk in &chunks {
        assert!(usize::try_from(chunk.char_end).expect("fits") <= text.chars().count());
        assert!(!chunk.content.trim().is_empty());
    }
}

#[test]
fn a_custom_chunker_size_flows_through_the_trait() {
    let text = "段落。".repeat(400);
    let chunker = TextChunker::with_max_chars(200).expect("valid chunker");
    let chunks = chunker.chunk(&document(&text)).expect("chunk");
    assert!(chunks.len() > 1);
    assert!(chunks
        .iter()
        .all(|chunk| chunk.content.chars().count() <= 200));
}
