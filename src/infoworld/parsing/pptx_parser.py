"""PPTX parsing to slide-oriented canonical text.

Text frames, table cells, and speaker notes are extracted.  Images and charts
are counted and reported as warnings because OCR/vision is a later adapter; the
original presentation is always retained by the capture layer.  Macros are
never executed.
"""

from __future__ import annotations

import io
from typing import Any

from .archive import ensure_zip_budget
from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError, ParserInputError
from .limits import clamp_text

MAX_SLIDES = 300
MAX_TABLE_ROWS = 500


class PptxParser(ParserPlugin):
    """Extract text frames, tables, and notes from a presentation."""

    id = "builtin.pptx"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset(
            {
                "application/vnd.openxmlformats-officedocument"
                ".presentationml.presentation",
                "application/vnd.ms-powerpoint.presentation.macroenabled.12",
            }
        ),
        extensions=frozenset({".pptx", ".pptm"}),
        priority=30,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        try:
            from pptx import Presentation
        except ImportError as exc:  # pragma: no cover - installed dependency
            raise ParserDependencyError(
                "PPTX parsing requires the python-pptx package",
                details={"parser_id": self.id},
            ) from exc

        ensure_zip_budget(parser_input.data, format_name="PPTX")
        try:
            presentation = Presentation(io.BytesIO(parser_input.data))
        except Exception as exc:  # noqa: BLE001 - python-pptx boundary
            raise ParserInputError(
                "PPTX cannot be parsed",
                code="invalid_pptx",
                details={"exception_type": type(exc).__name__},
            ) from exc

        slides = list(presentation.slides)
        slides_to_read = min(len(slides), MAX_SLIDES)
        parts: list[str] = []
        titles: list[str] = []
        image_count = 0
        chart_count = 0
        table_count = 0
        for index in range(slides_to_read):
            slide = slides[index]
            slide_lines: list[str] = []
            for shape in slide.shapes:
                if getattr(shape, "has_text_frame", False):
                    text = shape.text_frame.text.strip()
                    if text:
                        slide_lines.extend(
                            line.strip()
                            for line in text.splitlines()
                            if line.strip()
                        )
                if getattr(shape, "has_table", False):
                    table_count += 1
                    for row_index, row in enumerate(shape.table.rows):
                        if row_index >= MAX_TABLE_ROWS:
                            break
                        cells = [
                            " ".join(cell.text.split()).strip()
                            for cell in row.cells
                        ]
                        line = " | ".join(cell for cell in cells if cell)
                        if line:
                            slide_lines.append(line)
                if getattr(shape, "shape_type", None) == 13:  # PICTURE
                    image_count += 1
                if getattr(shape, "has_chart", False):
                    chart_count += 1
            notes = _slide_notes(slide)
            if notes:
                slide_lines.append("Notes:")
                slide_lines.extend(notes)
            if slide_lines:
                parts.append(f"# Slide {index + 1}")
                parts.extend(slide_lines)
            title = _slide_title(slide)
            if title:
                titles.append(title)

        canonical = "\n".join(parts)
        if not canonical.strip():
            raise ParserInputError(
                "presentation contains no readable text",
                code="pptx_no_text",
            )

        warnings: list[str] = []
        if len(slides) > MAX_SLIDES:
            warnings.append(
                f"only the first {MAX_SLIDES} of {len(slides)} slides were read"
            )
        if image_count:
            warnings.append(
                f"{image_count} image(s) were not OCR'd in this milestone"
            )
        if chart_count:
            warnings.append(
                f"{chart_count} chart(s) were not converted to data text"
            )
        canonical, warnings_tuple = clamp_text(canonical, tuple(warnings))

        metadata: dict[str, Any] = {
            "size_bytes": parser_input.size_bytes,
            "slide_count": len(slides),
            "slides_read": slides_to_read,
            "titles": titles[:20],
            "table_count": table_count,
            "image_count": image_count,
            "chart_count": chart_count,
        }
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            title=titles[0] if titles else None,
            metadata=metadata,
            warnings=warnings_tuple,
            source_locator=parser_input.source_locator,
        )


def _slide_title(slide: Any) -> str | None:
    try:
        title_shape = slide.shapes.title
        value = title_shape.text if title_shape is not None else None
    except Exception:  # noqa: BLE001 - optional metadata
        return None
    if not isinstance(value, str):
        return None
    cleaned = " ".join(value.split())
    return cleaned[:500] if cleaned else None


def _slide_notes(slide: Any) -> list[str]:
    try:
        if not getattr(slide, "has_notes_slide", False):
            return []
        text_frame = slide.notes_slide.notes_text_frame
        text = text_frame.text if text_frame is not None else ""
    except Exception:  # noqa: BLE001 - notes are optional
        return []
    if not isinstance(text, str):
        return []
    return [line.strip() for line in text.splitlines() if line.strip()]
