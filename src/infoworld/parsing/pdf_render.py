"""Optional rasterisation of PDF pages for OCR.

Text-layer PDFs never touch this module.  Scanned PDFs need pixels before OCR
can run, so the renderer is a separate, replaceable adapter.  The built-in
implementation uses ``pypdfium2`` (PDFium) and reports availability instead of
importing it eagerly.
"""

from __future__ import annotations

import io
from dataclasses import dataclass

from .errors import ParserDependencyError, ParserExecutionError

__all__ = [
    "PdfiumRenderer",
    "PdfRenderer",
    "default_pdf_renderer",
]

DEFAULT_DPI = 150


class PdfRenderer:
    """Render selected PDF pages to compressed image bytes."""

    name = "none"

    def available(self) -> bool:
        return False

    def render(
        self, data: bytes, *, max_pages: int, dpi: int = DEFAULT_DPI
    ) -> list[bytes]:
        raise ParserDependencyError(
            "PDF page rendering is not available",
            code="pdf_renderer_unavailable",
            details={"renderer": self.name},
        )


@dataclass(frozen=True, slots=True)
class PdfiumRenderer(PdfRenderer):
    name: str = "pypdfium2"

    def available(self) -> bool:
        import importlib.util

        return (
            importlib.util.find_spec("pypdfium2") is not None
            and importlib.util.find_spec("PIL") is not None
        )

    def render(
        self, data: bytes, *, max_pages: int, dpi: int = DEFAULT_DPI
    ) -> list[bytes]:
        if max_pages < 1:
            return []
        try:
            import pypdfium2 as pdfium
        except ImportError as exc:
            raise ParserDependencyError(
                "scanned PDF OCR requires the pypdfium2 package",
                code="pdf_renderer_unavailable",
                details={"renderer": self.name},
            ) from exc

        images: list[bytes] = []
        document = None
        try:
            document = pdfium.PdfDocument(io.BytesIO(data))
            page_count = min(len(document), max_pages)
            scale = max(1.0, dpi / 72.0)
            for index in range(page_count):
                page = document[index]
                try:
                    bitmap = page.render(scale=scale)
                    try:
                        image = bitmap.to_pil().convert("L")
                        buffer = io.BytesIO()
                        image.save(buffer, format="JPEG", quality=80)
                        images.append(buffer.getvalue())
                        image.close()
                    finally:
                        bitmap.close()
                finally:
                    page.close()
        except ParserDependencyError:
            raise
        except Exception as exc:  # noqa: BLE001 - PDFium boundary
            raise ParserExecutionError(
                "PDF pages could not be rendered for OCR",
                code="pdf_render_failed",
                details={"exception_type": type(exc).__name__},
            ) from exc
        finally:
            if document is not None:
                document.close()
        return images


def default_pdf_renderer() -> PdfRenderer:
    return PdfiumRenderer()
