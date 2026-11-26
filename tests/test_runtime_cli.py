"""CLI core lifecycle tests against a real named-pipe core."""

from __future__ import annotations

import json
import threading
import time
from pathlib import Path

from infoworld.cli import EXIT_OK, EXIT_USAGE, main


def _wait_for_file(path: Path, *, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            return
        time.sleep(0.02)
    raise AssertionError(f"{path.name} was not created before the deadline")


def _json_out(capsys) -> dict:
    captured = capsys.readouterr()
    return json.loads(captured.out)


def _json_err(capsys) -> dict:
    captured = capsys.readouterr()
    return json.loads(captured.err)


def test_core_status_never_starts_a_core(tmp_path: Path, capsys) -> None:
    data_dir = tmp_path / "data"
    rc = main(
        ["--data-dir", str(data_dir), "--json", "core", "status"]
    )
    assert rc == 1
    error = _json_err(capsys)
    assert error["ok"] is False
    assert error["error"]["code"] == "core_not_running"
    assert not (data_dir / "runtime" / "core.json").exists()


def test_core_serve_status_stop_roundtrip(tmp_path: Path, capsys) -> None:
    data_dir = tmp_path / "data"
    connection_file = data_dir / "runtime" / "core.json"
    result: list[int] = []

    def serve() -> None:
        result.append(main(["--data-dir", str(data_dir), "core", "serve"]))

    thread = threading.Thread(target=serve, name="cli-core-serve", daemon=True)
    thread.start()
    try:
        _wait_for_file(connection_file)

        rc = main(
            ["--data-dir", str(data_dir), "--json", "core", "status"]
        )
        assert rc == EXIT_OK
        status = _json_out(capsys)["data"]
        assert status["protocol_version"] == 1
        assert status["scheduler"]["running"] is True

        # Destructive stop must be explicitly confirmed.
        rc = main(
            ["--data-dir", str(data_dir), "--json", "core", "stop"]
        )
        assert rc == EXIT_USAGE
        assert _json_err(capsys)["error"]["code"] == "confirmation_required"
        assert connection_file.exists()
        assert (
            main(["--data-dir", str(data_dir), "--json", "core", "status"])
            == EXIT_OK
        )
        capsys.readouterr()

        rc = main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "core",
                "stop",
                "--yes",
            ]
        )
        assert rc == EXIT_OK
        assert _json_out(capsys)["data"] == {"stopping": True}
    finally:
        thread.join(10.0)
        if thread.is_alive():  # pragma: no cover - cleanup safety
            raise AssertionError("core serve did not stop")

    assert result == [EXIT_OK]
    assert not connection_file.exists()
