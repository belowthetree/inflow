"""PDF text extraction with page and output limits.

Only embedded text is extracted.  Scanned pages have no text layer and are
reported honestly as an unsupported input (OCR is a later adapter); the
original PDF bytes are always retained by the capture layer.  No page is
rendered and no external process is started.
"""

from __future__ import annotations

import io
from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError, ParserInputError
from .limits import clamp_text

MAX_PDF_PAGES = 500
_TITLE_MAX_CHARS = 500


class PdfParser(ParserPlugin):
    """Extract the text layer of a PDF document."""

    id = "builtin.pdf"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"application/pdf"}),
        extensions=frozenset({".pdf"}),
        priority=30,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        try:
            from pypdf import PdfReader
        except ImportError as exc:  # pragma: no cover - installed dependency
            raise ParserDependencyError(
                "PDF parsing requires the pypdf package",
                details={"parser_id": self.id},
            ) from exc

        try:
            reader = PdfReader(io.BytesIO(parser_input.data), strict=False)
            if reader.is_encrypted and reader.decrypt("") == 0:
                raise ParserInputError(
                    "PDF is password protected",
                    code="pdf_encrypted",
                )
            total_pages = len(reader.pages)
        except ParserInputError:
            raise
        except Exception as exc:  # noqa: BLE001 - pypdf boundary
            raise ParserInputError(
                "PDF cannot be parsed",
                code="invalid_pdf",
                details={"exception_type": type(exc).__name__},
            ) from exc

        warnings: list[str] = []
        pages_to_read = total_pages
        if total_pages > MAX_PDF_PAGES:
            pages_to_read = MAX_PDF_PAGES
            warnings.append(
                f"only the first {MAX_PDF_PAGES} of {total_pages} pages were extracted"
            )

        page_texts: list[str] = []
        empty_pages = 0
        for index in range(pages_to_read):
            try:
                page_text = reader.pages[index].extract_text() or ""
            except Exception:  # noqa: BLE001 - one damaged page must not lose the rest
                empty_pages += 1
                continue
            cleaned = page_text.strip()
            if cleaned:
                page_texts.append(cleaned)
            else:
                empty_pages += 1

        if empty_pages:
            warnings.append(f"{empty_pages} page(s) contained no extractable text")
        if not page_texts:
            raise ParserInputError(
                "PDF has no extractable text layer; OCR is required for scans",
                code="pdf_no_text",
            )

        canonical, warnings_tuple = clamp_text(
            "\n\n".join(page_texts), tuple(warnings)
        )
        metadata: dict[str, Any] = {
            "page_count": total_pages,
            "pages_extracted": len(page_texts),
            "size_bytes": parser_input.size_bytes,
        }
        title = _pdf_title(reader)
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            title=title,
            metadata=metadata,
            warnings=warnings_tuple,
            source_locator=parser_input.source_locator,
        )


def _pdf_title(reader: Any) -> str | None:
    try:
        metadata = reader.metadata
        value = getattr(metadata, "title", None) if metadata is not None else None
    except Exception:  # noqa: BLE001 - metadata is optional
        return None
    if not isinstance(value, str):
        return None
    cleaned = " ".join(value.split())
    return cleaned[:_TITLE_MAX_CHARS] if cleaned else None
