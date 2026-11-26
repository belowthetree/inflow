"""DOCX parsing to plain canonical text.

Paragraphs and tables are read in document order.  Images are recorded as a
warning only: OCR is a separate adapter, and the original file is always kept
by the capture layer.  Macros are never executed and external relationships are
not followed.
"""

from __future__ import annotations

import io
from typing import Any

from .archive import ensure_zip_budget
from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError, ParserInputError
from .limits import clamp_text

_TITLE_MAX_CHARS = 500


class DocxParser(ParserPlugin):
    """Extract paragraphs and table cells from a Word document."""

    id = "builtin.docx"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset(
            {
                "application/vnd.openxmlformats-officedocument"
                ".wordprocessingml.document"
            }
        ),
        extensions=frozenset({".docx"}),
        priority=30,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        try:
            import docx
            from docx.table import Table
            from docx.text.paragraph import Paragraph
        except ImportError as exc:  # pragma: no cover - installed dependency
            raise ParserDependencyError(
                "DOCX parsing requires the python-docx package",
                details={"parser_id": self.id},
            ) from exc

        ensure_zip_budget(parser_input.data, format_name="DOCX")
        try:
            document = docx.Document(io.BytesIO(parser_input.data))
        except Exception as exc:  # noqa: BLE001 - python-docx boundary
            raise ParserInputError(
                "DOCX cannot be parsed",
                code="invalid_docx",
                details={"exception_type": type(exc).__name__},
            ) from exc

        parts: list[str] = []
        paragraph_count = 0
        table_count = 0
        for child in document.element.body.iterchildren():
            tag = child.tag
            if not isinstance(tag, str):
                continue
            if tag.endswith("}p"):
                paragraph_count += 1
                text = Paragraph(child, document).text.strip()
                if text:
                    parts.append(text)
            elif tag.endswith("}tbl"):
                table_count += 1
                table = Table(child, document)
                for row in table.rows:
                    cells = [
                        " ".join(cell.text.split()).strip() for cell in row.cells
                    ]
                    line = " | ".join(cell for cell in cells if cell)
                    if line:
                        parts.append(line)

        canonical = "\n".join(parts)
        if not canonical.strip():
            raise ParserInputError(
                "DOCX contains no readable text",
                code="docx_no_text",
            )

        warnings: list[str] = []
        try:
            image_count = len(document.inline_shapes)
        except Exception:  # noqa: BLE001 - diagnostics only
            image_count = 0
        if image_count:
            warnings.append(
                f"{image_count} embedded image(s) were not OCR'd in this milestone"
            )
        canonical, warnings_tuple = clamp_text(canonical, tuple(warnings))

        metadata: dict[str, Any] = {
            "size_bytes": parser_input.size_bytes,
            "paragraph_count": paragraph_count,
            "table_count": table_count,
            "image_count": image_count,
        }
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            title=_document_title(document),
            metadata=metadata,
            warnings=warnings_tuple,
            source_locator=parser_input.source_locator,
        )


def _document_title(document: Any) -> str | None:
    try:
        value = document.core_properties.title
    except Exception:  # noqa: BLE001 - optional metadata
        return None
    if not isinstance(value, str):
        return None
    cleaned = " ".join(value.split())
    return cleaned[:_TITLE_MAX_CHARS] if cleaned else None
