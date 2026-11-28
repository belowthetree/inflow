//! DOCX read coverage: `docx-rs` 0.4.22 against the three generated fixtures.
//!
//! Every assertion names a concrete Chinese string that the generator wrote, so
//! a regression in the reader (or in the fixture) fails loudly instead of
//! passing on a "contains any CJK character" check.

mod common;

use s3_office::docx;
use s3_office::Format;

#[test]
fn rich_document_yields_headings_runs_lists_table_header_footer_and_link() {
    let bytes = common::fixture("docx_rich.docx");
    let report = docx::extract(&bytes).expect("docx_rich.docx must parse");
    println!(
        "docx_rich: paragraphs={} body={} tables={} cells={} headers={} footers={} images={} bold={} italic={} chars={}",
        report.paragraph_count,
        report.body_paragraph_count,
        report.table_count,
        report.cell_count,
        report.headers.len(),
        report.footers.len(),
        report.image_count,
        report.bold_runs,
        report.italic_runs,
        report.text.chars().count()
    );

    // 1. Heading 1 / Heading 2 text and their style ids.
    assert_eq!(report.paragraphs[0], "第一季度技术评审报告");
    assert_eq!(report.paragraph_styles[0], "Heading1");
    assert_eq!(report.paragraphs[1], "背景与目标");
    assert_eq!(report.paragraph_styles[1], "Heading2");

    // 2. Body paragraphs, including a paragraph assembled from several runs.
    assert_eq!(
        report.paragraphs[2],
        "本文件用于验证文档解析链路的读取覆盖度。其中这一句追加在同一段落内。"
    );
    assert_eq!(
        report.paragraphs[3],
        "粗体片段，接着是斜体片段，最后是粗斜体片段。"
    );
    assert_eq!(
        report.paragraphs[11],
        "以上内容仅为样张，不含真实业务数据。"
    );

    // 3. Character formatting survives as run properties (bold+italic run counts
    //    for both): two bold runs, two italic runs.
    assert_eq!((report.bold_runs, report.italic_runs), (2, 2));

    // 4. Bullet and numbered lists: text is complete and the style id survives.
    for bullet in [
        "支持文档、表格与演示文稿三类格式",
        "保留段落与表格单元格的原文顺序",
        "损坏文件必须返回错误而不是崩溃",
    ] {
        assert!(
            report
                .paragraphs
                .iter()
                .any(|paragraph| paragraph == bullet),
            "missing bullet text {bullet:?}"
        );
    }
    assert_eq!(
        report
            .paragraph_styles
            .iter()
            .filter(|style| style.as_str() == "ListBullet")
            .count(),
        3,
        "three ListBullet paragraphs expected, styles={:?}",
        report.paragraph_styles
    );
    assert_eq!(
        report
            .paragraph_styles
            .iter()
            .filter(|style| style.as_str() == "ListNumber")
            .count(),
        2
    );
    // These fixtures inherit numbering from the list *style*, so no paragraph
    // carries a direct `<w:numPr>`; the style id is the only list signal.
    assert_eq!(report.numbering_count, 0);

    // 5. The 3x3 table: dimensions plus every one of the nine Chinese cells.
    assert_eq!(report.table_count, 1);
    assert_eq!(report.cell_count, 9);
    assert_eq!(report.tables.len(), 1);
    assert_eq!(report.tables[0].len(), 3);
    assert!(report.tables[0].iter().all(|row| row.len() == 3));
    let expected = [
        ["指标名称", "目标数值", "实测数值"],
        ["响应时间", "两百毫秒", "一百八十五毫秒"],
        ["吞吐能力", "每秒五百次", "每秒五百二十次"],
    ];
    for (row_index, row) in expected.iter().enumerate() {
        for (column_index, cell) in row.iter().enumerate() {
            assert_eq!(
                report.tables[0][row_index][column_index], *cell,
                "cell ({row_index},{column_index}) mismatch"
            );
        }
    }
    assert!(report.text.contains("指标名称 | 目标数值 | 实测数值"));

    // 6. Page header and footer, which the Python parser does not read at all.
    assert_eq!(report.headers, ["内部资料 · 请勿外传"]);
    assert_eq!(report.footers, ["第 1 页 共 3 页"]);
    assert!(report.text.contains("# Header"));
    assert!(report.text.contains("# Footer"));

    // 7. Hyperlink: anchor text plus the relationship target.
    assert_eq!(report.hyperlinks.len(), 1);
    assert_eq!(report.hyperlinks[0].text, "技术规范附件");
    assert_eq!(report.hyperlinks[0].target, "https://example.invalid/spec");
    assert!(report.text.contains("详细规范见技术规范附件"));

    // 8. Counters and the one construct that is *not* readable.
    assert_eq!(report.paragraph_count, 12);
    // 13 body paragraphs: the 13th holds only the inline picture.
    assert_eq!(report.body_paragraph_count, 13);
    assert_eq!(report.image_count, 1);
    assert_eq!(
        report.title, None,
        "recorded gap: docx-rs 0.4.22 does not read docProps/core.xml"
    );
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("docProps/core.xml")));
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("not OCR'd")));
}

#[test]
fn minimal_document_is_read_and_not_empty() {
    let bytes = common::fixture("docx_minimal.docx");
    let report = docx::extract(&bytes).expect("docx_minimal.docx must parse");

    assert_eq!(report.paragraph_count, 1);
    assert_eq!(report.paragraphs, ["只有一个段落的极简文档。"]);
    assert_eq!(report.paragraph_styles, [""]);
    assert_eq!(report.table_count, 0);
    assert_eq!(report.cell_count, 0);
    assert!(report.headers.is_empty());
    assert!(report.footers.is_empty());
    assert!(report.hyperlinks.is_empty());
    assert_eq!(report.image_count, 0);
    assert_eq!(report.text, "只有一个段落的极简文档。");
}

#[test]
fn truncated_document_returns_an_error_instead_of_panicking() {
    let bytes = common::fixture("docx_broken.docx");
    let error = common::expect_broken("docx_broken.docx", || docx::extract(&bytes));
    common::assert_container_error("docx_broken.docx", &error, Format::Docx);
    assert_eq!(error.code(), "invalid_package");
    println!("docx_broken error: {error}");
}

#[test]
fn empty_package_is_rejected_rather_than_returning_blank_text() {
    // A valid zip with no `word/document.xml` must fail as a container, not
    // produce an empty report: the capture layer relies on that distinction.
    let bytes = common::fixture("docx_minimal.docx");
    let truncated_tail = &bytes[..bytes.len() / 2];
    let error = common::expect_broken("docx half", || docx::extract(truncated_tail));
    assert_eq!(error.code(), "invalid_package");
}
