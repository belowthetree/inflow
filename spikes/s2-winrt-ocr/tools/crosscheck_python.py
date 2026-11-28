"""Cross-check the *existing* Python OCR adapter on the same fixture.

The Rust spike and the production Python core both go through
``Windows.Media.Ocr``. If one of them fails where the other succeeds, the
difference is in the adapter (file access, apartment, language), not in WinRT —
so this script exists to keep the two results comparable.

Usage (from ``spikes/s2-winrt-ocr``)::

    ..\\..\\.venv\\Scripts\\python.exe tools\\crosscheck_python.py

It imports ``infoworld.parsing.windows_ocr`` from the repository ``src`` tree,
so it exercises the real ``WindowsOcrEngine`` (and its CJK space cleaner), not a
reimplementation.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "src"))

FIXTURE = Path(__file__).resolve().parent.parent / "fixtures" / "zh_text.png"


def main() -> int:
    from infoworld.parsing.windows_ocr import WindowsOcrEngine

    engine = WindowsOcrEngine()
    print(f"available     = {engine.available()}")
    print(f"describe      = {engine.describe()}")

    data = FIXTURE.read_bytes()
    print(f"fixture       = {FIXTURE} ({len(data)} bytes)")

    try:
        text = engine.recognize(data)
    except Exception as exc:  # noqa: BLE001 - report whatever the adapter raises
        print(f"recognize     = FAILED {type(exc).__name__}")
        print(f"  message: {exc}")
        code = getattr(exc, "code", None)
        print(f"  code   : {code}")
        return 1

    print("recognize     = OK")
    print("----- python OCR text -----")
    print(text)
    print("---------------------------")
    # The Windows console mangles UTF-8; dump the exact text so it can be diffed
    # against the Rust output without relying on console encoding.
    dump = Path(sys.argv[1]) if len(sys.argv) > 1 else None
    if dump is not None:
        dump.write_text(text, encoding="utf-8")
        print(f"wrote {dump}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
