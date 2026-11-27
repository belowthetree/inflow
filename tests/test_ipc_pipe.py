"""Real Windows named-pipe integration tests for the resident core.

Every test uses a temporary data directory and a random contract-compatible
pipe name, so it never touches a real user core.  No test replaces the pipe
with a mock: a separate process/thread really listens on ``\\\\.\\pipe\\...``.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
import time
import uuid
from contextlib import contextmanager
from pathlib import Path
from typing import Iterator

import pytest

from infoworld.ipc.client import CoreClient, exchange_raw_bytes
from infoworld.ipc.errors import (
    CoreAlreadyRunningError,
    CoreClientError,
    CoreConnectionFileError,
    PipeClosedError,
    PipeTimeoutError,
)
from infoworld.ipc.pipe import NamedPipeConnection
from infoworld.ipc.protocol import (
    APPLICATION_ERROR,
    INVALID_PARAMS,
    MAX_FRAME_BYTES,
    PARSE_ERROR,
)
from infoworld.rag import http
from infoworld.runtime.connection import (
    CoreConnectionInfo,
    read_connection_file,
    write_connection_file,
)
from infoworld.runtime.core import CoreService


def _pipe_name() -> str:
    return rf"\\.\pipe\infoworld-{uuid.uuid4().hex[:16]}"


def _wait_until(predicate, *, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("condition was not met before the test deadline")


@contextmanager
def _running_core(
    data_dir: Path, **kwargs
) -> Iterator[tuple[CoreService, threading.Thread]]:
    kwargs.setdefault("pipe_name", _pipe_name())
    kwargs.setdefault("worker_interval", 0.05)
    service = CoreService(data_dir, **kwargs)
    thread = threading.Thread(
        target=service.serve_forever,
        name="test-core-serve",
        daemon=True,
    )
    thread.start()
    try:
        _wait_until(lambda: service.started)
        if not thread.is_alive():  # pragma: no cover - start failure
            raise AssertionError("core serve thread exited during startup")
        yield service, thread
    finally:
        service.stop()
        thread.join(10.0)


def _client(data_dir: Path, **kwargs) -> CoreClient:
    kwargs.setdefault("timeout", 3.0)
    return CoreClient.from_data_dir(str(data_dir), **kwargs)


def _frame(body: bytes) -> bytes:
    return len(body).to_bytes(4, "big") + body


def _raw_exchange(info: CoreConnectionInfo, outgoing: bytes) -> dict:
    body = exchange_raw_bytes(info.pipe_name, outgoing, timeout=3.0)
    return json.loads(body.decode("utf-8"))


def _wait_for_job(client: CoreClient, job_id: str, *, timeout: float = 10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        job = client.request("get_job", {"job_id": job_id})
        if job["status"] in {"succeeded", "failed", "cancelled"}:
            return job
        time.sleep(0.05)
    raise AssertionError(f"job {job_id} did not finish before the deadline")


def _wait_for_agent_run(
    client: CoreClient, run_id: str, *, timeout: float = 10.0
) -> dict:
    cursor = 0
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        page = client.request(
            "agent_events", {"run_id": run_id, "cursor": cursor}
        )
        cursor = page["cursor"]
        if page["done"]:
            return page["result"]
        time.sleep(0.02)
    raise AssertionError(f"agent run {run_id} did not finish before the deadline")


def test_pipe_ping_capture_search_and_status(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)

        assert client.ping() == {"pong": True, "protocol_version": 1}
        captured = client.request(
            "capture_text",
            {"text": "resident core named pipe", "title": "Pipe Note"},
        )
        assert captured["item"]["title"] == "Pipe Note"

        found = client.request("search", {"query": "resident"})
        assert found["count"] == 1
        assert found["results"][0]["item_id"] == captured["item_id"]

        listed = client.request("list", {"limit": 10})
        assert listed["count"] == 1

        status = client.status()
        assert status["protocol_version"] == 1
        assert status["pid"] > 0
        assert status["scheduler"]["running"] is True
        assert status["jobs"]["succeeded"] == 0
        assert status["jobs"]["queued"] == 0
        assert "token" not in json.dumps(status)


def test_background_worker_processes_file_without_process_jobs(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    source = tmp_path / "background.txt"
    source.write_text(
        "the resident scheduler parses this file automatically",
        encoding="utf-8",
    )
    with _running_core(data_dir):
        client = _client(data_dir)
        captured = client.request("capture_file", {"path": str(source)})
        assert captured["job_id"]

        job = _wait_for_job(client, captured["job_id"])
        assert job["status"] == "succeeded", job.get("error_message")

        detail = client.request("get", {"item_id": captured["item_id"]})
        assert len(detail["documents"]) == 1
        assert "resident scheduler" in detail["documents"][0]["canonical_text"]

        found = client.request("search", {"query": "automatically"})
        assert found["count"] == 1
        assert found["results"][0]["item_id"] == captured["item_id"]

        # No request ever called process_jobs; the worker thread did the work.
        status = client.status()
        assert status["jobs"]["succeeded"] >= 1


def test_bad_token_unknown_method_and_invalid_params(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        wrong = _client(data_dir, token="x" * 48)
        with pytest.raises(CoreClientError) as denied:
            wrong.ping()
        assert denied.value.rpc_code == -32001
        assert denied.value.code == "unauthorized"
        real_token = read_connection_file(data_dir).token
        assert str(denied.value) != real_token
        assert real_token not in str(denied.value)

        client = _client(data_dir)
        with pytest.raises(CoreClientError) as unknown:
            client.request("not.a.real.method")
        assert unknown.value.rpc_code == -32601
        assert unknown.value.code == "method_not_found"

        with pytest.raises(CoreClientError) as missing:
            client.request("capture_text", {})
        assert missing.value.rpc_code == -32602
        assert missing.value.code == "invalid_params"
        assert missing.value.details.get("field") == "text"

        with pytest.raises(CoreClientError) as extra:
            client.request(
                "capture_text", {"text": "ok", "unknown": "value"}
            )
        assert extra.value.rpc_code == -32602

        # The internal worker entry point is not exposed to ordinary desktop
        # core instances even though it is part of the transport whitelist.
        with pytest.raises(CoreClientError) as hidden:
            client.request("process_jobs", {})
        assert hidden.value.rpc_code == -32601


@pytest.mark.parametrize(
    ("name", "outgoing", "expected_data_code"),
    [
        ("invalid_json", _frame(b"{not json"), "invalid_json"),
        ("non_standard_constant", _frame(b'{"x": NaN}'), "invalid_json"),
        ("invalid_utf8", _frame(b"\xff\xfe"), "invalid_encoding"),
        ("zero_length", (0).to_bytes(4, "big"), "empty_frame"),
        (
            "oversized",
            (MAX_FRAME_BYTES + 1).to_bytes(4, "big"),
            "frame_too_large",
        ),
    ],
)
def test_malformed_and_oversized_frames_are_rejected(
    tmp_path: Path, name: str, outgoing: bytes, expected_data_code: str
) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        info = read_connection_file(data_dir)
        response = _raw_exchange(info, outgoing)
        assert response["jsonrpc"] == "2.0"
        assert response["id"] is None
        assert response["error"]["code"] == PARSE_ERROR
        assert response["error"]["data"]["code"] == expected_data_code
        assert "Traceback" not in json.dumps(response)
        assert info.token not in json.dumps(response)


def test_connection_file_has_contract_fields_and_no_temp_files(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        path = data_dir / "runtime" / "core.json"
        raw = json.loads(path.read_text(encoding="utf-8"))
        assert set(raw) == {
            "protocol_version",
            "pipe_name",
            "token",
            "pid",
            "started_at",
        }
        assert raw["protocol_version"] == 1
        assert len(raw["token"]) >= 32
        assert raw["pipe_name"].startswith("\\\\.\\pipe\\infoworld-")
        assert raw["started_at"]
        assert CoreConnectionInfo.from_dict(raw) == read_connection_file(
            data_dir
        )
        assert list((data_dir / "runtime").glob(".core.*.tmp")) == []


def test_second_instance_is_rejected_and_first_stays_healthy(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        before = read_connection_file(data_dir)
        second = CoreService(data_dir, pipe_name=_pipe_name())
        with pytest.raises(CoreAlreadyRunningError):
            second.start()
        after = read_connection_file(data_dir)
        assert after.token == before.token
        assert _client(data_dir).ping()["pong"] is True


def test_silent_connection_is_closed_by_read_timeout(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir, read_timeout=0.2):
        info = read_connection_file(data_dir)
        connection = NamedPipeConnection.open(info.pipe_name, timeout=3.0)
        try:
            with pytest.raises((PipeClosedError, PipeTimeoutError)):
                connection.read_exact(4, timeout=2.0)
        finally:
            connection.close()
        # The core continues serving after rejecting the slow client.
        assert _client(data_dir).ping()["pong"] is True


def test_shutdown_replies_then_removes_file_and_stops_accepting(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir) as (service, thread):
        client = _client(data_dir)
        with pytest.raises(CoreClientError) as unconfirmed:
            client.request("core.shutdown", {})
        assert unconfirmed.value.code == "confirmation_required"
        assert service.started is True

        assert client.shutdown() == {"stopping": True}

        _wait_until(lambda: not service.started)
        thread.join(5.0)
        assert not thread.is_alive()
        assert not (data_dir / "runtime" / "core.json").exists()

        with pytest.raises(CoreConnectionFileError) as missing:
            _client(data_dir)
        assert missing.value.code == "core_not_running"


def test_restart_keeps_documents_and_does_not_duplicate_jobs(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    source = tmp_path / "reopen.txt"
    source.write_text("one durable document after restart", encoding="utf-8")

    with _running_core(data_dir) as (service, thread):
        client = _client(data_dir)
        first_info = read_connection_file(data_dir)
        captured = client.request("capture_file", {"path": str(source)})
        job = _wait_for_job(client, captured["job_id"])
        assert job["status"] == "succeeded"
        item_id = captured["item_id"]
        assert client.shutdown() == {"stopping": True}
        _wait_until(lambda: not service.started)
        thread.join(5.0)

    with _running_core(data_dir) as (service, thread):
        second_info = read_connection_file(data_dir)
        assert second_info.token != first_info.token
        client = _client(data_dir)
        detail = client.request("get", {"item_id": item_id})
        assert len(detail["documents"]) == 1
        jobs = client.request("list_jobs", {"item_id": item_id})
        assert jobs["count"] == 1
        assert jobs["jobs"][0]["status"] == "succeeded"
        # Give the scheduler several intervals; it must not add a document
        # or a second job for the same revision.
        time.sleep(0.25)
        assert len(client.request("get", {"item_id": item_id})["documents"]) == 1
        assert client.request("list_jobs", {"item_id": item_id})["count"] == 1
        client.shutdown()
        _wait_until(lambda: not service.started)
        thread.join(5.0)


def test_stale_connection_file_is_replaced_under_instance_lock(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    stale = CoreConnectionInfo(
        protocol_version=1,
        pipe_name=_pipe_name(),
        token="z" * 48,
        pid=999_999,
        started_at="2026-01-01T00:00:00.000000+00:00",
    )
    write_connection_file(data_dir, stale)
    with _running_core(data_dir):
        fresh = read_connection_file(data_dir)
        assert fresh.token != stale.token
        assert fresh.pid != stale.pid
        assert _client(data_dir).ping()["pong"] is True


def test_crash_then_restart_does_not_duplicate_documents(
    tmp_path: Path,
) -> None:
    data_dir = tmp_path / "data"
    source = tmp_path / "crash.txt"
    source.write_text("durable text survives an abrupt core exit", encoding="utf-8")
    project_root = Path(__file__).resolve().parents[1]
    environment = os.environ.copy()
    environment["PYTHONPATH"] = os.pathsep.join(
        filter(
            None,
            [
                str(project_root / "src"),
                environment.get("PYTHONPATH", ""),
            ],
        )
    )
    process = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "infoworld.cli",
            "--data-dir",
            str(data_dir),
            "core",
            "serve",
        ],
        cwd=str(project_root),
        env=environment,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        _wait_until(lambda: (data_dir / "runtime" / "core.json").exists())
        client = _client(data_dir)
        captured = client.request("capture_file", {"path": str(source)})
        job = _wait_for_job(client, captured["job_id"])
        assert job["status"] == "succeeded"
        item_id = captured["item_id"]

        # Abrupt process death: no shutdown response, no connection-file
        # cleanup, and the OS releases the byte-range lock.
        process.kill()
        process.wait(10.0)
    finally:
        if process.poll() is None:  # pragma: no cover - cleanup safety
            process.kill()
            process.wait(10.0)
        if process.stderr is not None:
            process.stderr.close()

    with _running_core(data_dir) as (service, thread):
        client = _client(data_dir)
        detail = client.request("get", {"item_id": item_id})
        assert len(detail["documents"]) == 1
        jobs = client.request("list_jobs", {"item_id": item_id})
        assert jobs["count"] == 1
        assert jobs["jobs"][0]["status"] == "succeeded"
        time.sleep(0.25)
        assert len(client.request("get", {"item_id": item_id})["documents"]) == 1
        assert client.request("list_jobs", {"item_id": item_id})["count"] == 1
        client.shutdown()
        _wait_until(lambda: not service.started)
        thread.join(5.0)


def test_concurrent_clients_are_served(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir, max_connections=4):
        results: list[dict] = []
        errors: list[BaseException] = []

        def call() -> None:
            try:
                results.append(_client(data_dir).ping())
            except BaseException as exc:  # pragma: no cover - failure path
                errors.append(exc)

        threads = [threading.Thread(target=call) for _ in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(10.0)
        assert errors == []
        assert len(results) == 8
        assert all(result["pong"] is True for result in results)


@pytest.mark.skipif(os.name != "nt", reason="Windows synchronous pipe client")
def test_synchronous_rust_style_client_interoperates(tmp_path: Path) -> None:
    """Use blocking CreateFile/ReadFile/WriteFile like the Rust desktop client."""

    import ctypes
    from ctypes import wintypes

    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        info = read_connection_file(data_dir)
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateFileW.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        kernel32.CreateFileW.restype = wintypes.HANDLE
        kernel32.WriteFile.argtypes = [
            wintypes.HANDLE,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.c_void_p,
        ]
        kernel32.WriteFile.restype = wintypes.BOOL
        kernel32.ReadFile.argtypes = kernel32.WriteFile.argtypes
        kernel32.ReadFile.restype = wintypes.BOOL
        kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        kernel32.CloseHandle.restype = wintypes.BOOL

        handle = kernel32.CreateFileW(
            info.pipe_name,
            0x80000000 | 0x40000000,
            0,
            None,
            3,
            0,  # Rust std::fs::File does not request FILE_FLAG_OVERLAPPED.
            None,
        )
        invalid = ctypes.c_void_p(-1).value
        assert handle and handle != invalid, ctypes.get_last_error()
        try:
            request_id = uuid.uuid4().hex
            body = json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "method": "ping",
                    "params": {},
                    "infoworld_token": info.token,
                },
                separators=(",", ":"),
            ).encode("utf-8")
            frame = len(body).to_bytes(4, "big") + body
            outgoing = ctypes.create_string_buffer(frame, len(frame))
            completed = wintypes.DWORD(0)
            assert kernel32.WriteFile(
                handle,
                outgoing,
                len(outgoing.raw),
                ctypes.byref(completed),
                None,
            )

            header = ctypes.create_string_buffer(4)
            assert kernel32.ReadFile(
                handle, header, 4, ctypes.byref(completed), None
            )
            response_length = int.from_bytes(header.raw, "big")
            assert 0 < response_length <= MAX_FRAME_BYTES
            response_body = ctypes.create_string_buffer(response_length)
            assert kernel32.ReadFile(
                handle,
                response_body,
                response_length,
                ctypes.byref(completed),
                None,
            )
            response = json.loads(response_body.raw.decode("utf-8"))
            assert response["id"] == request_id
            assert response["result"] == {"pong": True, "protocol_version": 1}
        finally:
            kernel32.CloseHandle(handle)

def test_pipe_rag_ask_update_and_vector_status(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)
        captured = client.request(
            "capture_text",
            {
                "text": "核心 RAG 管道测试：预算由财务部门确认，向量检索用于召回。",
                "title": "管道 RAG",
            },
        )
        item_id = captured["item_id"]

        hybrid = client.request(
            "search_hybrid", {"query": "预算", "mode": "hybrid"}
        )
        assert hybrid["mode"] == "hybrid"
        assert hybrid["count"] >= 1
        assert hybrid["hits"][0]["item_id"] == item_id
        assert hybrid["degraded"] is False

        answer = client.request("ask", {"question": "预算由谁确认？"})
        assert answer["status"] == "answered"
        assert answer["mode"] == "extractive"
        assert answer["citations"]
        assert answer["citations"][0]["item_id"] == item_id

        rag = client.request("rag_status", {})
        assert rag["vector_index"]["usable"] is True
        assert rag["embedding"]["provider"] == "local_hashing"
        assert '"api_key"' not in json.dumps(rag)

        vector = client.request("vector_index_status", {})
        assert vector["chunk_count"] >= 1
        assert vector["pending_chunks"] == 0

        updated = client.request(
            "update_item",
            {
                "item_id": item_id,
                "expected_revision": 1,
                "title": "更新后的管道 RAG",
                "tags": ["RAG", "预算"],
            },
        )
        assert updated["revision"] == 2
        assert updated["item"]["title"] == "更新后的管道 RAG"

        found = client.request("search_hybrid", {"query": "更新后的管道"})
        assert found["count"] >= 1
        assert found["hits"][0]["title"] == "更新后的管道 RAG"

        with pytest.raises(CoreClientError) as conflict:
            client.request(
                "update_item",
                {
                    "item_id": item_id,
                    "expected_revision": 1,
                    "title": "冲突",
                },
            )
        assert conflict.value.code == "revision_conflict"
        assert (
            client.request("get", {"item_id": item_id})["current_revision"]
            == 2
        )

        agent = client.request(
            "agent_ask",
            {"question": "预算由谁确认？", "mode": "deterministic"},
        )
        assert agent["mode"] == "deterministic"
        assert agent["status"] == "answered"
        assert [step["name"] for step in agent["tool_trace"]] == [
            "info_search",
            "info_ask",
        ]

        audit = client.request("agent_audit", {"limit": 10})
        assert audit["count"] >= 2
        assert {entry["tool"] for entry in audit["entries"]} >= {
            "info_search",
            "info_ask",
        }
        # Leaving the context manager stops the core cleanly.


def test_pipe_list_models_reads_draft_endpoint_without_persisting(
    tmp_path: Path, monkeypatch
) -> None:
    calls: list[dict] = []
    probe_posts: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers})
        return {"data": [{"id": "pipe-model-a"}, {"id": "pipe-model-b"}]}

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        probe_posts.append({"url": url, "headers": headers, "payload": payload})
        return {"choices": [{"message": {"content": "pong"}}]}

    monkeypatch.setattr(http, "get_json", fake_get)
    monkeypatch.setattr(http, "post_json", fake_post)
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)
        result = client.request(
            "list_models",
            {
                "settings": {
                    "provider": "openai_compatible",
                    "base_url": "https://draft.example/v1",
                    "api_key": "pipe-draft-secret",
                }
            },
        )

        assert result == {
            "provider": "openai_compatible",
            "models": ["pipe-model-a", "pipe-model-b"],
        }
        assert calls[0]["url"] == "https://draft.example/v1/models"
        assert calls[0]["headers"]["Authorization"] == "Bearer pipe-draft-secret"
        assert "pipe-draft-secret" not in json.dumps(result)

        probe = client.request(
            "test_model",
            {
                "settings": {
                    "provider": "openai_compatible",
                    "model": "pipe-model-a",
                    "base_url": "https://draft.example/v1",
                    "api_key": "pipe-draft-secret",
                }
            },
        )
        assert probe == {
            "provider": "openai_compatible",
            "model": "pipe-model-a",
            "reply": "pong",
        }
        assert probe_posts[0]["url"] == "https://draft.example/v1/chat/completions"

        # Discovery is read-only: the resident core keeps its offline settings.
        current = client.request("get_model_settings", {})
        assert current == {
            "active_provider": "",
            "available": False,
            "providers": [],
        }
        assert "pipe-draft-secret" not in json.dumps(current)


def test_pipe_model_providers_round_trip_keys_and_rpc_errors(
    tmp_path: Path, monkeypatch
) -> None:
    list_calls: list[dict] = []
    probe_calls: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        list_calls.append({"url": url, "headers": dict(headers or {})})
        return {"data": [{"id": "pipe-model-a"}]}

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        probe_calls.append({"url": url, "headers": dict(headers or {})})
        return {"choices": [{"message": {"content": "pong"}}]}

    monkeypatch.setattr(http, "get_json", fake_get)
    monkeypatch.setattr(http, "post_json", fake_post)
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)
    secret = "pipe-provider-secret-that-must-not-leak"
    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)
        saved = client.request(
            "save_model_providers",
            {
                "settings": {
                    "providers": [
                        {
                            "id": "go",
                            "kind": "opencode_go",
                            "model": "deepseek-v4.1-flash",
                        },
                        {
                            "id": "local",
                            "kind": "ollama",
                            "model": "qwen2.5",
                        },
                    ],
                    "active_provider": "local",
                }
            },
        )
        assert saved["active_provider"] == "local"
        assert [entry["id"] for entry in saved["providers"]] == ["go", "local"]

        keyed = client.request(
            "update_model_provider_key",
            {"settings": {"provider_id": "go", "api_key": secret}},
        )
        assert keyed["providers"][0]["api_key_source"] == "store"
        assert keyed["providers"][0]["api_key_configured"] is True
        assert secret not in json.dumps(keyed)

        # The nested DTO round-trips through the pipe unchanged.
        assert client.request("get_model_settings", {}) == keyed

        # Discovery/test use the provider-specific stored key.
        client.request(
            "list_models",
            {
                "settings": {
                    "provider_id": "go",
                }
            },
        )
        assert list_calls[-1]["url"] == (
            "https://opencode.ai/inference/go/openai/v1/models"
        )
        assert list_calls[-1]["headers"]["Authorization"] == f"Bearer {secret}"

        probed = client.request(
            "test_model", {"settings": {"provider_id": "go"}}
        )
        assert probed == {
            "provider": "opencode_go",
            "model": "deepseek-v4.1-flash",
            "reply": "pong",
        }
        assert probe_calls[-1]["headers"]["Authorization"] == f"Bearer {secret}"
        assert secret not in json.dumps(probed)

        # Deleting a provider clears only its own credential.
        trimmed = client.request(
            "save_model_providers",
            {
                "settings": {
                    "providers": [
                        {"id": "local", "kind": "ollama", "model": "qwen2.5"}
                    ],
                    "active_provider": "local",
                }
            },
        )
        assert [entry["id"] for entry in trimmed["providers"]] == ["local"]
        entries = json.loads(
            (data_dir / "secrets.json").read_text(encoding="utf-8")
        )["secrets"]
        assert "llm_api_key:go" not in entries

        # Validation failures cross the pipe as scrubbed structured errors.
        with pytest.raises(CoreClientError) as invalid:
            client.request(
                "save_model_providers",
                {
                    "settings": {
                        "providers": [
                            {
                                "id": "go",
                                "kind": "opencode_go",
                                "api_key": secret,
                            }
                        ],
                        "active_provider": "go",
                    }
                },
            )
        assert invalid.value.code == "validation_error"
        assert invalid.value.details["field"] == "provider"
        assert secret not in str(invalid.value)
        assert secret not in json.dumps(invalid.value.details)

        with pytest.raises(CoreClientError) as mismatch:
            client.request(
                "save_model_providers",
                {
                    "settings": {
                        "providers": [
                            {"id": "local", "kind": "ollama", "model": "qwen2.5"}
                        ],
                        "active_provider": "go",
                    }
                },
            )
        assert mismatch.value.code == "validation_error"
        assert mismatch.value.details["field"] == "active_provider"

        # The superseded single-provider RPC is no longer part of the protocol.
        with pytest.raises(CoreClientError) as legacy:
            client.request("update_model_settings", {"settings": {}})
        assert legacy.value.code == "method_not_found"


def test_pipe_agent_streaming_round_trip(tmp_path: Path) -> None:
    """Poll a real streaming run through the named pipe, then cancel errors."""

    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)
        captured = client.request(
            "capture_text",
            {
                "text": "项目预算由财务部门确认，金额是一千元。",
                "title": "流式预算",
            },
        )

        started = client.request(
            "agent_start",
            {"question": "项目预算由谁确认？", "mode": "deterministic"},
        )
        assert set(started) == {"run_id", "session_id"}
        assert started["run_id"].startswith("run-")
        assert started["session_id"].startswith("agent-")
        run_id = started["run_id"]

        cursor = 0
        events: list[dict] = []
        page: dict = {}
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            page = client.request(
                "agent_events", {"run_id": run_id, "cursor": cursor}
            )
            assert page["run_id"] == run_id
            cursor = page["cursor"]
            events.extend(page["events"])
            if page["done"]:
                break
            time.sleep(0.02)
        else:  # pragma: no cover - failure path
            raise AssertionError("streaming agent run did not finish")

        result = page["result"]
        assert result["mode"] == "deterministic"
        assert result["status"] == "answered"
        assert result["session_id"] == started["session_id"]
        assert result["citations"][0]["item_id"] == captured["item_id"]
        assert [event["type"] for event in events] == [
            "tool",
            "tool",
            "tool",
            "tool",
            "text",
        ]
        assert events[0] == {
            "type": "tool",
            "phase": "start",
            "name": "info_search",
        }
        assert events[1]["ok"] is True
        assert events[-1]["text"] == result["answer"]
        assert cursor == len(events)
        # Reusing an old cursor never duplicates events.
        assert client.request(
            "agent_events", {"run_id": run_id, "cursor": cursor}
        )["events"] == []

        assert client.request("agent_cancel", {"run_id": run_id}) == {
            "cancelled": False
        }

        with pytest.raises(CoreClientError) as missing:
            client.request("agent_events", {"run_id": "run-missing"})
        assert missing.value.rpc_code == APPLICATION_ERROR
        assert missing.value.code == "agent_run_not_found"
        assert missing.value.details["run_id"] == "run-missing"

        with pytest.raises(CoreClientError) as invalid:
            client.request("agent_start", {"question": "   "})
        assert invalid.value.code == "validation_error"
        assert invalid.value.details["field"] == "question"

        # The existing non-streaming entry point is untouched by streaming.
        agent = client.request(
            "agent_ask",
            {"question": "项目预算由谁确认？", "mode": "deterministic"},
        )
        assert agent["status"] == "answered"
        assert [step["name"] for step in agent["tool_trace"]] == [
            "info_search",
            "info_ask",
        ]


def test_pipe_agent_history_round_trip(tmp_path: Path) -> None:
    """Streaming runs persist history that the pipe reads back and continues."""

    data_dir = tmp_path / "data"
    with _running_core(data_dir):
        client = _client(data_dir)
        captured = client.request(
            "capture_text",
            {
                "text": "项目预算由财务部门确认，金额是一千元。",
                "title": "历史预算",
            },
        )
        question = "项目预算由谁确认？"
        started = client.request(
            "agent_start", {"question": question, "mode": "deterministic"}
        )
        session_id = started["session_id"]
        result = _wait_for_agent_run(client, started["run_id"])
        assert result["status"] == "answered"

        listed = client.request("list_agent_sessions", {"limit": 1})
        assert listed["total"] == 1
        summary = listed["sessions"][0]
        assert summary["session_id"] == session_id
        assert summary["title"] == question
        assert summary["message_count"] == 2
        assert summary["updated_at"].endswith("+00:00")

        detail = client.request(
            "get_agent_session", {"session_id": session_id}
        )
        assert detail["session_id"] == session_id
        assert [message["role"] for message in detail["messages"]] == [
            "user",
            "agent",
        ]
        assert detail["messages"][0]["content"] == question
        assert detail["messages"][1]["content"] == result["answer"]
        assert detail["messages"][1]["status"] == "answered"
        assert detail["messages"][1]["mode"] == "deterministic"
        assert (
            detail["messages"][1]["citations"][0]["item_id"]
            == captured["item_id"]
        )
        json.dumps(detail, ensure_ascii=False, allow_nan=False)

        # Continuing the loaded conversation appends to the same session.
        follow_up = client.request(
            "agent_start",
            {
                "question": "预算是多少？",
                "session_id": session_id,
                "mode": "deterministic",
            },
        )
        assert follow_up["session_id"] == session_id
        _wait_for_agent_run(client, follow_up["run_id"])
        detail = client.request(
            "get_agent_session", {"session_id": session_id}
        )
        assert [message["role"] for message in detail["messages"]] == [
            "user",
            "agent",
            "user",
            "agent",
        ]
        assert detail["messages"][2]["content"] == "预算是多少？"
        assert (
            client.request("list_agent_sessions", {})["sessions"][0][
                "message_count"
            ]
            == 4
        )

        with pytest.raises(CoreClientError) as missing:
            client.request(
                "get_agent_session", {"session_id": "agent-missing"}
            )
        assert missing.value.rpc_code == APPLICATION_ERROR
        assert missing.value.code == "agent_session_not_found"
        assert missing.value.details["session_id"] == "agent-missing"

        with pytest.raises(CoreClientError) as invalid:
            client.request("list_agent_sessions", {"limit": 0})
        assert invalid.value.code == "validation_error"
        assert invalid.value.details["field"] == "limit"

        with pytest.raises(CoreClientError) as extra:
            client.request(
                "get_agent_session",
                {"session_id": session_id, "offset": 0},
            )
        assert extra.value.rpc_code == INVALID_PARAMS
