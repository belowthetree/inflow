"""Tests for persisted OCR/ASR settings and built-in Windows OCR."""

from __future__ import annotations

from pathlib import Path

import pytest

from infoworld.api import ApplicationAPI
from infoworld.domain.errors import ValidationError
from infoworld.parsing import (
    ParsingSettings,
    build_default_registry,
    build_ocr_engine,
    build_parsing_status,
    build_transcriber,
    load_settings,
    save_settings,
)
from infoworld.parsing.windows_ocr import WindowsOcrEngine, _clean_ocr_text
from infoworld.services import InfoService
from infoworld.storage import Database


def _font():
    from PIL import ImageFont

    path = Path(r"C:\Windows\Fonts\msyh.ttc")
    if path.exists():
        return ImageFont.truetype(str(path), 46)
    return ImageFont.load_default()


def test_settings_defaults_and_persistence_round_trip(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            assert load_settings(conn) == ParsingSettings()
        # Use an explicit transaction for the write.
        custom = ParsingSettings(
            ocr_engine="windows",
            windows_ocr_language="zh-Hans",
            asr_engine="whisper_cpp",
            asr_command="C:\\tools\\whisper-cli.exe",
            asr_model="C:\\models\\ggml-small.bin",
            asr_language="zh",
        )
        with db.transaction() as conn:
            save_settings(conn, custom)
        with db.read() as conn:
            assert load_settings(conn) == custom
    finally:
        db.close()


def test_settings_validation_rejects_unknown_engine() -> None:
    with pytest.raises(ValidationError):
        ParsingSettings(ocr_engine="magic")
    with pytest.raises(ValidationError):
        ParsingSettings(asr_engine="magic")
    with pytest.raises(ValidationError):
        ParsingSettings.from_dict({"unknown": "value"})


def test_application_settings_api_round_trip(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        settings = api.get_parsing_settings()
        assert settings["ocr_engine"] == "auto"
        assert settings["asr_engine"] == "auto"

        updated = api.update_parsing_settings(
            {
                "ocr_engine": "off",
                "asr_engine": "off",
                "asr_language": "en",
            }
        )
        assert updated["ocr_engine"] == "off"
        assert updated["asr_engine"] == "off"
        assert updated["asr_language"] == "en"

        status = api.parsing_status()
        assert status["settings"]["ocr_engine"] == "off"
        assert status["ocr"]["available"] is False
        assert status["asr"]["available"] is False

        # Unknown keys and invalid enum values are rejected without persisting.
        with pytest.raises(ValidationError):
            api.update_parsing_settings({"ocr_engine": "magic"})
        with pytest.raises(ValidationError):
            api.update_parsing_settings({"unknown": "x"})
        assert api.get_parsing_settings()["ocr_engine"] == "off"


def test_engine_factories_honour_modes() -> None:
    off = ParsingSettings(ocr_engine="off", asr_engine="off")
    assert build_ocr_engine(off).name == "null"
    assert build_transcriber(off).name == "null"
    status = build_parsing_status(off)
    assert status["ocr"]["available"] is False
    assert status["asr"]["available"] is False

    tesseract = ParsingSettings(
        ocr_engine="tesseract",
        tesseract_path="C:\\Tools\\tesseract.exe",
        ocr_languages="eng",
    )
    engine = build_ocr_engine(tesseract)
    assert engine.name == "tesseract"
    assert engine.languages == "eng"


def test_settings_change_is_used_by_the_next_worker_pass(tmp_path) -> None:
    if not WindowsOcrEngine().available():
        pytest.skip("Windows OCR language pack is unavailable")

    from PIL import Image, ImageDraw

    image_path = tmp_path / "ocr.png"
    image = Image.new("RGB", (900, 220), "white")
    draw = ImageDraw.Draw(image)
    font = _font()
    draw.text((30, 30), "InfoWorld OCR 2026", fill="black", font=font)
    draw.text((30, 110), "本地信息管家", fill="black", font=font)
    image.save(image_path)

    service = InfoService(tmp_path / "data")
    try:
        service.update_parsing_settings({"ocr_engine": "off"})
        item = service.capture_file(image_path, enqueue_parse=True)
        failed = service.process_jobs()[0]
        assert failed.status.value == "failed"
        assert failed.error_code == "image_ocr_unavailable"

        service.update_parsing_settings({"ocr_engine": "windows"})
        job = service.list_jobs(item_id=item.id)[0]
        service.retry_job(job.id)
        succeeded = service.process_jobs()[0]
        assert succeeded.status.value == "succeeded"
        document = service.get_item(item.id).documents[0]
        assert "OCR" in document.canonical_text
        assert "本地信息管家" in document.canonical_text
    finally:
        service.close()


def test_windows_ocr_reads_an_image_and_cleans_cjk_spaces(tmp_path) -> None:
    if not WindowsOcrEngine().available():
        pytest.skip("Windows OCR language pack is unavailable")

    from PIL import Image, ImageDraw

    image_path = tmp_path / "windows-ocr.png"
    image = Image.new("RGB", (900, 220), "white")
    draw = ImageDraw.Draw(image)
    font = _font()
    draw.text((30, 30), "Windows OCR 2026", fill="black", font=font)
    draw.text((30, 110), "扫描文档正文", fill="black", font=font)
    image.save(image_path)

    text = WindowsOcrEngine().recognize(image_path.read_bytes())
    assert "OCR" in text
    assert "扫描文档正文" in text
    assert "扫 描" not in text
    assert _clean_ocr_text("本 地 信 息 管 家 2026") == "本地信息管家 2026"


def test_default_registry_uses_windows_ocr_when_available() -> None:
    if not WindowsOcrEngine().available():
        pytest.skip("Windows OCR language pack is unavailable")
    registry = build_default_registry()
    assert registry.get("builtin.image_ocr") is not None
    assert registry.get("builtin.media_asr") is not None
    image_parser = registry.get("builtin.image_ocr")
    assert image_parser is not None
    # The parser owns the engine privately; exercise selection through status.
    assert build_parsing_status(ParsingSettings())["ocr"]["engine"] in {
        "windows-ocr",
        "tesseract",
    }
