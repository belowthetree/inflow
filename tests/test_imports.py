"""Import-order regression tests.

The IPC client depends on ``infoworld.runtime.connection``, which imports
``infoworld.ipc.errors``.  Eager package imports used to create a cycle for
callers that imported the runtime modules first.  Each entry point must remain
importable in a fresh interpreter.
"""

from __future__ import annotations

import subprocess
import sys

import pytest


@pytest.mark.parametrize(
    "module",
    [
        "infoworld.runtime.connection",
        "infoworld.runtime.acl",
        "infoworld.runtime.core",
        "infoworld.ipc.client",
        "infoworld.ipc.server",
        "infoworld.cli",
        "infoworld.mcp_server",
    ],
)
def test_module_imports_in_a_fresh_interpreter(module: str) -> None:
    completed = subprocess.run(
        [sys.executable, "-c", f"import {module}"],
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert completed.returncode == 0, completed.stderr
