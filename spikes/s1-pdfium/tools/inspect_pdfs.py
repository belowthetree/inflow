"""Inspect candidate PDFs for text-layer quality before choosing S1 fixtures.

Run with the project venv:
  E:\\Project\\InfoWorld\\.venv\\Scripts\\python.exe tools\\inspect_pdfs.py <pdf>...
"""

from __future__ import annotations

import re
import sys

from pypdf import PdfReader

CJK_RE = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff]")


def describe(path: str) -> None:
    print("=" * 100)
    print(path)
    try:
        reader = PdfReader(path)
    except Exception as exc:  # noqa: BLE001 - diagnostic script
        print(f"  ERROR: {type(exc).__name__}: {exc}")
        return

    print(f"  pages: {len(reader.pages)}")
    total_chars = 0
    total_cjk = 0
    all_text: list[str] = []
    for index, page in enumerate(reader.pages[:20]):
        try:
            text = page.extract_text() or ""
        except Exception as exc:  # noqa: BLE001
            print(f"  page {index}: ERROR {type(exc).__name__}: {exc}")
            continue
        cjk = len(CJK_RE.findall(text))
        total_chars += len(text)
        total_cjk += cjk
        all_text.append(text)
        if index < 5:
            print(
                f"  page {index}: chars={len(text)} cjk={cjk} "
                f"fffd={text.count(chr(0xFFFD))} sample={text[:120]!r}"
            )
    joined = "".join(all_text)
    print(f"  first-20-pages: chars={total_chars} cjk={total_cjk}")
    print(f"  joined sample: {joined[:300]!r}")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print(__doc__)
        raise SystemExit(2)
    for arg in sys.argv[1:]:
        describe(arg)
