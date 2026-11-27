"""OCR and ASR adapter tests using injected engines (no real OCR model needed)."""

from __future__ import annotations

import io
import sys
from pathlib import Path

import pytest

from infoworld.parsing.asr import (
    NullTranscriber,
    Transcriber,
    WhisperCliTranscriber,
)
from infoworld.parsing.builtin import build_default_registry
from infoworld.parsing.contracts import ParserInput
from infoworld.parsing.errors import ParserDependencyError, ParserInputError
from infoworld.parsing.image_parser import ImageOcrParser
from infoworld.parsing.media_parser import MediaTranscriberParser
from infoworld.parsing.ocr import (
    NullOcrEngine,
    OcrEngine,
    TesseractOcrEngine,
)
from infoworld.parsing.pdf_parser import PdfParser
from infoworld.parsing.pdf_render import PdfRenderer


class FakeOcrEngine(OcrEngine):
    name = "fake-ocr"

    def __init__(self, text: str = "扫描文字", available: bool = True) -> None:
        self._text = text
        self._available = available

    def available(self) -> bool:
        return self._available

    def recognize(self, image: bytes, *, language: str | None = None) -> str:
        return self._text


class FakeRenderer(PdfRenderer):
    name = "fake-renderer"

    def __init__(self, images: list[bytes] | None = None) -> None:
        self._images = images if images is not None else [b"fake-image"]
        self.calls = 0

    def available(self) -> bool:
        return True

    def render(
        self, data: bytes, *, max_pages: int, dpi: int = 150
    ) -> list[bytes]:
        self.calls += 1
        return self._images[:max_pages]


class UnavailableRenderer(PdfRenderer):
    name = "missing-renderer"

    def available(self) -> bool:
        return False


class FakeTranscriber(Transcriber):
    name = "fake-asr"

    def __init__(self, text: str = "转写文字", *, available: bool = True) -> None:
        self._text = text
        self._available = available
        self.seen_path: Path | None = None
        self.path_existed = False

    def available(self) -> bool:
        return self._available

    def transcribe(self, media_path: Path, *, language: str | None = None) -> str:
        self.seen_path = media_path
        self.path_existed = media_path.exists()
        return self._text


def _blank_pdf() -> bytes:
    from pypdf import PdfWriter

    writer = PdfWriter()
    writer.add_blank_page(width=100, height=100)
    buffer = io.BytesIO()
    writer.write(buffer)
    return buffer.getvalue()


def _image_input(name: str = "scan.png") -> ParserInput:
    return ParserInput(
        item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d3",
        data=b"\x89PNG\r\n\x1a\nfake-image",
        mime_type="image/png",
        original_name=name,
    )


def test_image_parser_uses_injected_ocr_engine() -> None:
    result = ImageOcrParser(engine=FakeOcrEngine("图片中的文字")).parse(
        _image_input()
    )

    assert result.text == "图片中的文字"
    assert result.parser_id == "builtin.image_ocr"
    assert result.metadata["ocr"] is True
    assert result.metadata["ocr_engine"] == "fake-ocr"
    assert any("OCR" in warning for warning in result.warnings)


def test_image_parser_reports_missing_engine() -> None:
    with pytest.raises(ParserDependencyError) as caught:
        ImageOcrParser(engine=NullOcrEngine()).parse(_image_input())
    assert caught.value.code == "image_ocr_unavailable"
    assert "OCR" in caught.value.message
    assert "hint" in caught.value.details


def test_scanned_pdf_falls_back_to_ocr() -> None:
    engine = FakeOcrEngine("扫描版 PDF 的正文")
    renderer = FakeRenderer()
    result = PdfParser(ocr_engine=engine, renderer=renderer).parse(
        ParserInput(
            item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d4",
            data=_blank_pdf(),
            mime_type="application/pdf",
            original_name="scan.pdf",
        )
    )

    assert result.text == "扫描版 PDF 的正文"
    assert result.metadata["ocr"] is True
    assert result.metadata["pages_ocr"] == 1
    assert renderer.calls == 1
    assert any("scanned" in warning for warning in result.warnings)


def test_scanned_pdf_without_ocr_has_actionable_error() -> None:
    with pytest.raises(ParserInputError) as caught:
        PdfParser(
            ocr_engine=NullOcrEngine(), renderer=FakeRenderer()
        ).parse(
            ParserInput(
                item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d5",
                data=_blank_pdf(),
                mime_type="application/pdf",
                original_name="scan.pdf",
            )
        )
    assert caught.value.code == "pdf_no_text"
    assert caught.value.details["reason"] == "no_ocr_engine"
    assert caught.value.details["ocr_available"] is False


def test_scanned_pdf_without_renderer_has_actionable_error() -> None:
    with pytest.raises(ParserInputError) as caught:
        PdfParser(
            ocr_engine=FakeOcrEngine(), renderer=UnavailableRenderer()
        ).parse(
            ParserInput(
                item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d6",
                data=_blank_pdf(),
                mime_type="application/pdf",
                original_name="scan.pdf",
            )
        )
    assert caught.value.details["reason"] == "no_pdf_renderer"


def test_tesseract_engine_runs_an_external_command(monkeypatch) -> None:
    engine = TesseractOcrEngine(
        command=(sys.executable, "-c", "print('tesseract-output')"),
        languages="eng",
    )
    assert engine.available() is True
    assert engine.recognize(b"\x89PNG\r\n\x1a\nfake") == "tesseract-output"


def test_tesseract_engine_reports_missing_binary(monkeypatch) -> None:
    monkeypatch.setenv("PATH", "")
    assert TesseractOcrEngine().available() is False


def test_media_parser_transcribes_and_cleans_temp_file() -> None:
    transcriber = FakeTranscriber("录音中的文字")
    result = MediaTranscriberParser(transcriber=transcriber).parse(
        ParserInput(
            item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d7",
            data=b"fake-audio-bytes",
            mime_type="audio/mpeg",
            original_name="meeting.mp3",
        )
    )

    assert result.text == "录音中的文字"
    assert result.metadata["asr"] is True
    assert result.parser_id == "builtin.media_asr"
    assert transcriber.path_existed is True
    assert transcriber.seen_path is not None
    assert transcriber.seen_path.exists() is False


def test_media_parser_reports_missing_engine() -> None:
    with pytest.raises(ParserDependencyError) as caught:
        MediaTranscriberParser(transcriber=NullTranscriber()).parse(
            ParserInput(
                item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d8",
                data=b"fake-audio",
                mime_type="audio/mpeg",
                original_name="meeting.mp3",
            )
        )
    assert caught.value.code == "transcription_unavailable"


def test_whisper_cli_adapter_reads_its_output_file(tmp_path) -> None:
    script_path = tmp_path / "fake_whisper.py"
    script_path.write_text(
        "import sys\n"
        "args = sys.argv\n"
        "index = args.index('-of')\n"
        "with open(args[index + 1] + '.txt', 'w', encoding='utf-8') as handle:\n"
        "    handle.write('CLI 转写文本')\n",
        encoding="utf-8",
    )
    transcriber = WhisperCliTranscriber(
        kind="whisper_cpp",
        command=(sys.executable, str(script_path)),
        model="tiny",
    )
    assert transcriber.available() is True
    media = tmp_path / "speech.mp3"
    media.write_bytes(b"fake")

    assert transcriber.transcribe(media) == "CLI 转写文本"


def test_default_registry_selects_media_and_image_parsers() -> None:
    registry = build_default_registry()
    image_input = _image_input()
    audio_input = ParserInput(
        item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2d9",
        data=b"fake-audio",
        mime_type="audio/mpeg",
        original_name="voice.mp3",
    )
    video_input = ParserInput(
        item_id="4f1f54b5-8f4d-4b9c-a5e7-03a7f6a1c2da",
        data=b"fake-video",
        mime_type="video/mp4",
        original_name="clip.mp4",
    )

    assert registry.select(image_input).id == "builtin.image_ocr"
    assert registry.select(audio_input).id == "builtin.media_asr"
    assert registry.select(video_input).id == "builtin.media_asr"
