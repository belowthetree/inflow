"""Construct OCR/ASR engines from persisted parsing settings."""

from __future__ import annotations

import importlib.util
import shutil
import sys
from pathlib import Path
from typing import Any

from .asr import (
    FasterWhisperTranscriber,
    NullTranscriber,
    Transcriber,
    WhisperCliTranscriber,
)
from .ocr import NullOcrEngine, OcrEngine, TesseractOcrEngine
from .settings import ParsingSettings
from .windows_ocr import WindowsOcrEngine

__all__ = [
    "build_ocr_engine",
    "build_parsing_status",
    "build_transcriber",
]


def build_ocr_engine(settings: ParsingSettings) -> OcrEngine:
    mode = settings.ocr_engine
    if mode == "off":
        return NullOcrEngine()
    if mode == "windows":
        return WindowsOcrEngine(language_tag=settings.windows_ocr_language)
    if mode == "tesseract":
        return _tesseract(settings)

    if sys.platform != "win32":
        return _tesseract(settings)

    windows = WindowsOcrEngine(language_tag=settings.windows_ocr_language)
    if windows.available():
        return windows
    tesseract = _tesseract(settings)
    if tesseract.available():
        return tesseract
    # Windows' install hint is more actionable on the primary platform.
    return windows


def build_transcriber(settings: ParsingSettings) -> Transcriber:
    mode = settings.asr_engine
    if mode == "off":
        return NullTranscriber()
    if mode == "faster_whisper":
        return FasterWhisperTranscriber(
            model_name=settings.faster_whisper_model,
            language=settings.asr_language,
        )
    command = _split_command(settings.asr_command)
    if mode == "whisper":
        return WhisperCliTranscriber(
            kind="openai",
            command=command,
            model=settings.asr_model,
            language=settings.asr_language,
        )
    if mode == "whisper_cpp":
        return WhisperCliTranscriber(
            kind="whisper_cpp",
            command=command,
            model=settings.asr_model,
            language=settings.asr_language,
        )

    if importlib.util.find_spec("faster_whisper") is not None:
        return FasterWhisperTranscriber(
            model_name=settings.faster_whisper_model,
            language=settings.asr_language,
        )
    if shutil.which("whisper") or command:
        return WhisperCliTranscriber(
            kind="openai",
            command=command,
            model=settings.asr_model,
            language=settings.asr_language,
        )
    if shutil.which("whisper-cli") and settings.asr_model:
        return WhisperCliTranscriber(
            kind="whisper_cpp",
            command=None,
            model=settings.asr_model,
            language=settings.asr_language,
        )
    return NullTranscriber()


def build_parsing_status(settings: ParsingSettings) -> dict[str, Any]:
    ocr = build_ocr_engine(settings)
    transcriber = build_transcriber(settings)
    return {
        "settings": settings.to_dict(),
        "ocr": {
            "mode": settings.ocr_engine,
            "engine": ocr.name,
            "available": bool(ocr.available()),
            "detail": _ocr_detail(ocr, settings),
        },
        "asr": {
            "mode": settings.asr_engine,
            "engine": transcriber.name,
            "available": bool(transcriber.available()),
            "detail": _asr_detail(transcriber, settings),
        },
    }


def _tesseract(settings: ParsingSettings) -> TesseractOcrEngine:
    command = _split_command(settings.tesseract_path)
    if command is None:
        return TesseractOcrEngine.from_environment()
    return TesseractOcrEngine(
        command=command,
        languages=settings.ocr_languages,
    )


def _ocr_detail(engine: OcrEngine, settings: ParsingSettings) -> str:
    if isinstance(engine, WindowsOcrEngine):
        return engine.describe()
    if isinstance(engine, TesseractOcrEngine):
        command = engine.resolved_command()
        return command[0] if command else "未找到 tesseract"
    return "未启用 OCR"


def _asr_detail(transcriber: Transcriber, settings: ParsingSettings) -> str:
    if isinstance(transcriber, FasterWhisperTranscriber):
        return f"faster-whisper · {transcriber.model_name}"
    if isinstance(transcriber, WhisperCliTranscriber):
        command = settings.asr_command.strip()
        model = settings.asr_model.strip()
        parts = [transcriber.name]
        if command:
            parts.append(command)
        if model:
            parts.append(model)
        return " · ".join(parts)
    return "未检测到可用的语音转写引擎"


def _split_command(value: str) -> tuple[str, ...] | None:
    cleaned = value.strip()
    if not cleaned:
        return None
    path = Path(cleaned)
    if path.exists() and path.is_file():
        return (str(path),)
    parts = cleaned.split()
    return tuple(part.strip('"').strip("'") for part in parts if part.strip())
