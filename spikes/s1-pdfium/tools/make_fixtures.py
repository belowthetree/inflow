"""Generates the S1 PDF fixtures (no private data).

Outputs, relative to the spike directory:
  fixtures/zh-text-25p.pdf   Chromium-printed Chinese text-layer PDF, 25 pages
  fixtures/zh-scanned-1p.pdf Image-only PDF (no text layer) made by rasterizing page 1

The real-world Chinese PDF found on this machine is *not* copied here because it
contains personal data; see README.md.

Requires:
  * Microsoft Edge (headless printing)
  * the project venv with pypdfium2 + Pillow
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

import pypdfium2 as pdfium
from PIL import Image

SPIKE = Path(__file__).resolve().parent.parent
FIXTURES = SPIKE / "fixtures"
PAGES = 25

EDGE_CANDIDATES = [
    Path(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
    Path(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
]

PARAGRAPHS = [
    "本文档用于验证 pdfium 对中文 PDF 的文本抽取与页面渲染能力，"
    "覆盖中文标点、数字、英文缩写与多段排版。",
    "离线知识库需要稳定地读取中文文本层，并在本地完成检索与归档，"
    "不应依赖任何云端服务。",
    "页面渲染用于生成缩略图与扫描版回退，要求位图尺寸与页面物理尺寸、"
    "分辨率之间的换算关系正确。",
    "这一段包含较长的中文句子，用来检查字符顺序是否与阅读顺序一致，"
    "同时检查是否出现替换字符或典型的乱码组合。",
    "技术验证的结论只有两种：通过，或者更换方案；不允许用恒真断言掩盖失败。",
    "信息世界 InfoWorld 的解析链路会同时处理 PDF、Office、图片与音频，"
    "PDF 是其中风险最高的格式之一。",
]


def build_html() -> str:
    sections = []
    for page in range(1, PAGES + 1):
        paragraphs = "\n".join(f"<p>{text}</p>" for text in PARAGRAPHS)
        sections.append(
            f"""<section class="page">
  <h1>信息世界 技术验证</h1>
  <p class="marker">IW-PAGE-{page:02d}</p>
  {paragraphs}
  <p class="footer">第 {page} 页 / 共 {PAGES} 页</p>
</section>"""
        )
    return f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>InfoWorld S1 中文 PDF 样张</title>
<style>
  @page {{ size: A4; margin: 18mm 16mm; }}
  html, body {{ margin: 0; padding: 0; }}
  body {{ font-family: "Microsoft YaHei", "SimSun", sans-serif; font-size: 12pt; line-height: 1.7; }}
  h1 {{ font-size: 20pt; margin: 0 0 4mm 0; }}
  p {{ margin: 0 0 3mm 0; text-align: justify; }}
  .marker {{ font-size: 10pt; color: #444; }}
  .footer {{ margin-top: 8mm; font-size: 10pt; color: #666; }}
  section.page {{ page-break-after: always; }}
  section.page:last-child {{ page-break-after: auto; }}
</style>
</head>
<body>
{chr(10).join(sections)}
</body>
</html>
"""


def find_edge() -> Path:
    for candidate in EDGE_CANDIDATES:
        if candidate.exists():
            return candidate
    raise SystemExit("Microsoft Edge not found; cannot print the Chinese fixture")


def main() -> int:
    FIXTURES.mkdir(parents=True, exist_ok=True)
    html_path = FIXTURES / "zh-text-25p.html"
    pdf_path = FIXTURES / "zh-text-25p.pdf"
    html_path.write_text(build_html(), encoding="utf-8")

    with tempfile.TemporaryDirectory(prefix="iw-s1-edge-") as profile:
        subprocess.run(
            [
                str(find_edge()),
                "--headless=new",
                "--disable-gpu",
                "--no-first-run",
                "--no-pdf-header-footer",
                "--run-all-compositor-stages-before-draw",
                "--virtual-time-budget=5000",
                f"--user-data-dir={profile}",
                f"--print-to-pdf={pdf_path}",
                html_path.as_uri(),
            ],
            check=True,
        )

    doc = pdfium.PdfDocument(str(pdf_path))
    print(f"text fixture: {len(doc)} pages")

    bitmap = doc[0].render(scale=150 / 72)
    image = bitmap.to_pil().convert("RGB")
    scanned_path = FIXTURES / "zh-scanned-1p.pdf"
    image.save(scanned_path, "PDF", resolution=150.0)
    print(f"scanned fixture: {image.size[0]}x{image.size[1]} px")

    # The HTML source is reproducible from this script; do not keep a duplicate.
    html_path.unlink()
    return 0


if __name__ == "__main__":
    sys.exit(main())
