"""Scan the legacy Python core for stable error-code literals.

Patterns, per the M0 delivery contract:
  * ``default_code = "..."``   (class-level default of an exception)
  * ``code="..."``             (keyword argument at a raise site)

``error_code="..."`` (job-result codes stored in the jobs table) is NOT a
raise-site code and is reported separately for the audit trail only.

Usage (from the repository root)::

    python crates/inflow-domain/tools/scan_codes.py .
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(sys.argv[1]).resolve()
SRC = ROOT / "src" / "inflow"

DEF_RE = re.compile(r"default_code\s*=\s*[\"']([^\"']+)[\"']")
CODE_RE = re.compile(r"(?<![A-Za-z0-9_])code\s*=\s*[\"']([^\"']+)[\"']")
ERRCODE_RE = re.compile(r"(?<![A-Za-z0-9_])error_code\s*=\s*[\"']([^\"']+)[\"']")

hits: dict[str, list[tuple[str, int, str]]] = {}
err_codes: dict[str, list[tuple[str, int, str]]] = {}

for path in sorted(SRC.rglob("*.py")):
    rel = path.relative_to(ROOT).as_posix()
    for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        for regex, bucket in ((DEF_RE, hits), (CODE_RE, hits), (ERRCODE_RE, err_codes)):
            # Strip ``error_code=`` matches out of the plain ``code=`` pattern:
            # the negative lookbehind above already prevents that overlap,
            # but ``error_code`` contains ``code`` so we guard explicitly.
            if regex is CODE_RE and "error_code" in line:
                stripped = line.replace("error_code", "ERRORKW")
            else:
                stripped = line
            for code in regex.findall(stripped):
                bucket.setdefault(code, []).append((rel, lineno, line.strip()))

print(json.dumps(
    {
        "source_root": str(SRC),
        "total_distinct_codes": len(hits),
        "codes": {k: v for k, v in sorted(hits.items())},
        "job_error_codes": {k: v for k, v in sorted(err_codes.items())},
    },
    ensure_ascii=False,
    indent=2,
))
