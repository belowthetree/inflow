"""XLSX parsing to tab-separated, searchable text.

Workbooks are opened read-only with cached values (``data_only=True``) so
formulas are never evaluated by this process.  Sheet count, row count, column
count, and per-cell text length are bounded; the original workbook is always
retained by the capture layer.
"""

from __future__ import annotations

import io
from datetime import date, datetime, time
from typing import Any

from .archive import ensure_zip_budget
from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError, ParserInputError
from .limits import clamp_text

MAX_SHEETS = 50
MAX_ROWS_PER_SHEET = 5000
MAX_COLUMNS = 100
MAX_CELL_CHARS = 2000


def _cell_text(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, datetime):
        return value.isoformat(sep=" ", timespec="seconds")
    if isinstance(value, (date, time)):
        return value.isoformat()
    text = str(value).strip()
    return text[:MAX_CELL_CHARS]


class XlsxParser(ParserPlugin):
    """Extract sheet names, rows, and cached cell values."""

    id = "builtin.xlsx"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset(
            {
                "application/vnd.openxmlformats-officedocument"
                ".spreadsheetml.sheet",
                "application/vnd.ms-excel.sheet.macroenabled.12",
            }
        ),
        extensions=frozenset({".xlsx", ".xlsm"}),
        priority=30,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        try:
            from openpyxl import load_workbook
        except ImportError as exc:  # pragma: no cover - installed dependency
            raise ParserDependencyError(
                "XLSX parsing requires the openpyxl package",
                details={"parser_id": self.id},
            ) from exc

        ensure_zip_budget(parser_input.data, format_name="XLSX")
        try:
            workbook = load_workbook(
                io.BytesIO(parser_input.data),
                read_only=True,
                data_only=True,
            )
        except Exception as exc:  # noqa: BLE001 - openpyxl boundary
            raise ParserInputError(
                "XLSX cannot be parsed",
                code="invalid_xlsx",
                details={"exception_type": type(exc).__name__},
            ) from exc

        parts: list[str] = []
        sheets_read = 0
        total_rows = 0
        truncated_sheets = 0
        sheet_names: list[str] = []
        total_sheets = 0
        try:
            worksheets = workbook.worksheets
            total_sheets = len(worksheets)
            if not worksheets:
                raise ParserInputError(
                    "workbook contains no worksheets",
                    code="xlsx_no_text",
                )
            for sheet in worksheets[:MAX_SHEETS]:
                sheets_read += 1
                sheet_names.append(sheet.title)
                rows: list[str] = []
                for index, row in enumerate(sheet.iter_rows(values_only=True)):
                    if index >= MAX_ROWS_PER_SHEET:
                        truncated_sheets += 1
                        break
                    values = [_cell_text(value) for value in row[:MAX_COLUMNS]]
                    line = "\t".join(value for value in values if value)
                    if line.strip():
                        rows.append(line)
                if rows:
                    parts.append(f"# Sheet: {sheet.title}")
                    parts.extend(rows)
                    total_rows += len(rows)
        finally:
            workbook.close()

        canonical = "\n".join(parts)
        if not canonical.strip():
            raise ParserInputError(
                "workbook contains no readable cell values",
                code="xlsx_no_text",
            )

        warnings: list[str] = []
        if total_sheets > MAX_SHEETS:
            warnings.append(
                f"only the first {MAX_SHEETS} of {total_sheets} worksheets were read"
            )
        if truncated_sheets:
            warnings.append(
                f"{truncated_sheets} worksheet(s) were truncated at "
                f"{MAX_ROWS_PER_SHEET} rows"
            )
        canonical, warnings_tuple = clamp_text(canonical, tuple(warnings))

        metadata: dict[str, Any] = {
            "size_bytes": parser_input.size_bytes,
            "sheet_count": total_sheets,
            "sheets_read": sheets_read,
            "sheets": sheet_names,
            "row_count": total_rows,
        }
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            metadata=metadata,
            warnings=warnings_tuple,
            source_locator=parser_input.source_locator,
        )
