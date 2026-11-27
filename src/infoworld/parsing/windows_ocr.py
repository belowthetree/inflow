"""Windows built-in OCR engine (Windows.Media.Ocr via WinRT).

This is the zero-install OCR path on Windows: no Tesseract binary, traineddata,
or external process is required.  The engine uses the OCR language pack already
available to the current user and falls back to the optional Tesseract adapter
when Windows OCR is unavailable.

The WinRT API is asynchronous; the worker calls OCR from a plain background
thread, so this adapter drives the operations with a short-lived ``asyncio``
loop.  Images are spooled to a private temp file because ``StorageFile`` needs a
path; the file is always deleted.
"""

from __future__ import annotations

import asyncio
import os
import re
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

from .errors import ParserDependencyError
from .ocr import (
    OcrEngine,
    OcrExecutionError,
    OcrNoTextError,
    OcrUnavailableError,
    TesseractOcrEngine,
)

__all__ = ["WindowsOcrEngine", "auto_ocr_engine"]

_CJK = (
    r"\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff"
    r"\uac00-\ud7af\U00020000-\U0002fa1f"
)
_CJK_SPACE_RE = re.compile(rf"(?<=[{_CJK}])\s+(?=[{_CJK}])")
_CJK_PUNCT_SPACE_RE = re.compile(
    rf"(?<=[{_CJK}])\s+(?=[，。！？；：、,.!?;:])|(?<=[，。！？；：、])\s+(?=[{_CJK}])"
)
_LINE_SPACE_RE = re.compile(r"[ \t]+")


@dataclass(frozen=True, slots=True)
class WindowsOcrEngine(OcrEngine):
    """Use the OCR engine and language pack shipped with Windows."""

    language_tag: str = ""
    name: str = "windows-ocr"

    @property
    def install_hint(self) -> str:
        return (
            "Windows OCR 不可用：请在 Windows 设置中添加并安装需要的语言包"
            "（设置 → 时间和语言 → 语言和区域 → 语言 → 可选功能 → 光学字符识别）"
        )

    def _create_engine(self):
        if sys.platform != "win32":
            return None
        try:
            from winsdk.windows.globalization import Language
            from winsdk.windows.media.ocr import OcrEngine as WinOcrEngine
        except ImportError:
            return None
        if self.language_tag.strip():
            try:
                language = Language(self.language_tag.strip())
                if WinOcrEngine.is_language_supported(language):
                    return WinOcrEngine.try_create_from_language(language)
            except Exception:  # noqa: BLE001 - invalid tag falls back to profile
                pass
        return WinOcrEngine.try_create_from_user_profile_languages()

    def available(self) -> bool:
        try:
            return self._create_engine() is not None
        except Exception:  # noqa: BLE001 - WinRT availability probe only
            return False

    def describe(self) -> str:
        engine = self._create_engine()
        if engine is None:
            return self.install_hint
        try:
            return str(engine.recognizer_language.display_name)
        except Exception:  # noqa: BLE001 - display name is optional
            return self.name

    def recognize(self, image: bytes, *, language: str | None = None) -> str:
        engine = self._create_engine()
        if engine is None:
            raise OcrUnavailableError(
                self.install_hint,
                details={"engine": self.name},
            )
        if not image:
            raise OcrNoTextError("image is empty", code="ocr_no_text")

        suffix = ".png" if image.startswith(b"\x89PNG") else ".jpg"
        temporary = tempfile.NamedTemporaryFile(
            mode="wb", suffix=suffix, delete=False
        )
        path = Path(temporary.name)
        try:
            temporary.write(image)
            temporary.close()
            try:
                text = asyncio.run(_recognize_with_path(engine, path))
            except OcrNoTextError:
                raise
            except Exception as exc:  # noqa: BLE001 - WinRT boundary
                raise OcrExecutionError(
                    "Windows OCR failed",
                    details={
                        "engine": self.name,
                        "exception_type": type(exc).__name__,
                    },
                ) from exc
        finally:
            try:
                path.unlink(missing_ok=True)
            except OSError:
                pass

        cleaned = _clean_ocr_text(text)
        if not cleaned:
            raise OcrNoTextError(
                "Windows OCR found no readable text in the image",
                details={"engine": self.name},
            )
        return cleaned


async def _recognize_with_path(engine, path: Path) -> str:
    from winsdk.windows.graphics.imaging import BitmapDecoder
    from winsdk.windows.storage import FileAccessMode, StorageFile

    file = await StorageFile.get_file_from_path_async(str(path))
    stream = await file.open_async(FileAccessMode.READ)
    try:
        decoder = await BitmapDecoder.create_async(stream)
        bitmap = await decoder.get_software_bitmap_async()
        result = await engine.recognize_async(bitmap)
        return str(result.text or "")
    finally:
        close = getattr(stream, "close", None)
        if callable(close):
            close()


def _clean_ocr_text(value: str) -> str:
    """Remove Windows OCR's inter-character spaces for CJK scripts."""

    lines: list[str] = []
    for raw_line in value.replace("\r\n", "\n").split("\n"):
        line = _LINE_SPACE_RE.sub(" ", raw_line).strip()
        if not line:
            continue
        line = _CJK_SPACE_RE.sub("", line)
        line = _CJK_PUNCT_SPACE_RE.sub("", line)
        lines.append(line)
    return "\n".join(lines).strip()


def auto_ocr_engine() -> OcrEngine:
    """Prefer the zero-install Windows engine, then optional Tesseract."""

    if sys.platform != "win32":
        return TesseractOcrEngine.from_environment()
    windows = WindowsOcrEngine()
    if windows.available():
        return windows
    tesseract = TesseractOcrEngine.from_environment()
    if tesseract.available():
        return tesseract
    # Keep the Windows engine for an actionable dependency message; its
    # install_hint explains how to add an OCR language pack.
    return windows
