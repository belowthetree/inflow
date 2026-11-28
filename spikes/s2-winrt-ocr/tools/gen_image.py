"""Generate the Chinese OCR fixture for the S2 WinRT spike.

Renders two known lines of text with a system Chinese font so the Rust test can
assert on exact substrings. The expected strings are duplicated in
``tests/ocr.rs`` as ``LINE_ONE`` / ``LINE_TWO``; keep the two files in sync.

Usage (from ``spikes/s2-winrt-ocr``)::

    ..\\..\\.venv\\Scripts\\python.exe tools\\gen_image.py

The script is deterministic: same font + same size => same pixels, so the
committed fixture can be regenerated and diffed.
"""

from __future__ import annotations

import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

# Fonts are tried in order; every candidate carries Chinese glyphs. Microsoft
# YaHei (msyh.ttc) is the default UI font on zh-CN Windows 11 and gives the
# cleanest OCR result at large sizes.
FONT_CANDIDATES = (
    (r"C:\Windows\Fonts\msyh.ttc", 0),
    (r"C:\Windows\Fonts\msyhbd.ttc", 0),
    (r"C:\Windows\Fonts\simhei.ttf", None),
    (r"C:\Windows\Fonts\simsun.ttc", 0),
)

# Fixture geometry. Windows OCR needs roughly 30 px of glyph height to be
# reliable; 64 px leaves a wide margin, and the padding keeps descenders away
# from the crop.
WIDTH, HEIGHT = 1400, 360
FONT_SIZE = 64
MARGIN_X, LINE_ONE_Y, LINE_TWO_Y = 60, 70, 210

LINE_ONE = "信息管家：本地优先的个人知识库"
LINE_TWO = "OCR 验证 2026 Version 1.0"


def load_font() -> ImageFont.FreeTypeFont:
    for path, index in FONT_CANDIDATES:
        candidate = Path(path)
        if not candidate.is_file():
            continue
        try:
            if index is None:
                return ImageFont.truetype(str(candidate), FONT_SIZE)
            return ImageFont.truetype(str(candidate), FONT_SIZE, index=index)
        except OSError:
            continue
    raise SystemExit(
        "no Chinese TrueType font found; tried: "
        + ", ".join(path for path, _ in FONT_CANDIDATES)
    )


def main(argv: list[str]) -> int:
    root = Path(__file__).resolve().parent.parent
    target = Path(argv[1]) if len(argv) > 1 else root / "fixtures" / "zh_text.png"
    target.parent.mkdir(parents=True, exist_ok=True)

    font = load_font()
    image = Image.new("RGB", (WIDTH, HEIGHT), "white")
    draw = ImageDraw.Draw(image)
    draw.text((MARGIN_X, LINE_ONE_Y), LINE_ONE, font=font, fill="black")
    draw.text((MARGIN_X, LINE_TWO_Y), LINE_TWO, font=font, fill="black")
    image.save(target, format="PNG", optimize=True)

    print(f"wrote {target} ({target.stat().st_size} bytes)")
    print(f"line1 = {LINE_ONE}")
    print(f"line2 = {LINE_TWO}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
