"""Built-in document parsers: HTML, PDF, DOCX, XLSX, and PPTX."""

from __future__ import annotations

import io
import zipfile

import pytest
from docx import Document
from openpyxl import Workbook
from pptx import Presentation
from pptx.util import Inches
from pypdf import PdfWriter
from pypdf.generic import DecodedStreamObject, DictionaryObject, NameObject

from infoworld.api import ApplicationAPI
from infoworld.parsing import (
    ParserInput,
    ParserInputError,
    build_default_registry,
)
from infoworld.parsing.archive import ensure_zip_budget

_ITEM_ID = "11111111-1111-1111-1111-111111111111"
_HTML_MIME = "text/html"


def _parse(data: bytes, *, mime_type: str, name: str):
    registry = build_default_registry()
    return registry.parse(
        ParserInput(
            item_id=_ITEM_ID,
            data=data,
            mime_type=mime_type,
            original_name=name,
        )
    )


def _make_pdf(text: str) -> bytes:
    writer = PdfWriter()
    writer.add_blank_page(width=300, height=300)
    page = writer.pages[0]
    font = DictionaryObject(
        {
            NameObject("/Type"): NameObject("/Font"),
            NameObject("/Subtype"): NameObject("/Type1"),
            NameObject("/BaseFont"): NameObject("/Helvetica"),
        }
    )
    page[NameObject("/Resources")] = DictionaryObject(
        {
            NameObject("/Font"): DictionaryObject(
                {NameObject("/F1"): writer._add_object(font)}
            )
        }
    )
    stream = DecodedStreamObject()
    stream.set_data(
        f"BT /F1 12 Tf 20 250 Td ({text}) Tj ET".encode("ascii")
    )
    page[NameObject("/Contents")] = writer._add_object(stream)
    buffer = io.BytesIO()
    writer.write(buffer)
    return buffer.getvalue()


def _make_docx() -> bytes:
    document = Document()
    document.core_properties.title = "Core Title"
    document.add_heading("项目结构", level=1)
    document.add_paragraph("第一段内容。")
    table = document.add_table(rows=2, cols=2)
    table.cell(0, 0).text = "名称"
    table.cell(0, 1).text = "数量"
    table.cell(1, 0).text = "苹果"
    table.cell(1, 1).text = "3"
    buffer = io.BytesIO()
    document.save(buffer)
    return buffer.getvalue()


def _make_xlsx() -> bytes:
    workbook = Workbook()
    first = workbook.active
    first.title = "数据"
    first.append(["名称", "数量"])
    first.append(["苹果", 3])
    second = workbook.create_sheet("备注")
    second["A1"] = "第二张表"
    buffer = io.BytesIO()
    workbook.save(buffer)
    return buffer.getvalue()


def _make_pptx() -> bytes:
    presentation = Presentation()
    slide = presentation.slides.add_slide(presentation.slide_layouts[1])
    slide.shapes.title.text = "演示标题"
    slide.placeholders[1].text = "正文内容"
    table = slide.shapes.add_table(
        2, 2, Inches(1), Inches(2), Inches(4), Inches(1)
    ).table
    table.cell(0, 0).text = "项目"
    table.cell(0, 1).text = "状态"
    table.cell(1, 0).text = "任务"
    table.cell(1, 1).text = "完成"
    slide.notes_slide.notes_text_frame.text = "演讲者备注"
    buffer = io.BytesIO()
    presentation.save(buffer)
    return buffer.getvalue()


def test_html_extracts_title_and_ignores_scripts() -> None:
    html = (
        "<html><head><title>测试页面</title>"
        "<style>body{color:red}</style></head>"
        "<body><h1>项目计划</h1><p>正文 &amp; 说明</p>"
        "<script>alert('xss')</script><ul><li>事项一</li></ul>"
        '<a href="https://example.com">链接</a></body></html>'
    ).encode("utf-8")

    result = _parse(html, mime_type=_HTML_MIME, name="page.html")

    assert result.parser_id == "builtin.html"
    assert result.title == "测试页面"
    assert "项目计划" in result.text
    assert "正文 & 说明" in result.text
    assert "事项一" in result.text
    assert "alert" not in result.text
    assert "color:red" not in result.text
    assert result.metadata["link_count"] == 1


def test_html_honours_declared_charset() -> None:
    html = (
        '<html><head><meta charset="gb18030"><title>中文标题</title></head>'
        "<body><p>中文正文</p></body></html>"
    ).encode("gb18030")

    result = _parse(html, mime_type=_HTML_MIME, name="gbk.html")

    assert result.text == "中文正文"
    assert result.title == "中文标题"
    assert result.metadata["encoding"] == "gb18030"
    assert "decoded HTML as gb18030" in result.warnings


def test_html_without_text_is_reported() -> None:
    with pytest.raises(ParserInputError) as captured:
        _parse(
            b"<html><head><title>empty</title></head><body></body></html>",
            mime_type=_HTML_MIME,
            name="empty.html",
        )
    assert captured.value.code == "html_no_text"


def test_pdf_extracts_text_and_page_count() -> None:
    result = _parse(
        _make_pdf("Hello PDF extraction"),
        mime_type="application/pdf",
        name="sample.pdf",
    )

    assert result.parser_id == "builtin.pdf"
    assert "Hello PDF extraction" in result.text
    assert result.metadata["page_count"] == 1
    assert result.metadata["pages_extracted"] == 1


def test_pdf_without_text_layer_is_not_silently_empty() -> None:
    writer = PdfWriter()
    writer.add_blank_page(width=100, height=100)
    buffer = io.BytesIO()
    writer.write(buffer)

    with pytest.raises(ParserInputError) as captured:
        _parse(buffer.getvalue(), mime_type="application/pdf", name="blank.pdf")
    assert captured.value.code == "pdf_no_text"


def test_docx_extracts_paragraphs_tables_and_title() -> None:
    result = _parse(
        _make_docx(),
        mime_type=(
            "application/vnd.openxmlformats-officedocument"
            ".wordprocessingml.document"
        ),
        name="sample.docx",
    )

    assert result.title == "Core Title"
    assert "项目结构" in result.text
    assert "第一段内容。" in result.text
    assert "苹果 | 3" in result.text
    assert result.metadata["paragraph_count"] >= 2
    assert result.metadata["table_count"] == 1


def test_docx_rejects_non_zip_input() -> None:
    with pytest.raises(ParserInputError) as captured:
        _parse(
            b"not an office package",
            mime_type=(
                "application/vnd.openxmlformats-officedocument"
                ".wordprocessingml.document"
            ),
            name="broken.docx",
        )
    assert captured.value.code == "invalid_office_package"


def test_xlsx_extracts_sheets_rows_and_values() -> None:
    result = _parse(
        _make_xlsx(),
        mime_type=(
            "application/vnd.openxmlformats-officedocument"
            ".spreadsheetml.sheet"
        ),
        name="sample.xlsx",
    )

    assert "# Sheet: 数据" in result.text
    assert "名称\t数量" in result.text
    assert "苹果\t3" in result.text
    assert "# Sheet: 备注" in result.text
    assert result.metadata["sheet_count"] == 2
    assert result.metadata["row_count"] >= 3


def test_xlsx_without_values_is_reported() -> None:
    workbook = Workbook()
    buffer = io.BytesIO()
    workbook.save(buffer)
    with pytest.raises(ParserInputError) as captured:
        _parse(
            buffer.getvalue(),
            mime_type=(
                "application/vnd.openxmlformats-officedocument"
                ".spreadsheetml.sheet"
            ),
            name="empty.xlsx",
        )
    assert captured.value.code == "xlsx_no_text"


def test_pptx_extracts_slides_tables_and_notes() -> None:
    result = _parse(
        _make_pptx(),
        mime_type=(
            "application/vnd.openxmlformats-officedocument"
            ".presentationml.presentation"
        ),
        name="sample.pptx",
    )

    assert "# Slide 1" in result.text
    assert "演示标题" in result.text
    assert "正文内容" in result.text
    assert "任务 | 完成" in result.text
    assert "Notes:" in result.text
    assert "演讲者备注" in result.text
    assert result.metadata["slide_count"] == 1
    assert result.metadata["table_count"] == 1


def test_parser_selection_falls_back_to_extension() -> None:
    result = _parse(
        _make_pdf("Extension selected"),
        mime_type="application/octet-stream",
        name="unknown-mime.pdf",
    )
    assert result.parser_id == "builtin.pdf"
    assert "Extension selected" in result.text


def test_office_archive_expansion_budget_is_enforced() -> None:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("word/document.xml", b"0" * 100_000)
    with pytest.raises(ParserInputError) as captured:
        ensure_zip_budget(
            buffer.getvalue(),
            format_name="DOCX",
            max_uncompressed=1024,
        )
    assert captured.value.code == "office_archive_too_large"


def test_html_file_capture_is_parsed_and_searchable(tmp_path) -> None:
    source = tmp_path / "plan.html"
    source.write_text(
        "<html><body><h1>季度计划</h1><p>关键目标：稳健交付。</p></body></html>",
        encoding="utf-8",
    )
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_file(source)
        jobs = api.process_jobs()
        assert jobs["count"] == 1

        detail = api.get(captured["item_id"])
        assert detail["documents"][0]["parser_id"] == "builtin.html"
        assert "季度计划" in detail["documents"][0]["canonical_text"]
        assert api.search("稳健交付")["count"] == 1


def test_broken_pdf_keeps_original_and_records_failure(tmp_path) -> None:
    source = tmp_path / "broken.pdf"
    source.write_bytes(b"%PDF-1.7 not actually valid")
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_file(source)
        api.process_jobs()

        detail = api.get(captured["item_id"])
        assert detail["documents"] == []
        assert detail["assets"][0]["original_name"] == "broken.pdf"
        jobs = api.list_jobs(item_id=captured["item_id"])
        assert jobs["jobs"][0]["status"] == "failed"
        assert jobs["jobs"][0]["error_code"] == "invalid_pdf"
        assert api.search("not actually valid")["count"] == 0
