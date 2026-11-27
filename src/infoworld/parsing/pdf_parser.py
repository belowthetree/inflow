"""PDF text extraction with optional OCR for scanned pages.

The embedded text layer is always preferred.  When a PDF has no text layer the
parser can rasterise up to a bounded number of pages and run the configured OCR
engine; this is what makes scanned PDFs searchable.  If OCR is not installed the
job fails with actionable ``pdf_no_text`` details instead of producing an empty
document.  Original PDF bytes are never modified.
"""

from __future__ import annotations

import io
from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError, ParserInputError
from .limits import clamp_text
from .ocr import OcrEngine, OcrNoTextError, default_ocr_engine
from .pdf_render import PdfRenderer, default_pdf_renderer

MAX_PDF_PAGES = 500
MAX_OCR_PAGES = 20
_TITLE_MAX_CHARS = 500


class PdfParser(ParserPlugin):
    """Extract the text layer of a PDF, falling back to OCR for scans."""

    id = "builtin.pdf"
    version = "2"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"application/pdf"}),
        extensions=frozenset({".pdf"}),
        priority=30,
    )

    def __init__(
        self,
        *,
        ocr_engine: OcrEngine | None = None,
        renderer: PdfRenderer | None = None,
        max_ocr_pages: int = MAX_OCR_PAGES,
    ) -> None:
        self._ocr = ocr_engine or default_ocr_engine()
        self._renderer = renderer or default_pdf_renderer()
        self._max_ocr_pages = max(1, int(max_ocr_pages))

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

        ocr_pages = 0
        if not page_texts:
            ocr_text, ocr_pages = self._ocr_scan(parser_input.data, total_pages)
            page_texts = [ocr_text]
            warnings.append(
                f"{ocr_pages} scanned page(s) were processed with "
                f"{self._ocr.name} OCR; verify important details against the original"
            )
            empty_pages = 0
        elif empty_pages:
            warnings.append(f"{empty_pages} page(s) contained no extractable text")

        canonical, warnings_tuple = clamp_text(
            "\n\n".join(page_texts), tuple(warnings)
        )
        metadata: dict[str, Any] = {
            "page_count": total_pages,
            "pages_extracted": ocr_pages if ocr_pages else len(page_texts),
            "size_bytes": parser_input.size_bytes,
        }
        if ocr_pages:
            metadata.update(
                {
                    "ocr": True,
                    "ocr_engine": self._ocr.name,
                    "pages_ocr": ocr_pages,
                }
            )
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

    def _ocr_scan(self, data: bytes, total_pages: int) -> tuple[str, int]:
        if not self._ocr.available():
            hint = getattr(
                self._ocr,
                "install_hint",
                "install Tesseract and set INFOWORLD_TESSERACT, "
                "or add a Windows OCR language pack",
            )
            raise ParserInputError(
                "PDF has no text layer and no OCR engine is available",
                code="pdf_no_text",
                details={
                    "ocr_available": False,
                    "reason": "no_ocr_engine",
                    "hint": hint,
                },
            )
        if not self._renderer.available():
            raise ParserInputError(
                "PDF has no text layer and the PDF renderer is unavailable; "
                "install pypdfium2 to OCR scanned pages",
                code="pdf_no_text",
                details={
                    "ocr_available": True,
                    "reason": "no_pdf_renderer",
                    "hint": "pip install 'pypdfium2>=4,<6'",
                },
            )

        pages = min(total_pages, self._max_ocr_pages)
        images = self._renderer.render(data, max_pages=pages)
        if not images:
            raise ParserInputError(
                "PDF pages could not be rendered for OCR",
                code="pdf_no_text",
                details={"ocr_available": True, "reason": "no_rendered_pages"},
            )
        texts: list[str] = []
        for image in images:
            try:
                text = self._ocr.recognize(image)
            except OcrNoTextError:
                continue
            if text.strip():
                texts.append(text.strip())
        if not texts:
            raise ParserInputError(
                "OCR found no readable text in the scanned PDF",
                code="pdf_no_text",
                details={
                    "ocr_available": True,
                    "reason": "ocr_no_text",
                    "pages_ocr": len(images),
                },
            )
        return "\n\n".join(texts), len(images)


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
