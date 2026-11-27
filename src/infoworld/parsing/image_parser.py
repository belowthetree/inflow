"""Image OCR parser: turn user-captured images into searchable text.

The parser is intentionally thin: capability matching, byte limits and output
limits live in the registry; OCR mechanics live behind :class:`OcrEngine`.
When no engine is configured the job fails with ``image_ocr_unavailable`` and a
clear installation hint, while the original image remains untouched.
"""

from __future__ import annotations

from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserDependencyError
from .limits import clamp_text
from .ocr import OcrEngine, OcrUnavailableError, default_ocr_engine

_IMAGE_EXTENSIONS = frozenset(
    {
        ".png",
        ".jpg",
        ".jpeg",
        ".webp",
        ".bmp",
        ".gif",
        ".tif",
        ".tiff",
    }
)


class ImageOcrParser(ParserPlugin):
    """Extract text from an image using the configured OCR engine."""

    id = "builtin.image_ocr"
    version = "1"
    capabilities = ParserCapabilities(
        mime_prefixes=("image/",),
        extensions=_IMAGE_EXTENSIONS,
        priority=20,
    )

    def __init__(self, engine: OcrEngine | None = None) -> None:
        self._engine = engine or default_ocr_engine()

    def parse(self, parser_input: ParserInput) -> ParserResult:
        if not self._engine.available():
            hint = getattr(
                self._engine,
                "install_hint",
                "install Tesseract and set INFOWORLD_TESSERACT",
            )
            raise ParserDependencyError(
                "image OCR needs an available OCR engine",
                code="image_ocr_unavailable",
                details={
                    "engine": self._engine.name,
                    "hint": hint,
                },
            )
        try:
            text = self._engine.recognize(parser_input.data)
        except OcrUnavailableError as exc:
            raise ParserDependencyError(
                exc.message,
                code="image_ocr_unavailable",
                details=exc.details,
            ) from exc
        canonical, warnings = clamp_text(
            text,
            (
                f"text extracted by {self._engine.name} OCR",
                "OCR may misrecognise characters; the original image is retained",
            ),
        )
        metadata: dict[str, Any] = {
            "ocr": True,
            "ocr_engine": self._engine.name,
            "mime_type": parser_input.mime_type,
            "size_bytes": parser_input.size_bytes,
        }
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            metadata=metadata,
            warnings=warnings,
            source_locator=parser_input.source_locator,
        )
