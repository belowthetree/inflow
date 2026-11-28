"""Generate the S3 Office fixtures used by the Rust extraction spike.

Run with the repository virtual-environment interpreter:

    E:\\Project\\InfoWorld\\.venv\\Scripts\\python.exe tools\\gen_fixtures.py

The script is idempotent: it always rewrites the same nine files under
``fixtures/`` and never touches anything else.  No real user document data is
read or written; every byte below is synthesised here.

Coverage map (the Rust tests in ``tests/`` assert exactly these constructs):

docx_rich.docx
    * Heading 1  "第一季度技术评审报告"
    * Heading 2  "背景与目标"
    * body paragraphs, one of them split into runs with bold, italic and
      bold+italic formatting
    * a three-item bullet list (``List Bullet`` style)
    * a two-item numbered list (``List Number`` style)
    * one 3x3 table ("Table Grid") whose nine cells are all Chinese
    * page header text "内部资料 · 请勿外传"
    * page footer text "第 1 页 共 3 页"
    * one external hyperlink whose anchor text is Chinese
    * core property ``title`` = "技术评审报告"
    * one inline 1x1 PNG image (to prove images are *not* OCR'd)

docx_minimal.docx
    * exactly one body paragraph, no table, no header, no footer

docx_broken.docx
    * the first 60% of the bytes of docx_rich.docx (invalid zip / truncated
      central directory); a reader must return an error, not panic

xlsx_rich.xlsx
    * three worksheets with Chinese names: 销售数据 / 人员名单 / 备注说明
    * 销售数据: merged A1:E1 title row, a Chinese header row, numeric cells,
      three date cells, four formula cells (``=B*C`` x3 and ``=SUM``), one
      intentionally blank row, and a 33-character Chinese remark cell
    * 人员名单: Chinese header row plus five rows of names/departments/dates
    * 备注说明: one merged A1:D1 cell holding a 141-character Chinese paragraph
      and a second 55-character Chinese cell (two long-text cells)
    * every formula cell is written by openpyxl *without* a cached value, so
      this fixture also measures how a reader behaves when ``<v>`` is absent

xlsx_minimal.xlsx
    * one worksheet ("单页") with a single cell A1 = "唯一单元格"

xlsx_broken.xlsx
    * first 60% of the bytes of xlsx_rich.xlsx

pptx_rich.pptx
    * three slides, all text Chinese
    * slide 1: title + subtitle placeholder
    * slide 2: title + five bulleted body paragraphs
    * slide 3: title + a 2x3 table
    * speaker notes on slide 2 and slide 3

pptx_minimal.pptx
    * a single slide carrying only a title

pptx_broken.pptx
    * first 60% of the bytes of pptx_rich.pptx
"""

from __future__ import annotations

import io
import shutil
import sys
from datetime import datetime
from pathlib import Path

from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH
from docx.opc.constants import RELATIONSHIP_TYPE as RT
from docx.oxml import OxmlElement
from docx.oxml.ns import qn
from docx.shared import Inches, Pt

from openpyxl import Workbook
from openpyxl.styles import Alignment, Font
from openpyxl.utils import get_column_letter

from pptx import Presentation
from pptx.util import Inches as PptxInches
from pptx.util import Pt as PptxPt

FIXTURES = Path(__file__).resolve().parent.parent / "fixtures"
TRUNCATE_RATIO = 0.60

# A 1x1 PNG: proves the docx carries a drawing part, which no text reader sees.
PNG_1X1 = bytes.fromhex(
    "89504e470d0a1a0a0000000d494844520000000100000001080200000090"
    "7753de0000000c4944415408d763f8ffff3f0005fe02fea735d0cb0000"
    "000049454e44ae426082"
)

LONG_TEXT_A = (
    "本季度共完成解析链路重构、中文全文检索接入、同步缺陷修复三项主要工作，"
    "其中解析链路重构使文档入库平均耗时下降三成，中文全文检索支持按段落召回并"
    "保留原文位置，同步缺陷修复覆盖了离线编辑与冲突合并两条路径，剩余问题集中在"
    "演示文稿的备注文本抽取上，需要在下一里程碑继续跟进并补充回归样张。"
)
LONG_TEXT_B = (
    "备注：以上金额均为含税价，汇率按二零二六年三月三十一日中间价折算，"
    "最终以财务确认单为准，如有疑问请联系数据组。"
)
REMARK = "该产品在华东区域销量领先，需在四月中旬前完成补货并同步更新报价单。"


def _truncate(source: Path, target: Path) -> None:
    """Copy 60% of ``source`` into ``target`` so the zip directory is cut off."""
    data = source.read_bytes()
    keep = max(1, int(len(data) * TRUNCATE_RATIO))
    target.write_bytes(data[:keep])


# --------------------------------------------------------------------------- #
# DOCX
# --------------------------------------------------------------------------- #
def _add_hyperlink(paragraph, url: str, text: str) -> None:
    """python-docx has no hyperlink API; build the w:hyperlink element by hand."""
    rel_id = paragraph.part.relate_to(url, RT.HYPERLINK, is_external=True)
    hyperlink = OxmlElement("w:hyperlink")
    hyperlink.set(qn("r:id"), rel_id)
    run = OxmlElement("w:r")
    run_props = OxmlElement("w:rPr")
    style = OxmlElement("w:rStyle")
    style.set(qn("w:val"), "Hyperlink")
    run_props.append(style)
    run.append(run_props)
    node = OxmlElement("w:t")
    node.text = text
    run.append(node)
    hyperlink.append(run)
    paragraph._p.append(hyperlink)


def build_docx_rich() -> Path:
    document = Document()
    document.core_properties.title = "技术评审报告"
    document.core_properties.author = "InfoWorld"

    document.add_heading("第一季度技术评审报告", level=1)
    document.add_heading("背景与目标", level=2)

    plain = document.add_paragraph("本文件用于验证文档解析链路的读取覆盖度。")
    plain.add_run("其中这一句追加在同一段落内。")

    formatted = document.add_paragraph()
    formatted.add_run("粗体片段").bold = True
    formatted.add_run("，接着是")
    formatted.add_run("斜体片段").italic = True
    formatted.add_run("，最后是")
    bold_italic = formatted.add_run("粗斜体片段")
    bold_italic.bold = True
    bold_italic.italic = True
    formatted.add_run("。")
    formatted.alignment = WD_ALIGN_PARAGRAPH.LEFT

    for bullet in (
        "支持文档、表格与演示文稿三类格式",
        "保留段落与表格单元格的原文顺序",
        "损坏文件必须返回错误而不是崩溃",
    ):
        document.add_paragraph(bullet, style="List Bullet")

    for index, numbered in enumerate(("第一项验收标准", "第二项验收标准"), start=1):
        paragraph = document.add_paragraph(numbered, style="List Number")
        paragraph.add_run(f"（编号 {index}）")

    document.add_paragraph("下表给出三项关键指标：")
    table = document.add_table(rows=3, cols=3)
    table.style = "Table Grid"
    cells = (
        ("指标名称", "目标数值", "实测数值"),
        ("响应时间", "两百毫秒", "一百八十五毫秒"),
        ("吞吐能力", "每秒五百次", "每秒五百二十次"),
    )
    for row_index, row in enumerate(cells):
        for column_index, value in enumerate(row):
            table.cell(row_index, column_index).text = value

    document.add_paragraph("详细规范见")
    link_paragraph = document.paragraphs[-1]
    _add_hyperlink(link_paragraph, "https://example.invalid/spec", "技术规范附件")

    document.add_picture(io.BytesIO(PNG_1X1), width=Inches(0.5))
    document.add_paragraph("以上内容仅为样张，不含真实业务数据。")

    section = document.sections[0]
    section.header.is_linked_to_previous = False
    section.header.paragraphs[0].text = "内部资料 · 请勿外传"
    section.footer.is_linked_to_previous = False
    section.footer.paragraphs[0].text = "第 1 页 共 3 页"

    target = FIXTURES / "docx_rich.docx"
    document.save(target)
    return target


def build_docx_minimal() -> Path:
    document = Document()
    paragraph = document.add_paragraph("只有一个段落的极简文档。")
    paragraph.runs[0].font.size = Pt(11)
    target = FIXTURES / "docx_minimal.docx"
    document.save(target)
    return target


# --------------------------------------------------------------------------- #
# XLSX
# --------------------------------------------------------------------------- #
def build_xlsx_rich() -> Path:
    workbook = Workbook()

    sales = workbook.active
    sales.title = "销售数据"
    sales["A1"] = "二零二六年第一季度销售额统计表"
    sales["A1"].font = Font(bold=True, size=14)
    sales["A1"].alignment = Alignment(horizontal="center")
    sales.merge_cells("A1:E1")

    headers = ("产品名称", "单价", "数量", "金额", "上架日期")
    for index, header in enumerate(headers, start=1):
        cell = sales.cell(row=2, column=index, value=header)
        cell.font = Font(bold=True)

    rows = (
        ("无线键盘", 299.0, 12, datetime(2026, 1, 15)),
        ("静音鼠标", 159.0, 30, datetime(2026, 1, 20)),
        ("显示器支架", 480.0, 8, datetime(2026, 2, 3)),
    )
    for offset, (name, price, qty, day) in enumerate(rows):
        row = 3 + offset
        sales.cell(row=row, column=1, value=name)
        sales.cell(row=row, column=2, value=price)
        sales.cell(row=row, column=3, value=qty)
        sales.cell(row=row, column=4, value=f"=B{row}*C{row}")
        date_cell = sales.cell(row=row, column=5, value=day)
        date_cell.number_format = "yyyy-mm-dd"
    # row 6 is deliberately left blank so empty rows are exercised.
    sales.cell(row=7, column=1, value="备注")
    sales.cell(row=7, column=2, value=REMARK)
    sales.cell(row=8, column=4, value="=SUM(D3:D5)")
    sales.cell(row=8, column=5, value="合计")
    for column in range(1, 6):
        sales.column_dimensions[get_column_letter(column)].width = 22

    people = workbook.create_sheet("人员名单")
    people_headers = ("姓名", "部门", "入职日期", "职级")
    for index, header in enumerate(people_headers, start=1):
        people.cell(row=1, column=index, value=header)
    people_rows = (
        ("张伟", "研发中心", datetime(2023, 5, 8), "高级工程师"),
        ("李娜", "产品设计", datetime(2024, 2, 19), "产品经理"),
        ("王强", "质量保障", datetime(2022, 9, 1), "测试主管"),
        ("陈静", "数据分析", datetime(2025, 3, 10), "数据工程师"),
        ("刘洋", "研发中心", datetime(2021, 11, 22), "技术专家"),
    )
    for offset, values in enumerate(people_rows, start=2):
        for column, value in enumerate(values, start=1):
            cell = people.cell(row=offset, column=column, value=value)
            if isinstance(value, datetime):
                cell.number_format = "yyyy-mm-dd"

    notes = workbook.create_sheet("备注说明")
    notes["A1"] = LONG_TEXT_A
    notes.merge_cells("A1:D1")
    notes["A1"].alignment = Alignment(wrap_text=True, vertical="top")
    notes["A3"] = LONG_TEXT_B
    notes["A3"].alignment = Alignment(wrap_text=True, vertical="top")

    target = FIXTURES / "xlsx_rich.xlsx"
    workbook.save(target)
    return target


def build_xlsx_minimal() -> Path:
    workbook = Workbook()
    sheet = workbook.active
    sheet.title = "单页"
    sheet["A1"] = "唯一单元格"
    target = FIXTURES / "xlsx_minimal.xlsx"
    workbook.save(target)
    return target


# --------------------------------------------------------------------------- #
# PPTX
# --------------------------------------------------------------------------- #
def build_pptx_rich() -> Path:
    presentation = Presentation()

    first = presentation.slides.add_slide(presentation.slide_layouts[0])
    first.shapes.title.text = "信息世界产品路线图"
    first.placeholders[1].text = "二零二六年第一季度技术评审"

    second = presentation.slides.add_slide(presentation.slide_layouts[1])
    second.shapes.title.text = "本季度目标"
    body = second.placeholders[1].text_frame
    body.text = "完成核心解析链路重构"
    for line in (
        "接入中文全文检索并验证召回",
        "修复多端同步的冲突合并缺陷",
        "补齐文档、表格、演示文稿的回归样张",
        "把解析失败收敛到稳定错误码",
    ):
        paragraph = body.add_paragraph()
        paragraph.text = line
        paragraph.level = 0
    second.notes_slide.notes_text_frame.text = "讲稿：先讲目标，再讲风险，控制在十分钟以内。"

    third = presentation.slides.add_slide(presentation.slide_layouts[5])
    third.shapes.title.text = "风险与应对"
    table_shape = third.shapes.add_table(
        2, 3, PptxInches(1), PptxInches(2), PptxInches(6), PptxInches(1.4)
    )
    table = table_shape.table
    table_headers = ("风险", "影响", "应对")
    table_values = ("解析库过于年轻", "读取覆盖度不足", "手写兜底抽取")
    for column, value in enumerate(table_headers):
        table.cell(0, column).text = value
        table.cell(0, column).text_frame.paragraphs[0].runs[0].font.size = PptxPt(20)
    for column, value in enumerate(table_values):
        table.cell(1, column).text = value
    third.notes_slide.notes_text_frame.text = (
        "讲稿：演示文稿解析优先考虑手写兜底，不要把里程碑压在零版本依赖上。"
    )

    target = FIXTURES / "pptx_rich.pptx"
    presentation.save(target)
    return target


def build_pptx_minimal() -> Path:
    presentation = Presentation()
    slide = presentation.slides.add_slide(presentation.slide_layouts[5])
    slide.shapes.title.text = "单页演示文稿"
    target = FIXTURES / "pptx_minimal.pptx"
    presentation.save(target)
    return target


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if FIXTURES.exists():
        shutil.rmtree(FIXTURES)
    FIXTURES.mkdir(parents=True, exist_ok=True)

    rich_docx = build_docx_rich()
    build_docx_minimal()
    _truncate(rich_docx, FIXTURES / "docx_broken.docx")

    rich_xlsx = build_xlsx_rich()
    build_xlsx_minimal()
    _truncate(rich_xlsx, FIXTURES / "xlsx_broken.xlsx")

    rich_pptx = build_pptx_rich()
    build_pptx_minimal()
    _truncate(rich_pptx, FIXTURES / "pptx_broken.pptx")

    print("name                       bytes")
    for path in sorted(FIXTURES.iterdir()):
        print(f"{path.name:<26} {path.stat().st_size:>7}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
