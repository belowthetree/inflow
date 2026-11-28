//! XLSX extraction on top of `calamine` 0.38.0.
//!
//! Calamine reads cached cell values, so a formula cell is only visible when
//! the producing application wrote a cached result (Excel does, openpyxl does
//! not). Formula *text* is available through a second pass over
//! `worksheet_formula`, and this report keeps both numbers so the difference is
//! measurable rather than invisible.

use std::io::Cursor;

use calamine::{open_workbook_auto_from_rs, Data, DataType, Range, Reader};

use crate::{ExtractError, Format};

/// The per-sheet view the report keeps so tests can address cells by index.
#[derive(Debug, Default, Clone)]
pub struct SheetReport {
    pub name: String,
    /// Formatted cell text, `row -> column`, empty strings for empty cells.
    pub rows: Vec<Vec<String>>,
    /// Rows that carry at least one non-empty cell.
    pub non_empty_rows: usize,
    /// Rows that are entirely empty (the fixture includes one on purpose).
    pub empty_rows: usize,
    /// Non-empty cells.
    pub cell_count: usize,
    /// Cells calamine typed as a date/time value.
    pub date_cells: usize,
    /// Formula cells found by `worksheet_formula`.
    pub formula_count: usize,
    /// Formula cells that produced no cached value and therefore read as empty.
    pub formula_without_value: usize,
}

impl SheetReport {
    /// Cell text at `row`/`column`, or `None` when outside the used range.
    #[must_use]
    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(row)?.get(column).map(String::as_str)
    }
}

/// Everything the XLSX reader recovered from one workbook.
#[derive(Debug, Default)]
pub struct XlsxReport {
    /// Canonical searchable text, one block per non-empty sheet.
    pub text: String,
    pub sheet_names: Vec<String>,
    pub sheets: Vec<SheetReport>,
    /// Non-empty rows summed over all sheets.
    pub row_count: usize,
    /// Non-empty cells summed over all sheets.
    pub cell_count: usize,
    /// Formula cells detected via `worksheet_formula`.
    pub formula_count: usize,
    /// Formula cells that also exposed a cached value.
    pub formula_value_count: usize,
    pub warnings: Vec<String>,
}

impl XlsxReport {
    /// The report for one sheet, by name.
    #[must_use]
    pub fn sheet(&self, name: &str) -> Option<&SheetReport> {
        self.sheets.iter().find(|sheet| sheet.name == name)
    }
}

/// Reads a workbook from memory.
///
/// # Errors
///
/// Returns [`ExtractError::Container`] when the bytes are not a readable
/// workbook (truncated files land here) and [`ExtractError::Empty`] when no
/// worksheet holds a value.
pub fn extract(bytes: &[u8]) -> Result<XlsxReport, ExtractError> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|err| ExtractError::container(Format::Xlsx, err.to_string()))?;

    let sheet_names = workbook.sheet_names();
    if sheet_names.is_empty() {
        return Err(ExtractError::empty(
            Format::Xlsx,
            "workbook has no worksheet",
        ));
    }

    let mut report = XlsxReport {
        sheet_names: sheet_names.clone(),
        ..XlsxReport::default()
    };
    let mut parts: Vec<String> = Vec::new();

    for name in &sheet_names {
        let range = workbook
            .worksheet_range(name)
            .map_err(|err| ExtractError::malformed(Format::Xlsx, name.clone(), err.to_string()))?;
        let formulas = workbook
            .worksheet_formula(name)
            .unwrap_or_else(|_| Range::new((0, 0), (0, 0)));

        let mut sheet = SheetReport {
            name: name.clone(),
            ..SheetReport::default()
        };

        for row in range.rows() {
            let mut cells = Vec::with_capacity(row.len());
            let mut empty = true;
            for value in row {
                let text = cell_text(value);
                if !text.is_empty() {
                    empty = false;
                    sheet.cell_count += 1;
                }
                if value.is_datetime() {
                    sheet.date_cells += 1;
                }
                cells.push(text);
            }
            if empty {
                sheet.empty_rows += 1;
            } else {
                sheet.non_empty_rows += 1;
            }
            sheet.rows.push(cells);
        }

        // `Range::get` indexes relative to the range origin, while the formula
        // range has its own origin; both are rebased onto A1 coordinates here.
        let data_start = range.start().unwrap_or((0, 0));
        let formula_start = formulas.start().unwrap_or((0, 0));
        for (row_index, row) in formulas.rows().enumerate() {
            for (column_index, formula) in row.iter().enumerate() {
                if formula.trim().is_empty() {
                    continue;
                }
                sheet.formula_count += 1;
                let row = formula_start.0 as usize + row_index;
                let column = formula_start.1 as usize + column_index;
                let cached = row >= data_start.0 as usize
                    && column >= data_start.1 as usize
                    && range
                        .get((row - data_start.0 as usize, column - data_start.1 as usize))
                        .is_some_and(|value| !value.is_empty());
                if !cached {
                    sheet.formula_without_value += 1;
                }
            }
        }

        if sheet.formula_without_value > 0 {
            report.warnings.push(format!(
                "sheet {:?}: {} formula cell(s) carry no cached value and read as empty; \
                 their text is only available through worksheet_formula",
                sheet.name, sheet.formula_without_value
            ));
        }
        if sheet.cell_count == 0 {
            report
                .warnings
                .push(format!("sheet {:?}: no values", sheet.name));
        }

        if sheet.non_empty_rows > 0 {
            parts.push(format!("# Sheet: {}", sheet.name));
            for row in &sheet.rows {
                let line = join_cells(row);
                if !line.is_empty() {
                    parts.push(line);
                }
            }
        }

        report.row_count += sheet.non_empty_rows;
        report.cell_count += sheet.cell_count;
        report.formula_count += sheet.formula_count;
        report.formula_value_count += sheet.formula_count - sheet.formula_without_value;
        report.sheets.push(sheet);
    }

    if report.cell_count == 0 {
        return Err(ExtractError::empty(
            Format::Xlsx,
            "no worksheet cell carried a cached value",
        ));
    }

    report.text = parts.join("\n");
    report.warnings.push(
        "merged regions are flattened: only the top-left cell keeps the value, the covered cells \
         read as empty"
            .to_owned(),
    );
    Ok(report)
}

/// Calamine has no `Data::as_string` in 0.38, so the formatting is explicit.
fn cell_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.trim().to_owned(),
        Data::Int(number) => number.to_string(),
        Data::Float(number) => format_number(*number),
        Data::Bool(flag) => if *flag { "TRUE" } else { "FALSE" }.to_owned(),
        Data::DateTime(stamp) => {
            let (year, month, day, hour, minute, second, milli) = stamp.to_ymd_hms_milli();
            if hour == 0 && minute == 0 && second == 0 && milli == 0 {
                format!("{year:04}-{month:02}-{day:02}")
            } else {
                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
            }
        }
        Data::DateTimeIso(text) | Data::DurationIso(text) => text.trim().to_owned(),
        Data::Error(error) => format!("#ERROR({error:?})"),
    }
}

/// Excel shows `299`, not `299.0`; keep the searchable text close to the UI.
fn format_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}

fn join_cells(cells: &[String]) -> String {
    cells
        .iter()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>()
        .join("\t")
}
