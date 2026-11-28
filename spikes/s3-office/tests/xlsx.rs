//! XLSX read coverage: `calamine` 0.38.0 against the three generated fixtures.

mod common;

use s3_office::xlsx;
use s3_office::Format;

#[test]
fn rich_workbook_yields_sheets_values_dates_merged_cells_and_long_text() {
    let bytes = common::fixture("xlsx_rich.xlsx");
    let report = xlsx::extract(&bytes).expect("xlsx_rich.xlsx must parse");
    println!(
        "xlsx_rich: sheets={:?} rows={} cells={} formulas={} formula_values={} chars={}",
        report.sheet_names,
        report.row_count,
        report.cell_count,
        report.formula_count,
        report.formula_value_count,
        report.text.chars().count()
    );

    assert_eq!(
        report.sheet_names,
        ["销售数据", "人员名单", "备注说明"],
        "Chinese sheet names must survive"
    );
    assert_eq!(report.sheets.len(), 3);
    assert_eq!(report.row_count, 15);
    assert_eq!(report.cell_count, 47);
    assert!(report.text.contains("# Sheet: 销售数据"));
    assert!(report.text.contains("# Sheet: 人员名单"));
    assert!(report.text.contains("# Sheet: 备注说明"));

    // --- 销售数据: merged title, header row, numbers, dates, formulas, blank row
    let sales = report.sheet("销售数据").expect("sheet 销售数据");
    assert_eq!(sales.rows.len(), 8);
    assert_eq!(sales.non_empty_rows, 7);
    assert_eq!(sales.empty_rows, 1);
    // Merged A1:E1 keeps the value in the top-left cell only.
    assert_eq!(sales.cell(0, 0), Some("二零二六年第一季度销售额统计表"));
    assert_eq!(sales.cell(0, 1), Some(""));
    // Header row.
    assert_eq!(
        [
            sales.cell(1, 0),
            sales.cell(1, 1),
            sales.cell(1, 2),
            sales.cell(1, 3),
            sales.cell(1, 4),
        ],
        [
            Some("产品名称"),
            Some("单价"),
            Some("数量"),
            Some("金额"),
            Some("上架日期")
        ]
    );
    // Numbers keep their Excel display form (299, not 299.0).
    assert_eq!(sales.cell(2, 0), Some("无线键盘"));
    assert_eq!(sales.cell(2, 1), Some("299"));
    assert_eq!(sales.cell(2, 2), Some("12"));
    // The formula column has no cached value in this fixture.
    assert_eq!(sales.cell(2, 3), Some(""));
    assert_eq!(sales.cell(3, 3), Some(""));
    // Dates become ISO dates using the cell's number format.
    assert_eq!(sales.cell(2, 4), Some("2026-01-15"));
    assert_eq!(sales.cell(3, 4), Some("2026-01-20"));
    assert_eq!(sales.cell(4, 4), Some("2026-02-03"));
    assert_eq!(sales.date_cells, 3);
    // Row 6 (index 5) is the deliberately blank row.
    assert!(sales.rows[5].iter().all(String::is_empty));
    // The 33-character remark cell.
    assert_eq!(
        sales.cell(6, 1),
        Some("该产品在华东区域销量领先，需在四月中旬前完成补货并同步更新报价单。")
    );
    assert_eq!(sales.cell(7, 4), Some("合计"));
    // Four formula cells, none with a cached value.
    assert_eq!(sales.formula_count, 4);
    assert_eq!(sales.formula_without_value, 4);

    // --- 人员名单: five data rows with dates in the third column.
    let people = report.sheet("人员名单").expect("sheet 人员名单");
    assert_eq!(people.rows.len(), 6);
    assert_eq!(people.cell(0, 0), Some("姓名"));
    assert_eq!(people.cell(1, 0), Some("张伟"));
    assert_eq!(people.cell(1, 1), Some("研发中心"));
    assert_eq!(people.cell(1, 2), Some("2023-05-08"));
    assert_eq!(people.cell(1, 3), Some("高级工程师"));
    assert_eq!(people.cell(5, 0), Some("刘洋"));
    assert_eq!(people.date_cells, 5);

    // --- 备注说明: two long Chinese cells, the first one merged across A1:D1.
    let notes = report.sheet("备注说明").expect("sheet 备注说明");
    let long = notes.cell(0, 0).expect("merged A1 text");
    assert!(long.starts_with("本季度共完成解析链路重构"));
    assert!(long.ends_with("需要在下一里程碑继续跟进并补充回归样张。"));
    assert_eq!(long.chars().count(), 141);
    assert!(
        long.chars().count() > 100,
        "the long-text cell must stay intact"
    );
    let second = notes.cell(2, 0).expect("A3 text");
    assert!(second.starts_with("备注：以上金额均为含税价"));
    assert_eq!(second.chars().count(), 55);
    assert_eq!(notes.cell(1, 0), Some(""));

    // Warn, do not hide: formulas without a cache and merged regions are gaps.
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("no cached value")));
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("merged regions are flattened")));
}

#[test]
fn minimal_workbook_is_read_and_not_empty() {
    let bytes = common::fixture("xlsx_minimal.xlsx");
    let report = xlsx::extract(&bytes).expect("xlsx_minimal.xlsx must parse");

    assert_eq!(report.sheet_names, ["单页"]);
    assert_eq!(report.row_count, 1);
    assert_eq!(report.cell_count, 1);
    assert_eq!(report.formula_count, 0);
    let sheet = report.sheet("单页").expect("sheet 单页");
    assert_eq!(sheet.rows.len(), 1);
    assert_eq!(sheet.cell(0, 0), Some("唯一单元格"));
    assert_eq!(report.text, "# Sheet: 单页\n唯一单元格");
}

#[test]
fn truncated_workbook_returns_an_error_instead_of_panicking() {
    let bytes = common::fixture("xlsx_broken.xlsx");
    let error = common::expect_broken("xlsx_broken.xlsx", || xlsx::extract(&bytes));
    common::assert_container_error("xlsx_broken.xlsx", &error, Format::Xlsx);
    println!("xlsx_broken error: {error}");
}

#[test]
fn a_zip_that_is_not_a_workbook_is_rejected() {
    // A DOCX is a valid zip but not a workbook; the reader must not guess.
    let bytes = common::fixture("docx_minimal.docx");
    let error = common::expect_broken("docx as xlsx", || xlsx::extract(&bytes));
    assert_eq!(error.code(), "invalid_package");
}
