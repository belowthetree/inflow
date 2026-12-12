//! Chunking and text-classification parity with `parsing/chunking.py` and
//! `classification.py` (algorithm version 1).
//!
//! M3 moved both algorithms to `inflow-parsing`; `inflow_core::text` re-exports them, so
//! these M1.5 assertions now guard the migrated implementation and its exact
//! legacy semantics (including `format = Some(Text)` for the inline-text path).

use inflow_core::text::{
    chunk_text, classify_text, TextChunker, CATEGORY_NOTE, CHUNKER_VERSION, MAX_TAGS,
};
use inflow_domain::enums::ItemFormat;
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::limits;
use inflow_domain::models::Document;
use inflow_storage::index::Chunker;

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

fn headings(chunks: &[inflow_storage::index::ChunkDraft]) -> Vec<Option<String>> {
    chunks.iter().map(|chunk| chunk.heading.clone()).collect()
}

fn contents(chunks: &[inflow_storage::index::ChunkDraft]) -> Vec<String> {
    chunks.iter().map(|chunk| chunk.content.clone()).collect()
}

#[test]
fn chunker_version_matches_the_domain_limit() {
    assert_eq!(CHUNKER_VERSION, "1");
    assert_eq!(CHUNKER_VERSION, limits::CHUNKER_VERSION);
    let chunker = TextChunker::new();
    assert_eq!(chunker.version(), CHUNKER_VERSION);
    assert_eq!(chunker.max_chars(), limits::DEFAULT_MAX_CHARS);
}

#[test]
fn blank_text_produces_no_chunks_and_bad_sizes_are_rejected() {
    for blank in ["", "   ", "\n\n\t"] {
        assert!(chunk_text(blank, limits::DEFAULT_MAX_CHARS)
            .expect("blank text is not an error")
            .is_empty());
    }
    let error =
        chunk_text("正文", limits::MIN_MAX_CHARS - 1).expect_err("a too small target is invalid");
    assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "max_chars");
    assert!(TextChunker::with_max_chars(limits::MIN_MAX_CHARS - 1).is_err());
    assert!(TextChunker::with_max_chars(limits::MIN_MAX_CHARS).is_ok());
}

#[test]
fn markdown_and_numbered_headings_start_new_chunks() {
    let text = "# 会议纪要\n\n第一段。\n\n## 预算\n\n第二段。\n\n一、附录\n\n第三段。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(contents(&chunks), vec!["第一段。", "第二段。", "第三段。"]);
    assert_eq!(
        headings(&chunks),
        vec![
            Some("会议纪要".to_owned()),
            Some("预算".to_owned()),
            Some("一、附录".to_owned()),
        ]
    );

    // Every recognised heading form: `第…章`, `一、` and the numbered form with
    // trailing punctuation, exactly like the Python regex.
    let numbered = "第一章 概述\n\n正文甲。\n\n1.2. 方法\n\n正文乙。";
    let chunks = chunk_text(numbered, limits::DEFAULT_MAX_CHARS).expect("chunk numbered");
    assert_eq!(
        headings(&chunks),
        vec![Some("第一章 概述".to_owned()), Some("1.2. 方法".to_owned())]
    );
    assert_eq!(contents(&chunks), vec!["正文甲。", "正文乙。"]);

    // `1.2 方法` is a heading too: the Python regex backtracks the repeated
    // `(?:\.[0-9]+)` group because "1." + `\S` ("2") already satisfies
    // `[、.．]\s*\S`. M1.5's Rust port missed this backtracking; M3 T1 fixed it
    // to match Python without changing the algorithm version (round12 T1).
    let backtracked =
        chunk_text("1.2 方法\n\n正文。", limits::DEFAULT_MAX_CHARS).expect("chunk plain");
    assert_eq!(headings(&backtracked), vec![Some("1.2 方法".to_owned())]);
    assert_eq!(contents(&backtracked), vec!["正文。"]);
}

#[test]
fn six_hashes_are_a_heading_and_seven_are_body_text() {
    let six = chunk_text("###### 六标题\n\n正文一。", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&six), vec![Some("六标题".to_owned())]);
    assert_eq!(contents(&six), vec!["正文一。"]);

    let seven =
        chunk_text("####### 七标题\n\n正文二。", limits::DEFAULT_MAX_CHARS).expect("chunk seven");
    assert_eq!(headings(&seven), vec![None]);
    assert_eq!(contents(&seven), vec!["####### 七标题\n\n正文二。"]);

    // A bare hash without trailing whitespace is content, not a heading.
    let bare = chunk_text("#\n\n#real", limits::DEFAULT_MAX_CHARS).expect("chunk bare");
    assert_eq!(headings(&bare), vec![None]);
    assert_eq!(contents(&bare), vec!["#\n\n#real"]);
}

#[test]
fn unicode_character_spans_point_at_the_source_text() {
    // Short paragraphs merge into one chunk, exactly like the baseline.
    let text = "😀 记忆系统\n\nαβγ 数据库设计。";
    let chunks = chunk_text(text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(contents(&chunks), vec![text.to_owned()]);
    let chars: Vec<char> = text.chars().collect();
    assert_eq!(usize::try_from(chunks[0].char_start).expect("start"), 0);
    assert_eq!(
        usize::try_from(chunks[0].char_end).expect("end"),
        chars.len()
    );
    assert_eq!(chunks[0].content, text);

    // Headings start new chunks; every span still points at the source block
    // even though the offsets count characters, not bytes.
    let sectioned = "# 🚀 发射\n\n😀 记忆系统。\n\n# 乙\n\nαβγ 数据库设计。";
    let chunks = chunk_text(sectioned, limits::DEFAULT_MAX_CHARS).expect("chunk sectioned");
    assert_eq!(
        headings(&chunks),
        vec![Some("🚀 发射".to_owned()), Some("乙".to_owned())]
    );
    assert_eq!(contents(&chunks), vec!["😀 记忆系统。", "αβγ 数据库设计。"]);

    let chars: Vec<char> = sectioned.chars().collect();
    for (index, chunk) in chunks.iter().enumerate() {
        let start = usize::try_from(chunk.char_start).expect("start");
        let end = usize::try_from(chunk.char_end).expect("end");
        assert!(end > start && end <= chars.len());
        let spanned: String = chars[start..end].iter().collect();
        assert_eq!(spanned.trim(), chunk.content);
        if index > 0 {
            assert!(
                chunks[index - 1].char_end <= chunk.char_start,
                "chunk spans must not overlap"
            );
        }
    }

    let heading = chunk_text("# 🚀 发射\n\n😀全角", limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(headings(&heading), vec![Some("🚀 发射".to_owned())]);
    assert_eq!(contents(&heading), vec!["😀全角"]);
}

#[test]
fn a_long_paragraph_is_split_at_sentence_boundaries_without_losing_text() {
    let sentence = "这是一句需要被切分的长句子。";
    let paragraph = sentence.repeat(300);
    let chunks = chunk_text(&paragraph, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert!(
        chunks.len() >= 3,
        "the paragraph must be split: {}",
        chunks.len()
    );

    for chunk in &chunks {
        assert!(chunk.content.chars().count() <= limits::DEFAULT_MAX_CHARS);
    }
    for chunk in &chunks[..chunks.len() - 1] {
        assert!(
            chunk.content.ends_with('。'),
            "a cut must land on a sentence boundary: {:?}",
            chunk.content.chars().last()
        );
    }
    let rebuilt: String = chunks.iter().map(|chunk| chunk.content.clone()).collect();
    assert_eq!(rebuilt, paragraph, "splitting must not drop any text");
}

#[test]
fn small_paragraphs_are_merged_up_to_the_limit() {
    let first = "甲".repeat(500);
    let second = "乙".repeat(500);
    let text = format!("{first}\n\n{second}");
    let chunks = chunk_text(&text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].content, text);

    // A paragraph that would push the chunk over the limit starts a new one.
    let wide_first = "甲".repeat(700);
    let wide_second = "乙".repeat(700);
    let text = format!("{wide_first}\n\n{wide_second}");
    let chunks = chunk_text(&text, limits::DEFAULT_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), 2);
    assert_eq!(contents(&chunks), vec![wide_first, wide_second]);
}

#[test]
fn the_chunk_cap_keeps_the_remainder_instead_of_truncating() {
    let text = "x".repeat(1_000_100);
    let chunks = chunk_text(&text, limits::MIN_MAX_CHARS).expect("chunk");
    assert_eq!(chunks.len(), limits::MAX_CHUNKS);
    let last = chunks.last().expect("at least one chunk");
    assert_eq!(
        usize::try_from(last.char_end).expect("end"),
        text.chars().count()
    );
    assert_eq!(
        last.content.chars().count(),
        limits::MIN_MAX_CHARS + 2 + 100
    );
    let total = chunks
        .iter()
        .map(|chunk| chunk.content.chars().filter(|ch| *ch == 'x').count())
        .sum::<usize>();
    assert_eq!(total, text.chars().count(), "no text may be dropped");
}

#[test]
fn the_chunker_splits_documents_through_the_storage_trait() {
    let text = format!("# 小节\n\n{}", "内容。".repeat(600));
    let document = document(&text);
    let chunks = TextChunker::new()
        .chunk(&document)
        .expect("chunk a document");
    assert!(chunks.len() >= 2);
    assert_eq!(chunks[0].heading.as_deref(), Some("小节"));
    for chunk in &chunks {
        assert!(usize::try_from(chunk.char_end).expect("end") <= text.chars().count());
    }
}

#[test]
fn text_classification_is_the_note_category_with_keyword_tags() {
    let classification = classify_text("会议纪要", "讨论预算与合同");
    assert_eq!(classification.category, CATEGORY_NOTE);
    assert_eq!(classification.format, Some(ItemFormat::Text));
    assert_eq!(classification.tags, vec!["会议", "合同", "预算"]);

    let plain = classify_text("随手写的一句话", "今天天气很好");
    assert!(plain.tags.is_empty());
    assert_eq!(plain.category, CATEGORY_NOTE);
}

#[test]
fn text_classification_matches_keywords_case_insensitively() {
    let classification = classify_text("Weekly report", "Meeting MINUTES about the contract");
    assert_eq!(classification.tags, vec!["会议", "报告", "合同"]);
}

#[test]
fn text_classification_keeps_at_most_eight_tags_in_table_order() {
    let text = "meeting minutes report contract agreement invoice receipt resume \
                proposal budget requirement design";
    let classification = classify_text("", text);
    assert_eq!(classification.tags.len(), MAX_TAGS);
    assert_eq!(
        classification.tags,
        vec!["会议", "报告", "合同", "发票", "简历", "方案", "预算", "需求"]
    );
    assert!(
        !classification.tags.iter().any(|tag| tag == "设计"),
        "the tag cap must cut the table off before 设计"
    );
}

#[test]
fn text_classification_only_scans_the_first_twenty_thousand_characters() {
    let mut late = "a".repeat(20_000);
    late.push_str("预算");
    assert!(classify_text("", &late).tags.is_empty());

    let early = format!("预算{}", "a".repeat(40_000));
    assert_eq!(classify_text("", &early).tags, vec!["预算"]);
}
