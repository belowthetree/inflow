"""Pluggable OCR engine used by image and scanned-PDF parsers.

The default engine shells out to Tesseract when it is installed.  An engine is
selected from ``INFOWORLD_TESSERACT`` (an executable or command prefix), then
``tesseract`` on ``PATH``.  Each engine reports availability explicitly so a
missing binary becomes a stable, non-retryable parser error instead of a crash.

Images are written to a temporary file because the Tesseract CLI takes a path;
the file is created in the system temp directory and removed in ``finally``.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path

from .errors import (
    ParserDependencyError,
    ParserExecutionError,
    ParserInputError,
)

__all__ = [
    "NullOcrEngine",
    "OcrEngine",
    "OcrUnavailableError",
    "TesseractOcrEngine",
    "default_ocr_engine",
]

DEFAULT_LANGUAGES = "chi_sim+eng"
DEFAULT_TIMEOUT_SECONDS = 120
_CREATE_NO_WINDOW = 0x08000000


class OcrUnavailableError(ParserDependencyError):
    """No OCR engine is configured or installed."""

    default_code = "ocr_unavailable"


class OcrExecutionError(ParserExecutionError):
    """The configured OCR engine failed while processing an image."""

    default_code = "ocr_failed"


class OcrNoTextError(ParserInputError):
    """The OCR engine ran but recognised no text."""

    default_code = "ocr_no_text"


class OcrEngine:
    """Minimal OCR contract shared by tests and future engine adapters."""

    name = "none"

    def available(self) -> bool:
        return False

    def recognize(self, image: bytes, *, language: str | None = None) -> str:
        raise OcrUnavailableError(
            "OCR engine is not available",
            details={"engine": self.name},
        )


class NullOcrEngine(OcrEngine):
    name = "null"


@dataclass(frozen=True, slots=True)
class TesseractOcrEngine(OcrEngine):
    """Tesseract CLI adapter with an explicit, testable command resolution."""

    command: tuple[str, ...] | None = None
    languages: str = DEFAULT_LANGUAGES
    timeout_seconds: int = DEFAULT_TIMEOUT_SECONDS
    name: str = "tesseract"

    def __post_init__(self) -> None:
        if not isinstance(self.languages, str) or not self.languages.strip():
            object.__setattr__(self, "languages", DEFAULT_LANGUAGES)

    @classmethod
    def from_environment(cls) -> "TesseractOcrEngine":
        configured = os.environ.get("INFOWORLD_TESSERACT", "").strip()
        languages = (
            os.environ.get("INFOWORLD_OCR_LANGUAGES", "").strip()
            or DEFAULT_LANGUAGES
        )
        return cls(
            command=_split_command(configured) if configured else None,
            languages=languages,
        )

    def resolved_command(self) -> tuple[str, ...] | None:
        if self.command is not None:
            return self.command or None
        executable = shutil.which("tesseract")
        return (executable,) if executable else None

    def available(self) -> bool:
        command = self.resolved_command()
        if command is None:
            return False
        executable = command[0]
        return Path(executable).is_file() or shutil.which(executable) is not None

    def recognize(self, image: bytes, *, language: str | None = None) -> str:
        command = self.resolved_command()
        if command is None:
            raise OcrUnavailableError(
                "OCR requires Tesseract; install it or set INFOWORLD_TESSERACT",
                details={
                    "engine": self.name,
                    "hint": "winget install UB-Mannheim.TesseractOCR",
                },
            )
        if not isinstance(image, bytes) or not image:
            raise OcrNoTextError("image is empty", code="ocr_no_text")

        suffix = ".png" if image.startswith(b"\x89PNG") else ".jpg"
        temporary = tempfile.NamedTemporaryFile(
            mode="wb", suffix=suffix, delete=False
        )
        path = Path(temporary.name)
        try:
            temporary.write(image)
            temporary.close()
            argv = [
                *command,
                str(path),
                "stdout",
                "-l",
                (language or self.languages),
                "--psm",
                "6",
            ]
            try:
                completed = subprocess.run(
                    argv,
                    capture_output=True,
                    timeout=self.timeout_seconds,
                    check=False,
                    creationflags=(
                        _CREATE_NO_WINDOW if os.name == "nt" else 0
                    ),
                )
            except subprocess.TimeoutExpired as exc:
                raise OcrExecutionError(
                    "OCR engine timed out",
                    details={"engine": self.name},
                ) from exc
            except OSError as exc:
                raise OcrUnavailableError(
                    "OCR engine could not be started",
                    details={"engine": self.name},
                ) from exc
            if completed.returncode != 0:
                raise OcrExecutionError(
                    "OCR engine failed",
                    details={
                        "engine": self.name,
                        "returncode": completed.returncode,
                        "stderr": _short_stderr(completed.stderr),
                    },
                )
            text = _clean_text(
                completed.stdout.decode("utf-8", errors="replace")
            )
            if not text:
                raise OcrNoTextError(
                    "OCR found no readable text in the image",
                    details={"engine": self.name},
                )
            return text
        finally:
            try:
                path.unlink(missing_ok=True)
            except OSError:
                pass


def default_ocr_engine() -> OcrEngine:
    """Return the configured engine; it may report itself unavailable."""

    # Imported lazily to keep this module free of WinRT imports on non-Windows.
    from .windows_ocr import auto_ocr_engine

    return auto_ocr_engine()


def _split_command(value: str) -> tuple[str, ...]:
    value = value.strip()
    if not value:
        return ()
    if Path(value).exists():
        return (value,)
    # The configuration is an executable path or a command prefix, never a
    # shell string; split without invoking a shell and strip quotes.
    parts = value.split()
    return tuple(part.strip('"').strip("'") for part in parts if part.strip())


def _clean_text(value: str) -> str:
    lines = [line.rstrip() for line in value.replace("\r\n", "\n").split("\n")]
    text = "\n".join(lines).strip()
    while "\n\n\n" in text:
        text = text.replace("\n\n\n", "\n\n")
    return text


def _short_stderr(value: bytes) -> str:
    text = value.decode("utf-8", errors="replace").strip()
    text = " ".join(text.split())
    return text[:300]
