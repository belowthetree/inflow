//! DOCX/XLSX/PPTX parsing, the shared ZIP budget and the Office failure layers.
//!
//! Fixtures are synthetic documents generated locally with `python-docx`,
//! `openpyxl` and `python-pptx` (the same libraries the legacy Python tests
//! used); no real user document is included. Every parser is reached through
//! [`ParserRegistry`], so the DOCX panic boundary is exercised on the malformed
//! samples as well.
//!
//! Failure layers are asserted separately, mirroring the legacy order:
//!
//! * a non-ZIP or truncated container fails in the shared budget with
//!   `invalid_office_package`;
//! * a readable ZIP that is not the expected OOXML package fails in the format
//!   parser with `invalid_docx` / `invalid_xlsx` / `invalid_pptx`.

use std::io::{Cursor, Write};
use std::sync::Arc;

use inflow_domain::limits;
use inflow_domain::ErrorCode;
use inflow_parsing::archive::ensure_zip_budget;
use inflow_parsing::{
    DocxParser, ParseInput, ParsedDocument, ParserRegistry, PptxParser, XlsxParser, DOCX_PARSER_ID,
    DOCX_PARSER_VERSION, PPTX_PARSER_ID, PPTX_PARSER_VERSION, XLSX_PARSER_ID, XLSX_PARSER_VERSION,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000001";
const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const PPTX_MIME: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

fn registry() -> ParserRegistry {
    let mut registry = ParserRegistry::new();
    registry
        .register(Arc::new(DocxParser::try_new().expect("docx parser")))
        .expect("register docx");
    registry
        .register(Arc::new(XlsxParser::try_new().expect("xlsx parser")))
        .expect("register xlsx");
    registry
        .register(Arc::new(PptxParser::try_new().expect("pptx parser")))
        .expect("register pptx");
    registry
}

fn parse_input(data: impl Into<Vec<u8>>, mime: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data, mime, name).expect("valid parse input")
}

fn parse_ok(data: impl Into<Vec<u8>>, mime: &str, name: &str) -> ParsedDocument {
    registry()
        .parse(&parse_input(data, mime, name))
        .expect("parse must succeed")
}

fn parse_error(data: impl Into<Vec<u8>>, mime: &str, name: &str) -> inflow_domain::IwError {
    registry()
        .parse(&parse_input(data, mime, name))
        .expect_err("parse must fail")
}

fn warning_contains(document: &ParsedDocument, needle: &str) -> bool {
    document
        .warnings()
        .iter()
        .any(|warning| warning.contains(needle))
}

// ---------------------------------------------------------------------------
// DOCX
// ---------------------------------------------------------------------------

#[test]
fn docx_rich_reads_body_order_tables_title_links_and_image_counts() {
    let document = parse_ok(
        include_bytes!("fixtures/office/docx_rich.docx"),
        DOCX_MIME,
        "docx_rich.docx",
    );

    assert_eq!(document.parser_id(), DOCX_PARSER_ID);
    assert_eq!(document.parser_version(), DOCX_PARSER_VERSION);
    assert_eq!(document.title(), Some("技术评审报告"));
    let text = document.text();
    assert!(text.contains("第一季度技术评审报告"));
    assert!(text.contains("本文件用于验证文档解析链路的读取覆盖度。其中这一句追加在同一段落内。"));
    assert!(text.contains("指标名称 | 目标数值 | 实测数值"));
    assert!(text.contains("响应时间 | 两百毫秒 | 一百八十五毫秒"));
    assert!(text.contains("技术规范附件"));

    // Header/footer are a deliberate net gain over the legacy reader, so the new
    // baseline asserts them instead of pretending the Python output is golden.
    assert!(text.contains("# Header"));
    assert!(text.contains("内部资料 · 请勿外传"));
    assert!(text.contains("# Footer"));
    assert!(text.contains("第 1 页 共 3 页"));

    // Body paragraphs and tables stay in document order, before the header block.
    let body = text.find("下表给出三项关键指标").expect("body paragraph");
    let table = text.find("指标名称 | 目标数值").expect("table row");
    let header = text.find("# Header").expect("header marker");
    assert!(body < table && table < header);

    assert_eq!(document.metadata()["table_count"], 1);
    assert_eq!(document.metadata()["image_count"], 1);
    assert!(
        document.metadata()["paragraph_count"]
            .as_u64()
            .expect("paragraph_count")
            >= 2
    );
    assert!(warning_contains(
        &document,
        "embedded image(s) were not OCR'd"
    ));
    assert!(!warning_contains(&document, "tracked changes"));
}

#[test]
fn docx_minimal_reads_one_paragraph_without_a_title() {
    let document = parse_ok(
        include_bytes!("fixtures/office/docx_minimal.docx"),
        DOCX_MIME,
        "docx_minimal.docx",
    );
    assert_eq!(document.text(), "只有一个段落的极简文档。");
    assert_eq!(document.title(), None);
    assert_eq!(document.metadata()["table_count"], 0);
    assert_eq!(document.metadata()["image_count"], 0);
    assert!(document.warnings().is_empty());
}

#[test]
fn docx_tables_keep_multiple_tables_and_multi_paragraph_cells() {
    let document = parse_ok(
        include_bytes!("fixtures/office/docx_tables.docx"),
        DOCX_MIME,
        "docx_tables.docx",
    );
    assert_eq!(document.title(), Some("表格与段落样张"));
    let text = document.text();
    assert!(text.contains("第一段：本表用于验证多表格与单元格内多段落。"));
    assert!(text.contains("第二段：段落顺序必须与正文一致。"));
    assert!(text.contains("名称 | 数量 | 备注"));
    assert!(text.contains("苹果 | 3 | 第一行 第二行"));
    assert!(text.contains("合计 | 3"));
    assert_eq!(document.metadata()["table_count"], 2);
}

#[test]
fn docx_without_body_text_is_a_stable_no_text_error() {
    let error = parse_error(
        include_bytes!("fixtures/office/docx_empty.docx"),
        DOCX_MIME,
        "docx_empty.docx",
    );
    assert_eq!(error.code(), ErrorCode::DocxNoText);
}

#[test]
fn docx_a_truncated_container_fails_in_the_zip_budget_without_a_panic() {
    // The registry wraps the docx-rs call in catch_unwind. A panic would surface
    // as parse_failed, so the stable invalid_office_package assertion below also
    // proves the malformed sample did not take the panic path.
    let error = parse_error(
        include_bytes!("fixtures/office/docx_broken.docx"),
        DOCX_MIME,
        "docx_broken.docx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidOfficePackage);
}

#[test]
fn docx_a_readable_zip_without_word_parts_is_invalid_docx() {
    let error = parse_error(
        include_bytes!("fixtures/office/docx_invalid.docx"),
        DOCX_MIME,
        "docx_invalid.docx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidDocx);
}

#[test]
fn docx_is_selected_by_mime_or_extension() {
    for (mime, name) in [
        ("application/octet-stream", "unknown-mime.docx"),
        (DOCX_MIME, "no-extension.bin"),
    ] {
        let document = parse_ok(
            include_bytes!("fixtures/office/docx_minimal.docx"),
            mime,
            name,
        );
        assert_eq!(document.parser_id(), DOCX_PARSER_ID);
    }
}

// ---------------------------------------------------------------------------
// XLSX
// ---------------------------------------------------------------------------

#[test]
fn xlsx_rich_reads_sheets_values_dates_and_merged_cells() {
    let document = parse_ok(
        include_bytes!("fixtures/office/xlsx_rich.xlsx"),
        XLSX_MIME,
        "xlsx_rich.xlsx",
    );
    assert_eq!(document.parser_id(), XLSX_PARSER_ID);
    assert_eq!(document.parser_version(), XLSX_PARSER_VERSION);
    let text = document.text();

    assert!(text.contains("# Sheet: 销售数据"));
    assert!(text.contains("# Sheet: 人员名单"));
    assert!(text.contains("# Sheet: 备注说明"));
    assert!(text.contains("产品名称\t单价\t数量\t金额\t上架日期"));
    // The formula column has no cached value, so it is absent; the date follows.
    assert!(text.contains("无线键盘\t299\t12\t2026-01-15 00:00:00"));
    assert!(text.contains("静音鼠标\t159\t30\t2026-01-20 00:00:00"));
    assert!(!text.contains("=B3*C3"));
    assert!(!text.contains("=SUM"));
    assert!(text.contains("2023-05-08 00:00:00"));

    // A1:E1 and A1:D1 are merged; only the top-left value remains.
    assert!(text
        .lines()
        .any(|line| line == "二零二六年第一季度销售额统计表"));
    assert_eq!(document.metadata()["merged_region_count"], 2);
    assert!(warning_contains(
        &document,
        "merged region(s) keep only the top-left value"
    ));

    assert_eq!(document.metadata()["sheet_count"], 3);
    assert_eq!(document.metadata()["sheets_read"], 3);
    assert_eq!(document.metadata()["row_count"], 15);
}

#[test]
fn xlsx_minimal_reads_one_sheet_and_one_cell() {
    let document = parse_ok(
        include_bytes!("fixtures/office/xlsx_minimal.xlsx"),
        XLSX_MIME,
        "xlsx_minimal.xlsx",
    );
    assert_eq!(document.text(), "# Sheet: 单页\n唯一单元格");
    assert_eq!(document.metadata()["sheet_count"], 1);
    assert_eq!(document.metadata()["row_count"], 1);
}

#[test]
fn xlsx_limits_report_sheet_row_column_and_cell_caps() {
    let document = parse_ok(
        include_bytes!("fixtures/office/xlsx_limits.xlsx"),
        XLSX_MIME,
        "xlsx_limits.xlsx",
    );
    assert_eq!(document.metadata()["sheet_count"], 51);
    assert_eq!(document.metadata()["sheets_read"], 50);
    assert_eq!(document.metadata()["row_count"], 5049);
    assert!(warning_contains(
        &document,
        "only the first 50 of 51 worksheets were read"
    ));
    assert!(warning_contains(
        &document,
        "1 worksheet(s) were truncated at 5000 rows"
    ));
    assert!(warning_contains(
        &document,
        "1 row(s) were truncated at 100 columns"
    ));
    assert!(warning_contains(
        &document,
        "1 cell(s) were truncated at 2000 characters"
    ));

    let text = document.text();
    assert!(text.contains("行5000"));
    assert!(!text.contains("行5001"));
    assert!(text.contains("列100"));
    assert!(!text.contains("列101"));
    assert!(text.contains("填充值50"));
    assert!(!text.contains("填充值51"));
    let wide_line = text
        .lines()
        .find(|line| line.starts_with('超'))
        .expect("the truncated wide row must be present");
    assert_eq!(wide_line.chars().filter(|ch| *ch == '超').count(), 2000);
}

#[test]
fn xlsx_empty_workbook_is_a_stable_no_text_error() {
    let error = parse_error(
        include_bytes!("fixtures/office/xlsx_empty.xlsx"),
        XLSX_MIME,
        "xlsx_empty.xlsx",
    );
    assert_eq!(error.code(), ErrorCode::XlsxNoText);
}

#[test]
fn xlsx_a_truncated_container_fails_in_the_zip_budget() {
    let error = parse_error(
        include_bytes!("fixtures/office/xlsx_broken.xlsx"),
        XLSX_MIME,
        "xlsx_broken.xlsx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidOfficePackage);
}

#[test]
fn xlsx_a_readable_zip_without_workbook_parts_is_invalid_xlsx() {
    let error = parse_error(
        include_bytes!("fixtures/office/xlsx_invalid.xlsx"),
        XLSX_MIME,
        "xlsx_invalid.xlsx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidXlsx);
}

#[test]
fn xlsx_is_selected_by_mime_or_extension_including_macro_workbooks() {
    for (mime, name) in [
        ("application/octet-stream", "unknown-mime.xlsm"),
        (
            "application/vnd.ms-excel.sheet.macroenabled.12",
            "macro-workbook.bin",
        ),
    ] {
        let document = parse_ok(
            include_bytes!("fixtures/office/xlsx_minimal.xlsx"),
            mime,
            name,
        );
        assert_eq!(document.parser_id(), XLSX_PARSER_ID);
    }
}

#[test]
fn oversized_canonical_text_is_clamped_with_a_warning_before_the_registry_limit() {
    let document = parse_ok(
        include_bytes!("fixtures/office/xlsx_oversized.xlsx"),
        XLSX_MIME,
        "xlsx_oversized.xlsx",
    );
    assert_eq!(document.text_length(), limits::MAX_TEXT_CHARS);
    assert!(warning_contains(
        &document,
        "canonical text truncated to 1000000 characters"
    ));

    // The registry applies its own (possibly smaller) output budget after the
    // plugin returned; it must reject the clamped 1,000,000-character result.
    let mut registry =
        ParserRegistry::with_limits(limits::MAX_INPUT_BYTES, limits::MAX_MEDIA_INPUT_BYTES, 1000)
            .expect("custom limits");
    registry
        .register(Arc::new(XlsxParser::try_new().expect("xlsx parser")))
        .expect("register xlsx");
    let error = registry
        .parse(&parse_input(
            include_bytes!("fixtures/office/xlsx_oversized.xlsx"),
            XLSX_MIME,
            "xlsx_oversized.xlsx",
        ))
        .expect_err("registry must enforce its own text budget");
    assert_eq!(error.code(), ErrorCode::TextTooLarge);
    assert_eq!(error.details()["text_length"], 1_000_000);
    assert_eq!(error.details()["max_text_chars"], 1000);
}

// ---------------------------------------------------------------------------
// PPTX
// ---------------------------------------------------------------------------

#[test]
fn pptx_rich_reads_slides_tables_and_notes_in_presentation_order() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_rich.pptx"),
        PPTX_MIME,
        "pptx_rich.pptx",
    );
    assert_eq!(document.parser_id(), PPTX_PARSER_ID);
    assert_eq!(document.parser_version(), PPTX_PARSER_VERSION);
    assert_eq!(document.title(), Some("信息世界产品路线图"));
    let text = document.text();
    assert!(text.contains("# Slide 1"));
    assert!(text.contains("信息世界产品路线图"));
    assert!(text.contains("二零二六年第一季度技术评审"));
    assert!(text.contains("# Slide 2"));
    assert!(text.contains("本季度目标"));
    assert!(text.contains("完成核心解析链路重构"));
    assert!(text.contains("# Slide 3"));
    assert!(text.contains("风险与应对"));
    assert!(text.contains("风险 | 影响 | 应对"));
    assert!(text.contains("解析库过于年轻 | 读取覆盖度不足 | 手写兜底抽取"));
    assert!(text.contains("Notes:"));
    assert!(text.contains("讲稿：先讲目标，再讲风险，控制在十分钟以内。"));
    assert!(text.contains("讲稿：演示文稿解析优先考虑手写兜底，不要把里程碑压在零版本依赖上。"));

    let first = text.find("# Slide 1").expect("slide 1");
    let second = text.find("# Slide 2").expect("slide 2");
    let third = text.find("# Slide 3").expect("slide 3");
    assert!(first < second && second < third);
    assert!(text.find("风险与应对").expect("slide 3 title") > third);

    assert_eq!(document.metadata()["slide_count"], 3);
    assert_eq!(document.metadata()["slides_read"], 3);
    assert_eq!(document.metadata()["table_count"], 1);
    assert_eq!(document.metadata()["image_count"], 0);
    assert_eq!(document.metadata()["chart_count"], 0);
    let titles = document.metadata()["titles"]
        .as_array()
        .expect("titles array")
        .iter()
        .filter_map(|value| value.as_str())
        .collect::<Vec<_>>();
    assert_eq!(titles, ["信息世界产品路线图", "本季度目标", "风险与应对"]);
}

#[test]
fn pptx_minimal_reads_one_slide() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_minimal.pptx"),
        PPTX_MIME,
        "pptx_minimal.pptx",
    );
    assert_eq!(document.text(), "# Slide 1\n单页演示文稿");
    assert_eq!(document.title(), Some("单页演示文稿"));
    assert_eq!(document.metadata()["slide_count"], 1);
}

#[test]
fn pptx_title_placeholder_wins_even_when_a_body_shape_precedes_it() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_reordered_title.pptx"),
        PPTX_MIME,
        "pptx_reordered_title.pptx",
    );

    // The body shape is first in slide1.xml. The title must still come from the
    // `p:ph type="title"` shape, and the body lines must keep their XML order.
    assert_eq!(document.title(), Some("真实标题"));
    let titles = document.metadata()["titles"]
        .as_array()
        .expect("titles array")
        .iter()
        .filter_map(|value| value.as_str())
        .collect::<Vec<_>>();
    assert_eq!(titles, ["真实标题"]);

    let text = document.text();
    let lines = text.lines().collect::<Vec<_>>();
    assert_eq!(lines.first().copied(), Some("# Slide 1"));
    assert_eq!(lines.get(1).copied(), Some("正文段落一"));
    assert_eq!(lines.get(2).copied(), Some("正文段落二"));
    assert_eq!(lines.get(3).copied(), Some("真实标题"));
    assert!(text.find("正文段落一").expect("body 1") < text.find("正文段落二").expect("body 2"));
    assert!(text.find("正文段落二").expect("body 2") < text.find("真实标题").expect("title"));
}

#[test]
fn pptx_without_a_title_placeholder_does_not_use_the_first_body_line() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_no_title.pptx"),
        PPTX_MIME,
        "pptx_no_title.pptx",
    );
    assert_eq!(document.title(), None);
    let titles = document.metadata()["titles"]
        .as_array()
        .expect("titles array");
    assert!(titles.is_empty());
    assert_eq!(document.text(), "# Slide 1\n没有标题的正文");
}

#[test]
fn pptx_media_counts_images_and_charts_and_skips_notes_fields() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_media.pptx"),
        PPTX_MIME,
        "pptx_media.pptx",
    );
    let text = document.text();
    assert_eq!(document.title(), Some("媒体与图表"));
    assert!(text.contains("# Slide 1"));
    assert!(text.contains("媒体与图表"));
    assert!(text.contains("图片说明"));
    assert!(text.contains("# Slide 2"));
    assert!(text.contains("图表页"));
    assert!(text.contains("Notes:"));
    assert!(text.contains("本页含图表与页码域。"));
    // The slide-number field in the notes carries 999 and must be skipped.
    assert!(!text.contains("999"));
    // Chart data lives in a separate chart part; it is counted, not converted.
    assert!(!text.contains("销量"));
    assert!(!text.contains("一月"));

    assert_eq!(document.metadata()["image_count"], 1);
    assert_eq!(document.metadata()["chart_count"], 1);
    assert_eq!(document.metadata()["slide_count"], 2);
    assert!(warning_contains(&document, "1 image(s) were not OCR'd"));
    assert!(warning_contains(
        &document,
        "1 chart(s) were not converted to data text"
    ));
}

#[test]
fn pptx_limits_report_slide_and_table_row_caps() {
    let document = parse_ok(
        include_bytes!("fixtures/office/pptx_limits.pptx"),
        PPTX_MIME,
        "pptx_limits.pptx",
    );
    assert_eq!(document.metadata()["slide_count"], 301);
    assert_eq!(document.metadata()["slides_read"], 300);
    assert!(warning_contains(
        &document,
        "only the first 300 of 301 slides were read"
    ));
    assert!(warning_contains(
        &document,
        "1 table(s) were truncated at 500 rows"
    ));

    let text = document.text();
    assert!(text.contains("# Slide 300"));
    assert!(!text.contains("# Slide 301"));
    assert!(text.contains("幻灯片300"));
    assert!(!text.contains("幻灯片301"));
    assert!(text.contains("表格行500"));
    assert!(!text.contains("表格行501"));
}

#[test]
fn pptx_empty_presentation_is_a_stable_no_text_error() {
    let error = parse_error(
        include_bytes!("fixtures/office/pptx_empty.pptx"),
        PPTX_MIME,
        "pptx_empty.pptx",
    );
    assert_eq!(error.code(), ErrorCode::PptxNoText);
}

#[test]
fn pptx_a_truncated_container_fails_in_the_zip_budget() {
    let error = parse_error(
        include_bytes!("fixtures/office/pptx_broken.pptx"),
        PPTX_MIME,
        "pptx_broken.pptx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidOfficePackage);
}

#[test]
fn pptx_a_readable_zip_without_presentation_part_is_invalid_pptx() {
    let error = parse_error(
        include_bytes!("fixtures/office/pptx_invalid.pptx"),
        PPTX_MIME,
        "pptx_invalid.pptx",
    );
    assert_eq!(error.code(), ErrorCode::InvalidPptx);
}

#[test]
fn pptx_is_selected_by_mime_or_extension_including_macro_presentations() {
    for (mime, name) in [
        ("application/octet-stream", "unknown-mime.pptm"),
        (
            "application/vnd.ms-powerpoint.presentation.macroenabled.12",
            "macro-presentation.bin",
        ),
    ] {
        let document = parse_ok(
            include_bytes!("fixtures/office/pptx_minimal.pptx"),
            mime,
            name,
        );
        assert_eq!(document.parser_id(), PPTX_PARSER_ID);
    }
}

// ---------------------------------------------------------------------------
// Shared ZIP budget
// ---------------------------------------------------------------------------

fn zip_with_entries(count: usize) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..count {
        writer
            .start_file(
                format!("part{index}.xml"),
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .expect("start zip entry");
    }
    writer.finish().expect("finish zip").into_inner()
}

fn zip_with_declared_size(size: u64) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "word/document.xml",
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .expect("start zip entry");
    let chunk = [0_u8; 64 * 1024];
    let mut remaining = size;
    while remaining > 0 {
        let take = remaining.min(chunk.len() as u64) as usize;
        writer.write_all(&chunk[..take]).expect("write zeros");
        remaining -= take as u64;
    }
    writer.finish().expect("finish zip").into_inner()
}

#[test]
fn zip_budget_rejects_too_many_entries() {
    let data = zip_with_entries(limits::MAX_ARCHIVE_ENTRIES + 1);
    let error = ensure_zip_budget(&data).expect_err("entry cap must be enforced");
    assert_eq!(error.code(), ErrorCode::OfficeArchiveTooComplex);
    assert_eq!(
        error.details()["entries"],
        (limits::MAX_ARCHIVE_ENTRIES + 1) as u64
    );
    assert_eq!(
        error.details()["max_entries"],
        limits::MAX_ARCHIVE_ENTRIES as u64
    );
}

#[test]
fn zip_budget_rejects_a_declared_expansion_beyond_the_limit() {
    let data = zip_with_declared_size(limits::MAX_ARCHIVE_UNCOMPRESSED_BYTES + 1);
    let error = ensure_zip_budget(&data).expect_err("declared cap must be enforced");
    assert_eq!(error.code(), ErrorCode::OfficeArchiveTooLarge);
    assert_eq!(error.details()["reason"], "declared");
    assert_eq!(
        error.details()["max_uncompressed_bytes"],
        limits::MAX_ARCHIVE_UNCOMPRESSED_BYTES
    );

    // The parsers run the shared budget before their format library, so a
    // too-large archive is reported as the archive error, not invalid_xlsx.
    let error = parse_error(data, XLSX_MIME, "bomb.xlsx");
    assert_eq!(error.code(), ErrorCode::OfficeArchiveTooLarge);
}

#[test]
fn every_office_parser_checks_the_zip_budget_before_the_format_library() {
    for (mime, name) in [
        (DOCX_MIME, "not-a-package.docx"),
        (XLSX_MIME, "not-a-package.xlsx"),
        (PPTX_MIME, "not-a-package.pptx"),
    ] {
        let error = parse_error(b"this is not an office package", mime, name);
        assert_eq!(error.code(), ErrorCode::InvalidOfficePackage, "{name}");
    }

    let complex = zip_with_entries(limits::MAX_ARCHIVE_ENTRIES + 1);
    let error = parse_error(complex, DOCX_MIME, "complex.docx");
    assert_eq!(error.code(), ErrorCode::OfficeArchiveTooComplex);
}

#[test]
fn zip_budget_accepts_normal_office_packages_and_rejects_non_zip_bytes() {
    ensure_zip_budget(include_bytes!("fixtures/office/docx_rich.docx"))
        .expect("a normal package fits the budget");

    let error = ensure_zip_budget(b"this is not a zip file").expect_err("non-zip bytes");
    assert_eq!(error.code(), ErrorCode::InvalidOfficePackage);
    assert!(!error.to_string().contains("\\"));
}
