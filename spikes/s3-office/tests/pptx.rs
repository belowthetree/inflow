//! PPTX read coverage: the `pptx` 0.1.0 crate versus the hand-written
//! `zip` + `quick-xml` fallback, on the same fixtures.
//!
//! The comparison is the point of this file: the crate gives text frames and
//! notes but no table cell text, the fallback gives everything the fixture
//! contains. Both are asserted, including the gap.

mod common;

use s3_office::slides::{extract_with_fallback, extract_with_pptx_crate};
use s3_office::Format;

const RICH_SLIDE_TEXT: [&str; 10] = [
    "信息世界产品路线图",
    "二零二六年第一季度技术评审",
    "本季度目标",
    "完成核心解析链路重构",
    "接入中文全文检索并验证召回",
    "修复多端同步的冲突合并缺陷",
    "补齐文档、表格、演示文稿的回归样张",
    "把解析失败收敛到稳定错误码",
    "风险与应对",
    "讲稿：先讲目标，再讲风险，控制在十分钟以内。",
];

const RICH_TABLE_CELLS: [&str; 6] = [
    "风险",
    "影响",
    "应对",
    "解析库过于年轻",
    "读取覆盖度不足",
    "手写兜底抽取",
];

#[test]
fn pptx_crate_reads_text_frames_and_notes_but_not_table_cells() {
    let bytes = common::fixture("pptx_rich.pptx");
    let report = extract_with_pptx_crate(&bytes).expect("pptx_rich.pptx must parse");
    println!(
        "pptx (crate): slides={} tables={} table_cells={} notes={} chars={}",
        report.slide_count,
        report.table_count,
        report.table_cells.len(),
        report.notes.len(),
        report.text.chars().count()
    );

    assert_eq!(report.slide_count, 3);
    assert_eq!(
        report.titles,
        ["信息世界产品路线图", "本季度目标", "风险与应对"]
    );
    for expected in RICH_SLIDE_TEXT {
        assert!(
            report.text.contains(expected),
            "pptx crate lost {expected:?}; text was {:#?}",
            report.text
        );
    }
    // Slide markers keep the reading order.
    assert!(report.text.contains("# Slide 1"));
    assert!(report.text.contains("# Slide 3"));
    let first = report.text.find("# Slide 1").expect("slide 1 marker");
    let third = report.text.find("# Slide 3").expect("slide 3 marker");
    assert!(first < third);

    // Speaker notes are readable on both slides that have them.
    assert_eq!(report.notes.len(), 2);
    assert!(report.notes[0].starts_with("讲稿：先讲目标"));
    assert!(report.notes[1].contains("手写兜底"));

    // The measured gap: one table is detected, none of its cells are readable.
    assert_eq!(report.table_count, 1);
    assert!(
        report.table_cells.is_empty(),
        "pptx 0.1.0 exposes no table cell text"
    );
    // Only the strings that appear *nowhere* else on the slides are asserted
    // absent ("风险" and "应对" also occur in the slide-3 title).
    for cell in ["解析库过于年轻", "读取覆盖度不足", "手写兜底抽取"] {
        assert!(
            !report.text.contains(cell),
            "unexpected: the crate path produced table cell {cell:?}"
        );
    }
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("table graphic frame")));
}

#[test]
fn fallback_reads_text_frames_notes_and_table_cells() {
    let bytes = common::fixture("pptx_rich.pptx");
    let report = extract_with_fallback(&bytes).expect("pptx_rich.pptx must parse");
    println!(
        "pptx (fallback): slides={} tables={} table_cells={} notes={} chars={}",
        report.slide_count,
        report.table_count,
        report.table_cells.len(),
        report.notes.len(),
        report.text.chars().count()
    );

    assert_eq!(report.slide_count, 3);
    assert_eq!(
        report.titles,
        ["信息世界产品路线图", "本季度目标", "风险与应对"]
    );
    for expected in RICH_SLIDE_TEXT {
        assert!(
            report.text.contains(expected),
            "fallback lost {expected:?}; text was {:#?}",
            report.text
        );
    }

    // Table cells, which the crate path cannot see at all.
    assert_eq!(report.table_count, 1);
    assert_eq!(report.table_cells, RICH_TABLE_CELLS);
    for cell in RICH_TABLE_CELLS {
        assert!(
            report.text.contains(cell),
            "fallback lost table cell {cell:?}"
        );
    }

    // Notes are attached to the slide block they belong to.
    assert_eq!(report.notes.len(), 2);
    assert!(report.notes[0].starts_with("讲稿：先讲目标"));
    assert!(report.text.contains("讲稿：演示文稿解析优先考虑手写兜底"));

    // Slide order follows p:sldIdLst, not the file names.
    let first = report.text.find("# Slide 1").expect("slide 1 marker");
    let second = report.text.find("# Slide 2").expect("slide 2 marker");
    let third = report.text.find("# Slide 3").expect("slide 3 marker");
    assert!(first < second && second < third);
    let table_at = report.text.find("解析库过于年轻").expect("table cell");
    assert!(
        table_at > third,
        "the table belongs to slide 3 but was emitted before it"
    );
}

#[test]
fn fallback_keeps_every_string_the_crate_path_reads() {
    // The fallback must not lose anything the crate found; it may only add.
    let bytes = common::fixture("pptx_rich.pptx");
    let crate_report = extract_with_pptx_crate(&bytes).expect("crate path");
    let fallback_report = extract_with_fallback(&bytes).expect("fallback");

    for expected in RICH_SLIDE_TEXT {
        assert!(
            crate_report.text.contains(expected),
            "precondition: crate path lost {expected:?}"
        );
        assert!(
            fallback_report.text.contains(expected),
            "fallback lost a string the crate path read: {expected:?}"
        );
    }
    assert_eq!(crate_report.slide_count, fallback_report.slide_count);
    assert_eq!(crate_report.notes, fallback_report.notes);
    assert_eq!(
        fallback_report.table_cells.len(),
        6,
        "the fallback adds the six table cells the crate path cannot read"
    );
}

#[test]
fn minimal_deck_is_read_and_not_empty() {
    let bytes = common::fixture("pptx_minimal.pptx");

    let from_crate = extract_with_pptx_crate(&bytes).expect("crate path");
    assert_eq!(from_crate.slide_count, 1);
    assert_eq!(from_crate.titles, ["单页演示文稿"]);
    assert!(from_crate.text.contains("单页演示文稿"));
    assert_eq!(from_crate.table_count, 0);
    assert!(from_crate.notes.is_empty());

    let from_fallback = extract_with_fallback(&bytes).expect("fallback");
    assert_eq!(from_fallback.slide_count, 1);
    assert_eq!(from_fallback.titles, ["单页演示文稿"]);
    assert!(from_fallback.text.contains("单页演示文稿"));
    assert_eq!(from_fallback.table_count, 0);
    assert!(from_fallback.table_cells.is_empty());
    assert!(from_fallback.notes.is_empty());
}

#[test]
fn truncated_deck_returns_an_error_instead_of_panicking() {
    let bytes = common::fixture("pptx_broken.pptx");

    let crate_error =
        common::expect_broken("pptx_broken crate", || extract_with_pptx_crate(&bytes));
    common::assert_container_error("pptx_broken crate", &crate_error, Format::Pptx);

    let fallback_error =
        common::expect_broken("pptx_broken fallback", || extract_with_fallback(&bytes));
    common::assert_container_error("pptx_broken fallback", &fallback_error, Format::Pptx);

    println!("pptx_broken crate error: {crate_error}");
    println!("pptx_broken fallback error: {fallback_error}");
}

#[test]
fn a_zip_without_slides_is_rejected() {
    // A DOCX is a valid zip but has no `ppt/presentation.xml`; the fallback has
    // to fail loudly instead of returning an empty string.
    let bytes = common::fixture("docx_minimal.docx");
    let error = common::expect_broken("docx as pptx fallback", || extract_with_fallback(&bytes));
    assert_eq!(error.code(), "malformed_part");
}
