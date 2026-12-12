//! XLSX parsing with `calamine`.
//!
//! Workbooks are opened read-only and only cached cell values are read, so the
//! parser never calculates a formula. Sheet count, row count, column count and
//! per-cell text length are bounded by [`inflow_domain::limits`]; every truncation
//! and every merged region is reported as an explicit warning instead of being
//! silently dropped.
//!
//! The output mirrors the legacy `openpyxl` parser: one `# Sheet: <name>`
//! marker followed by non-empty rows with tab-separated non-empty values.
//! Macros are never executed and external links are never followed.

use std::io::Cursor;

use calamine::{Data, ExcelDateTime, Reader, Xlsx};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::archive::ensure_zip_budget;
use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::clamp_text;

/// Stable parser id of the XLSX plugin.
pub const XLSX_PARSER_ID: &str = "builtin.xlsx";
/// Stable parser version of the XLSX plugin.
pub const XLSX_PARSER_VERSION: &str = "1";

const XLSX_MIME_TYPES: [&str; 2] = [
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-excel.sheet.macroenabled.12",
];
const XLSX_EXTENSIONS: [&str; 2] = [".xlsx", ".xlsm"];
const XLSX_PRIORITY: i32 = 30;

/// Spreadsheet parser (`builtin.xlsx`).
#[derive(Debug, Clone)]
pub struct XlsxParser {
    capabilities: ParserCapabilities,
}

impl XlsxParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` only if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(XLSX_PRIORITY)
                .with_mime_types(XLSX_MIME_TYPES)?
                .with_extensions(XLSX_EXTENSIONS)?,
        })
    }
}

impl Parser for XlsxParser {
    fn id(&self) -> &str {
        XLSX_PARSER_ID
    }

    fn version(&self) -> &str {
        XLSX_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        // The unified ZIP budget runs before calamine opens the workbook.
        ensure_zip_budget(input.data())?;

        let mut workbook = Xlsx::new(Cursor::new(input.data())).map_err(|_| {
            IwError::new(ErrorCode::InvalidXlsx, "XLSX cannot be parsed")
                .with_detail("reason", "the spreadsheetml package could not be read")
        })?;

        let sheet_names = workbook.sheet_names();
        if sheet_names.is_empty() {
            return Err(no_text("workbook contains no worksheets"));
        }
        let total_sheets = sheet_names.len();
        let sheets_to_read = total_sheets.min(limits::MAX_SHEETS);

        let mut parts: Vec<String> = Vec::new();
        let mut sheets_read = 0_usize;
        let mut sheets_read_names: Vec<String> = Vec::new();
        let mut total_rows = 0_usize;
        let mut truncated_sheets = 0_usize;
        let mut truncated_column_rows = 0_usize;
        let mut stats = CellStats::default();
        let mut merged_regions = 0_usize;
        let mut warnings: Vec<String> = Vec::new();

        for name in sheet_names.iter().take(sheets_to_read) {
            sheets_read += 1;
            sheets_read_names.push(name.clone());

            let range = workbook.worksheet_range(name).map_err(|_| {
                IwError::new(ErrorCode::InvalidXlsx, "XLSX worksheet cannot be read")
                    .with_detail("reason", "a worksheet part could not be decoded")
            })?;

            match workbook.merge_cells_by_sheet_name(name) {
                Ok(regions) => merged_regions += regions.len(),
                Err(_) => warnings.push(format!(
                    "merged regions of sheet {name:?} could not be read"
                )),
            }

            let mut rows: Vec<String> = Vec::new();
            for (row_index, row) in range.rows().enumerate() {
                if row_index >= limits::MAX_ROWS_PER_SHEET {
                    truncated_sheets += 1;
                    break;
                }
                if row.len() > limits::MAX_COLUMNS {
                    truncated_column_rows += 1;
                }
                let values = row
                    .iter()
                    .take(limits::MAX_COLUMNS)
                    .map(|value| cell_text(value, &mut stats))
                    .collect::<Vec<_>>();
                let line = values
                    .into_iter()
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join("\t");
                if !line.trim().is_empty() {
                    rows.push(line);
                }
            }

            if !rows.is_empty() {
                parts.push(format!("# Sheet: {name}"));
                total_rows += rows.len();
                parts.extend(rows);
            }
        }

        if parts.is_empty() {
            return Err(no_text("workbook contains no readable cell values"));
        }

        if total_sheets > limits::MAX_SHEETS {
            warnings.push(format!(
                "only the first {} of {total_sheets} worksheets were read",
                limits::MAX_SHEETS
            ));
        }
        if truncated_sheets > 0 {
            warnings.push(format!(
                "{truncated_sheets} worksheet(s) were truncated at {} rows",
                limits::MAX_ROWS_PER_SHEET
            ));
        }
        if truncated_column_rows > 0 {
            warnings.push(format!(
                "{truncated_column_rows} row(s) were truncated at {} columns",
                limits::MAX_COLUMNS
            ));
        }
        if stats.truncated_cells > 0 {
            warnings.push(format!(
                "{} cell(s) were truncated at {} characters",
                stats.truncated_cells,
                limits::MAX_CELL_CHARS
            ));
        }
        if stats.duration_cells > 0 {
            warnings.push(format!(
                "{} duration cell(s) were rendered as Excel serial numbers",
                stats.duration_cells
            ));
        }
        if merged_regions > 0 {
            warnings.push(format!(
                "{merged_regions} merged region(s) keep only the top-left value; covered cells read as empty"
            ));
        }

        let canonical = parts.join("\n");
        let (canonical, warnings) = clamp_text(&canonical, warnings);

        let mut metadata = JsonMap::new();
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("sheet_count".to_owned(), Value::from(total_sheets));
        metadata.insert("sheets_read".to_owned(), Value::from(sheets_read));
        metadata.insert("sheets".to_owned(), Value::from(sheets_read_names));
        metadata.insert("row_count".to_owned(), Value::from(total_rows));
        metadata.insert(
            "merged_region_count".to_owned(),
            Value::from(merged_regions),
        );

        Ok(
            ParsedDocument::new(canonical, XLSX_PARSER_ID, XLSX_PARSER_VERSION)?
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_source_locator(input.source_locator()),
        )
    }
}

/// Counters that would otherwise be threaded through every cell call.
#[derive(Debug, Default)]
struct CellStats {
    truncated_cells: usize,
    duration_cells: usize,
}

fn no_text(message: &str) -> IwError {
    IwError::new(ErrorCode::XlsxNoText, message)
}

/// Format one cached cell value as the legacy parser did.
fn cell_text(value: &Data, stats: &mut CellStats) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => clamp_cell(text, stats),
        Data::Int(number) => number.to_string(),
        Data::Float(number) => format_number(*number),
        Data::Bool(flag) => {
            if *flag {
                "TRUE".to_owned()
            } else {
                "FALSE".to_owned()
            }
        }
        Data::DateTime(stamp) => {
            if stamp.is_duration() {
                stats.duration_cells += 1;
                format_number(stamp.as_f64())
            } else {
                format_datetime(stamp)
            }
        }
        Data::DateTimeIso(text) | Data::DurationIso(text) => clamp_cell(text, stats),
        Data::Error(error) => error.to_string(),
    }
}

fn clamp_cell(text: &str, stats: &mut CellStats) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limits::MAX_CELL_CHARS {
        return trimmed.to_owned();
    }
    stats.truncated_cells += 1;
    trimmed.chars().take(limits::MAX_CELL_CHARS).collect()
}

/// Excel shows `299`, not `299.0`; keep the searchable text close to the UI.
///
/// Calamine types every numeric cell as `Float`, while openpyxl narrows integer
/// values to `int`; this formatting recovers the legacy `str(299)` output.
fn format_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}

/// Format an Excel date/time the way the legacy `datetime.isoformat` call did.
fn format_datetime(stamp: &ExcelDateTime) -> String {
    let (year, month, day, hour, minute, second, _milli) = stamp.to_ymd_hms_milli();
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";

    #[test]
    fn parser_has_the_frozen_identity_and_capabilities() {
        let parser = XlsxParser::try_new().expect("static parser");
        assert_eq!(parser.id(), "builtin.xlsx");
        assert_eq!(parser.version(), "1");
        assert_eq!(parser.capabilities().priority(), 30);
        for name in ["sample.xlsx", "macro.XLSM"] {
            let input = ParseInput::new(ITEM, Vec::new(), "application/octet-stream", name)
                .expect("valid input");
            assert!(parser.capabilities().matches(&input), "{name}");
        }
    }

    #[test]
    fn numbers_and_datetimes_match_the_legacy_text() {
        assert_eq!(format_number(299.0), "299");
        assert_eq!(format_number(-3.5), "-3.5");
        let stamp = ExcelDateTime::new(46037.0, calamine::ExcelDateTimeType::DateTime, false);
        assert_eq!(format_datetime(&stamp), "2026-01-15 00:00:00");
    }
}
