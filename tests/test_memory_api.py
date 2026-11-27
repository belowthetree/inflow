"""API/IPC boundary tests for persistent memory (S4).

Coverage:

* every fixed memory operation is public, invocable and JSON-safe;
* unknown/invalid parameters fail with stable errors before any write;
* explicit entry points record exactly one behaviour event each, only while
  collection is enabled, with the right subject and ``promotion_eligible``;
* ``action_id`` replay is idempotent and a capture failure never fails the
  already-committed user action;
* the IPC whitelist matches the fixed contract, ``RemoteApplicationAPI``
  mirrors every method, and a real ``ApplicationAPI`` roundtrips through
  ``CoreDispatcher``.
"""

from __future__ import annotations

import json
import time
from typing import Any

from infoworld.api import ApplicationAPI
from infoworld.api.application import _PUBLIC_OPERATIONS
from infoworld.domain.errors import MemoryActionConflictError
from infoworld.ipc.application import RemoteApplicationAPI
from infoworld.ipc.protocol import (
    INVALID_PARAMS,
    CoreDispatcher,
    _APP_METHODS,
)
from infoworld.storage import SCHEMA_VERSION

_TOKEN = "m" * 48

_MEMORY_OPERATIONS = frozenset(
    {
        "memory_get_overview",
        "memory_get_composition",
        "memory_get_completeness",
        "memory_list_demands",
        "memory_find",
        "memory_read",
        "memory_upsert",
        "memory_feedback",
        "memory_forget",
        "memory_rebuild",
        "memory_status",
        "memory_request_confirmation",
        "memory_list_audit",
        "get_memory_settings",
        "update_memory_settings",
    }
)

#: Methods whose pull-based behaviour event the API must record.
_CAPTURE_METHODS_WITH_ACTION_ID = frozenset(
    {
        "capture_text",
        "capture_file",
        "capture_url",
        "update_item",
        "get",
        "search",
        "search_details",
        "search_hybrid",
        "ask",
        "agent_ask",
        "agent_start",
    }
)

_EXPECTED_IPC_WHITELIST: dict[str, tuple[set[str], set[str]]] = {
    "memory_get_overview": ({"read_mode", "audience", "as_of"}, set()),
    "memory_get_composition": (
        {"dimension", "from_time", "to_time", "include_deleted", "audience"},
        set(),
    ),
    "memory_get_completeness": (
        {"expectation", "include_items", "limit", "audience"},
        set(),
    ),
    "memory_list_demands": ({"windows", "limit", "audience"}, set()),
    "memory_find": (
        {
            "kind",
            "status",
            "origin",
            "intent",
            "query",
            "subject",
            "pinned",
            "derived",
            "limit",
            "cursor",
            "audience",
        },
        set(),
    ),
    "memory_read": ({"ref", "offset", "limit", "audience"}, {"ref"}),
    "memory_upsert": (
        {
            "kind",
            "title",
            "content",
            "intent",
            "subject",
            "entry_id",
            "expected_revision",
            "actor",
        },
        {"kind", "title", "content"},
    ),
    "memory_feedback": (
        {"entry_id", "action", "expected_revision"},
        {"entry_id", "action", "expected_revision"},
    ),
    "memory_forget": (
        {"entry_id", "expected_revision", "confirmation_token"},
        {"entry_id", "expected_revision", "confirmation_token"},
    ),
    "memory_rebuild": (
        {"mode", "include_forgotten", "suppression_id", "confirmation_token"},
        set(),
    ),
    "memory_status": (set(), set()),
    "get_memory_settings": (set(), set()),
    "update_memory_settings": ({"settings"}, {"settings"}),
    "memory_request_confirmation": (
        {"operation", "target_id", "expected_revision"},
        {"operation"},
    ),
    "memory_list_audit": ({"limit", "operation"}, set()),
}


# ----------------------------------------------------------------------
# Helpers
# ----------------------------------------------------------------------
def _rows(api: ApplicationAPI, sql: str, params: tuple[Any, ...] = ()) -> list[dict]:
    with api._service.memory.database.read() as conn:
        return [dict(row) for row in conn.execute(sql, params).fetchall()]


def _events(api: ApplicationAPI) -> list[dict[str, Any]]:
    return _rows(
        api,
        "SELECT * FROM memory_events ORDER BY occurred_at, created_at, id",
    )


def _events_by_action(api: ApplicationAPI) -> dict[str, dict[str, Any]]:
    return {row["action_id"]: row for row in _events(api)}


def _event_counts(api: ApplicationAPI) -> dict[str, int]:
    counts: dict[str, int] = {}
    for row in _events(api):
        key = str(row["event_type"])
        counts[key] = counts.get(key, 0) + 1
    return counts


def _enable_collection(api: ApplicationAPI) -> None:
    payload = api.update_memory_settings({"demand_collection_enabled": True})
    assert payload["demand_collection_enabled"] is True


def _set_store_query_text(api: ApplicationAPI, enabled: bool) -> None:
    payload = api.update_memory_settings({"store_query_text": enabled})
    assert payload["store_query_text"] is enabled


def _dispatch(
    dispatcher: CoreDispatcher,
    method: str,
    params: dict[str, Any] | None = None,
    *,
    request_id: int = 1,
) -> dict[str, Any]:
    payload = {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": method,
        "params": params or {},
        "infoworld_token": _TOKEN,
    }
    return dispatcher.handle_frame(
        json.dumps(payload, ensure_ascii=False).encode("utf-8")
    ).response


class _RecordingClient:
    """Minimal ``CoreClient`` stand-in that records forwarded RPCs."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, dict[str, Any]]] = []

    def request(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        self.calls.append((method, dict(params)))
        return {"method": method, "params": dict(params)}


def _wait_agent_run(api: ApplicationAPI, run_id: str, timeout: float = 10.0) -> dict:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        payload = api.agent_events(run_id)
        if payload.get("done"):
            return payload
        time.sleep(0.02)
    raise AssertionError(f"agent run {run_id} did not finish before the deadline")


# ----------------------------------------------------------------------
# 1. Public operations and invoke() availability
# ----------------------------------------------------------------------
def test_memory_operations_are_public_and_invocable(tmp_path) -> None:
    assert _MEMORY_OPERATIONS <= _PUBLIC_OPERATIONS

    with ApplicationAPI(tmp_path / "data") as api:
        first = api.invoke(
            "memory_upsert",
            kind="note",
            title="Alpha memory",
            content="Alpha body for the memory API",
        )
        assert first["ok"] is True, first
        entry_id = first["data"]["entry_id"]
        assert first["data"]["revision"] == 1

        found = api.invoke("memory_find", query="Alpha memory")
        assert found["ok"] is True
        assert found["data"]["count"] == 1
        ref = found["data"]["entries"][0]["ref"]

        issued = api.invoke(
            "memory_request_confirmation",
            operation="memory_forget",
            target_id=entry_id,
            expected_revision=1,
        )
        assert issued["ok"] is True
        token = issued["data"]["confirmation_token"]

        second = api.invoke(
            "memory_upsert",
            kind="preference",
            title="Short answers",
            content="Prefer bullet points",
        )
        assert second["ok"] is True
        second_id = second["data"]["entry_id"]

        calls: list[tuple[str, dict[str, Any]]] = [
            ("memory_get_overview", {}),
            ("memory_get_composition", {}),
            ("memory_get_completeness", {"include_items": False}),
            ("memory_list_demands", {}),
            ("memory_find", {"query": "Alpha memory"}),
            ("memory_read", {"ref": ref}),
            (
                "memory_feedback",
                {"entry_id": second_id, "action": "pin", "expected_revision": 1},
            ),
            (
                "memory_forget",
                {
                    "entry_id": entry_id,
                    "expected_revision": 1,
                    "confirmation_token": token,
                },
            ),
            ("memory_rebuild", {"mode": "current"}),
            ("memory_status", {}),
            ("memory_list_audit", {"limit": 5}),
            ("get_memory_settings", {}),
            ("update_memory_settings", {"settings": {"half_life_days": 14}}),
        ]
        seen = {"memory_upsert", "memory_request_confirmation"}
        for operation, kwargs in calls:
            result = api.invoke(operation, **kwargs)
            assert result["ok"] is True, (operation, result)
            # Every payload must cross the JSON boundary as-is.
            json.dumps(result["data"], ensure_ascii=False)
            seen.add(operation)
        assert seen == _MEMORY_OPERATIONS

        overview = api.invoke("memory_get_overview")["data"]
        assert overview["read_mode"] == "snapshot"
        assert overview["state"] == "bootstrap"
        assert overview["coverage"]["state"] == "partial"


def test_memory_invalid_parameters_are_structured(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        cases: list[tuple[str, dict[str, Any], str]] = [
            ("memory_get_overview", {"read_mode": "auto"}, "read_mode"),
            (
                "memory_get_composition",
                {"from_time": "not-a-time"},
                "from_time",
            ),
            ("memory_get_completeness", {"limit": -1}, "limit"),
            ("memory_list_demands", {"windows": [1]}, "windows"),
            ("memory_find", {"limit": 500}, "limit"),
            ("memory_rebuild", {"mode": "everything"}, "mode"),
            (
                "memory_request_confirmation",
                {"operation": "memory_forget"},
                "target_id",
            ),
            ("update_memory_settings", {"settings": {}}, "settings"),
        ]
        for operation, kwargs, field in cases:
            result = api.invoke(operation, **kwargs)
            assert result["ok"] is False, (operation, result)
            assert result["error"]["details"]["field"] == field, (
                operation,
                result,
            )

        # An actor other than the trusted user cannot write memory.
        spoofed = api.invoke(
            "memory_upsert",
            kind="note",
            title="Spoofed",
            content="Must not be written",
            actor="agent",
        )
        assert spoofed["ok"] is False
        assert spoofed["error"]["code"] == "validation_error"
        assert spoofed["error"]["details"]["field"] == "actor"
        assert api.memory_find()["count"] == 0

        # A malformed ref keeps its own stable code.
        bad_ref = api.invoke("memory_read", ref="iwmem1.not-a-ref")
        assert bad_ref["ok"] is False
        assert bad_ref["error"]["code"] == "memory_invalid_ref"

        # Unknown and missing arguments are rejected before the call.
        unknown = api.invoke("memory_status", bogus=True)
        assert unknown["ok"] is False
        assert unknown["error"]["code"] == "validation_error"
        assert unknown["error"]["details"]["field"] == "params"

        missing = api.invoke("memory_read")
        assert missing["ok"] is False
        assert missing["error"]["code"] == "validation_error"
        assert missing["error"]["details"]["field"] == "params"


# ----------------------------------------------------------------------
# 2. Explicit entry-point behaviour capture
# ----------------------------------------------------------------------
def test_collection_disabled_records_no_behaviour_events(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_text("alpha body", title="Alpha")
        api.update_item(
            captured["item_id"], expected_revision=1, title="Alpha updated"
        )
        assert api.get(captured["item_id"])["id"] == captured["item_id"]
        assert api.search("alpha")["count"] == 1
        assert api.ask("alpha")["status"] in {"answered", "no_answer"}

        assert _events(api) == []


def test_enabled_collection_records_one_event_per_explicit_action(
    tmp_path,
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        captured = api.capture_text(
            "alpha body for the memory API", title="Alpha"
        )
        item_id = captured["item_id"]
        api.update_item(item_id, expected_revision=1, title="Alpha updated")
        assert api.get(item_id)["id"] == item_id
        assert api.search("alpha")["count"] == 1
        assert api.ask("alpha")["status"] in {"answered", "no_answer"}
        api.agent_ask("alpha", session_id="sess-memory-api")

        events = _events(api)
        assert len(events) == 6
        # The agent's internal info_search/info_ask tools must not add events.
        assert _event_counts(api) == {
            "capture": 1,
            "update": 1,
            "open": 1,
            "search": 1,
            "ask": 2,
        }
        # Free-text queries are not persisted while store_query_text is off.
        assert all(row["query_text"] is None for row in events)
        assert all(int(row["is_counted"]) == 1 for row in events)
        assert all(int(row["promotion_eligible"]) == 1 for row in events if row["event_type"] != "open")

        by_type: dict[str, list[dict[str, Any]]] = {}
        for row in events:
            by_type.setdefault(str(row["event_type"]), []).append(row)

        for event_type, intent in (
            ("capture", "capture"),
            ("update", "organize"),
            ("open", "retrieve"),
        ):
            event = by_type[event_type][0]
            assert event["intent"] == intent
            assert event["subject_type"] == "item"
            assert event["subject_id"] == item_id
            assert json.loads(event["subject_json"]) == [
                {"type": "item", "value": item_id}
            ]
        assert int(by_type["open"][0]["promotion_eligible"]) == 0

        # No explicit filter means no stable subject for retrieve actions.
        for event_type in ("search", "ask"):
            event = by_type[event_type][0]
            assert event["intent"] == "retrieve"
            assert event["subject_type"] == "unknown"
            assert event["subject_id"] is None

        sessions = sorted(
            str(row["session_id"])
            for row in by_type["ask"]
            if row["session_id"] is not None
        )
        assert sessions == ["sess-memory-api"]


def test_search_and_ask_explicit_filters_become_subject_filters(
    tmp_path,
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.capture_text("filtered alpha body", title="Filtered")

        api.search("alpha", item_type="note", action_id="search-note")
        api.search_hybrid(
            "alpha",
            item_type="note",
            category="work",
            tags=["alpha-tag"],
            action_id="hybrid-filters",
        )
        api.ask(
            "alpha?",
            item_type="note",
            category="work",
            tags=["alpha-tag"],
            action_id="ask-filters",
        )

        events = _events_by_action(api)
        expected = {"search-note", "hybrid-filters", "ask-filters"}
        assert expected <= set(events)
        selected = {key: events[key] for key in expected}

        single = selected["search-note"]
        assert single["subject_type"] == "primary_type"
        assert single["subject_id"] == "note"
        assert json.loads(single["subject_json"]) == [
            {"type": "primary_type", "value": "note"}
        ]

        for action_id in ("hybrid-filters", "ask-filters"):
            event = selected[action_id]
            assert event["subject_type"] == "category"
            assert event["subject_id"] == "work"
            assert json.loads(event["subject_json"]) == [
                {"type": "category", "value": "work"},
                {"type": "primary_type", "value": "note"},
                {"type": "tag", "value": "alpha-tag"},
            ]


def test_action_id_reuse_is_idempotent(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.capture_text("idempotent alpha body", title="Idempotent")

        first = api.search("alpha", action_id="replayed-action")
        second = api.search("alpha", action_id="replayed-action")
        assert first["count"] == second["count"] == 1

        events = _events(api)
        assert [row["action_id"] for row in events].count(
            "replayed-action"
        ) == 1
        assert len(events) == 2  # capture + the single replayed search

        # Reusing the id for a different payload is a capture-only conflict:
        # the user search still succeeds and no second event is stored.
        third = api.search("idempotent", action_id="replayed-action")
        assert third["count"] == 1
        assert len(_events(api)) == 2


def test_agent_ask_internal_tools_do_not_capture_extra_events(
    tmp_path,
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.capture_text("agent alpha body", title="Agent Alpha")

        payload = api.agent_ask(
            "agent alpha", session_id="sess-agent-only", action_id="agent-action"
        )
        assert payload["session_id"] == "sess-agent-only"

        events = _events(api)
        agent_events = [row for row in events if row["action_id"] == "agent-action"]
        assert len(agent_events) == 1
        assert agent_events[0]["event_type"] == "ask"
        assert agent_events[0]["session_id"] == "sess-agent-only"
        # ``agent_ask`` goes through the tool registry, not ApplicationAPI.search.
        assert _event_counts(api).get("search", 0) == 0


def test_agent_start_records_one_explicit_ask_event(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.capture_text("agent alpha start body", title="Agent Alpha")

        started = api.agent_start(
            "agent alpha",
            mode="deterministic",
            session_id="sess-agent-start",
            action_id="agent-start-action",
        )
        _wait_agent_run(api, started["run_id"])

        events = _events_by_action(api)
        recorded = events["agent-start-action"]
        assert recorded["event_type"] == "ask"
        assert recorded["intent"] == "retrieve"
        assert recorded["session_id"] == "sess-agent-start"
        # Only the top-level user action is captured, not the agent's tools.
        assert {row["event_type"] for row in events.values()} == {
            "capture",
            "ask",
        }


def test_capture_failure_never_fails_the_user_action(
    tmp_path, monkeypatch
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        captured = api.capture_text(
            "resilient alpha body", title="Resilient"
        )
        assert _event_counts(api) == {"capture": 1}

        def explode(*args, **kwargs):
            raise RuntimeError("behaviour capture backend is down")

        monkeypatch.setattr(api._service.memory, "record_event", explode)

        found = api.search("resilient")
        assert found["count"] == 1
        assert found["results"][0]["item_id"] == captured["item_id"]

        again = api.capture_text("still captured despite capture failure")
        assert again["item_id"]
        assert _event_counts(api) == {"capture": 1}


def test_conflicting_action_id_is_swallowed_as_capture_error(
    tmp_path, monkeypatch
) -> None:
    """A domain conflict from record_event is exactly the swallowed class."""

    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.capture_text("conflict alpha body", title="Conflict")
        api.search("alpha", action_id="conflict-action")

        def conflict(*args, **kwargs):
            raise MemoryActionConflictError(
                "the same action_id was replayed with a different payload"
            )

        monkeypatch.setattr(api._service.memory, "record_event", conflict)
        result = api.search("alpha", action_id="conflict-action")
        assert result["count"] == 1


# ----------------------------------------------------------------------
# 3. IPC contract: whitelist, remote adapter, dispatcher roundtrip
# ----------------------------------------------------------------------
def test_ipc_memory_whitelist_matches_the_fixed_contract() -> None:
    assert set(_EXPECTED_IPC_WHITELIST) == _MEMORY_OPERATIONS
    for method, (allowed, required) in _EXPECTED_IPC_WHITELIST.items():
        spec = _APP_METHODS[method]
        assert spec.operation == method
        assert spec.allowed == frozenset(allowed), method
        assert spec.required == frozenset(required), method

    for method in _CAPTURE_METHODS_WITH_ACTION_ID:
        spec = _APP_METHODS[method]
        assert "action_id" in spec.allowed, method
        assert "action_id" not in spec.required, method


def test_remote_application_api_exposes_every_memory_method(tmp_path) -> None:
    for method in _MEMORY_OPERATIONS:
        assert callable(getattr(RemoteApplicationAPI, method, None)), method

    client = _RecordingClient()
    remote = RemoteApplicationAPI(client, tmp_path)
    remote.memory_get_overview()
    remote.memory_upsert("note", "Title", "Body", subject=[
        {"type": "tag", "value": "work"}
    ])
    remote.memory_read("iwmem1.ref")
    remote.memory_feedback("entry-id", "pin", 1)
    remote.memory_request_confirmation(
        "memory_forget", target_id="entry-id", expected_revision=1
    )
    remote.update_memory_settings({"half_life_days": 14})
    remote.memory_status()
    remote.get_memory_settings()

    methods = [call[0] for call in client.calls]
    assert methods == [
        "memory_get_overview",
        "memory_upsert",
        "memory_read",
        "memory_feedback",
        "memory_request_confirmation",
        "update_memory_settings",
        "memory_status",
        "get_memory_settings",
    ]
    by_method = {method: params for method, params in client.calls}
    assert by_method["memory_upsert"]["actor"] is None
    assert by_method["memory_feedback"] == {
        "entry_id": "entry-id",
        "action": "pin",
        "expected_revision": 1,
    }
    assert by_method["update_memory_settings"] == {
        "settings": {"half_life_days": 14}
    }
    # IPC has no audience field for this method; the local default is omitted.
    assert by_method["memory_request_confirmation"] == {
        "operation": "memory_forget",
        "target_id": "entry-id",
        "expected_revision": 1,
    }


def test_ipc_dispatch_memory_roundtrip(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        dispatcher = CoreDispatcher(api, _TOKEN)

        status = _dispatch(dispatcher, "memory_status")
        assert "result" in status, status
        assert status["result"]["schema_version"] == SCHEMA_VERSION

        settings = _dispatch(dispatcher, "get_memory_settings")
        assert settings["result"]["demand_collection_enabled"] is False
        assert settings["result"]["defaults"] is True

        empty = _dispatch(dispatcher, "memory_find", {"limit": 5})
        assert empty["result"]["count"] == 0

        created = _dispatch(
            dispatcher,
            "memory_upsert",
            {"kind": "note", "title": "RPC memory", "content": "RPC body"},
        )
        assert "result" in created, created
        assert created["result"]["status"] == "active"

        found = _dispatch(
            dispatcher, "memory_find", {"query": "RPC memory"}
        )
        assert found["result"]["count"] == 1
        ref = found["result"]["entries"][0]["ref"]

        read = _dispatch(dispatcher, "memory_read", {"ref": ref})
        assert read["result"]["current"] is True
        assert read["result"]["content"] == "RPC body"

        # Missing/unknown parameters are rejected by the IPC whitelist.
        missing = _dispatch(dispatcher, "memory_read", {})
        assert missing["error"]["code"] == INVALID_PARAMS
        assert missing["error"]["data"]["details"]["field"] == "ref"

        unknown = _dispatch(
            dispatcher, "memory_find", {"query": "RPC", "bogus": 1}
        )
        assert unknown["error"]["code"] == INVALID_PARAMS

        no_params = _dispatch(dispatcher, "memory_status", {"bogus": 1})
        assert no_params["error"]["code"] == INVALID_PARAMS

        for method, params, field in (
            ("memory_upsert", {"kind": "note", "title": "t"}, "content"),
            (
                "memory_feedback",
                {"entry_id": created["result"]["entry_id"], "action": "pin"},
                "expected_revision",
            ),
            (
                "memory_forget",
                {"entry_id": created["result"]["entry_id"], "expected_revision": 1},
                "confirmation_token",
            ),
            ("memory_request_confirmation", {}, "operation"),
        ):
            result = _dispatch(dispatcher, method, params)
            assert result["error"]["code"] == INVALID_PARAMS, (method, result)
            assert result["error"]["data"]["details"]["field"] == field


# ----------------------------------------------------------------------
# 4. Privacy: query text only lands when explicitly opted in
# ----------------------------------------------------------------------
def test_query_text_is_only_stored_after_explicit_opt_in(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _enable_collection(api)
        api.search("ephemeral alpha query", action_id="search-no-store")
        stored = _events_by_action(api)["search-no-store"]
        assert stored["query_text"] is None

        _set_store_query_text(api, True)
        api.search("durable alpha query", action_id="search-stored")
        stored = _events_by_action(api)["search-stored"]
        assert stored["query_text"] == "durable alpha query"
        # Storing the query forces the strictest local policy.
        assert stored["security_level"] == "private"
        assert stored["cloud_policy"] == "local_only"
