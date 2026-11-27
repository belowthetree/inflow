"""Tests for the real InfoService-backed agent tools."""

from __future__ import annotations

import json

import pytest

from infoworld.agent import AgentAuditStore, AgentPolicy, ToolContext
from infoworld.agent.tools import build_info_tools
from infoworld.services import InfoService

NOTE_TEXT = (
    "# Project Budget\n"
    "Project budget is 1000 dollars. Deadline is May."
)
ITEM_TITLE = "Budget Plan"

ITEM_SUBSET_KEYS = {
    "id",
    "title",
    "primary_type",
    "category",
    "format",
    "tags",
    "summary",
    "current_revision",
    "security_level",
    "cloud_policy",
    "created_at",
    "updated_at",
    "deleted_at",
}

HIT_KEYS = {
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "primary_type",
    "category",
    "tags",
    "snippet",
    "score",
    "source_locator",
    "fts_rank",
    "vector_rank",
    "vector_similarity",
}

CITATION_KEYS = {
    "index",
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "source_locator",
    "snippet",
}

JOB_KEYS = {
    "id",
    "type",
    "status",
    "progress",
    "attempts",
    "error_code",
    "error_message",
    "item_id",
    "item_title",
    "updated_at",
}


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


@pytest.fixture
def item(service):
    return service.capture_text(NOTE_TEXT, title=ITEM_TITLE)


@pytest.fixture
def context() -> ToolContext:
    return ToolContext(session_id="tools-session")


@pytest.fixture
def policy() -> AgentPolicy:
    return AgentPolicy()


@pytest.fixture
def registry(service):
    return build_info_tools(service)


@pytest.fixture
def write_registry(service):
    return build_info_tools(service, allow_writes=True)


@pytest.fixture
def write_policy() -> AgentPolicy:
    return AgentPolicy(
        allowed_scopes=frozenset({"info:read", "info:write"}),
        allow_writes=True,
    )


# ----------------------------------------------------------------------
# Registration and risk gating
# ----------------------------------------------------------------------
def test_read_registry_exposes_only_read_tools(registry) -> None:
    assert registry.names() == (
        "info_search",
        "info_get",
        "info_ask",
        "info_job_status",
    )
    for name in registry.names():
        spec = registry.get(name)
        assert spec is not None
        assert spec.risk == "read"
        assert spec.scopes == frozenset({"info:read"})


def test_read_registry_rejects_write_tools(registry, context, policy) -> None:
    result = registry.invoke(
        "info_capture", {"text": "must not be written"}, context=context, policy=policy
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "tool_not_found"


def test_write_registry_registers_risk_gated_tools(write_registry) -> None:
    assert write_registry.names() == (
        "info_search",
        "info_get",
        "info_ask",
        "info_job_status",
        "info_capture",
        "info_update",
    )
    capture = write_registry.get("info_capture")
    update = write_registry.get("info_update")
    assert capture is not None and capture.risk == "low_write"
    assert capture.scopes == frozenset({"info:write"})
    assert update is not None and update.risk == "high_write"
    assert update.scopes == frozenset({"info:write"})


def test_write_tools_respect_policy(
    write_registry, context, item, policy
) -> None:
    # Read-only scope set: the tool exists but its scope is not granted.
    denied_scope = write_registry.invoke(
        "info_capture",
        {"text": "nope"},
        context=context,
        policy=policy,
    )
    assert denied_scope["ok"] is False
    assert denied_scope["error"]["code"] == "scope_not_allowed"
    assert denied_scope["error"]["details"]["required_scopes"] == ["info:write"]

    # Scope granted but writes disabled: rejected before the handler runs.
    denied_write = write_registry.invoke(
        "info_capture",
        {"text": "nope"},
        context=context,
        policy=AgentPolicy(
            allowed_scopes=frozenset({"info:read", "info:write"})
        ),
    )
    assert denied_write["ok"] is False
    assert denied_write["error"]["code"] == "write_not_allowed"
    assert denied_write["error"]["details"]["risk"] == "low_write"


# ----------------------------------------------------------------------
# info_search
# ----------------------------------------------------------------------
def test_info_search_returns_compact_hits(registry, context, policy, item) -> None:
    result = registry.invoke(
        "info_search",
        {"query": "project budget"},
        context=context,
        policy=policy,
    )

    assert result["ok"] is True
    assert result["query"] == "project budget"
    assert result["count"] >= 1
    assert result["degraded"] in (True, False)
    assert "degraded_reason" in result
    assert len(result["hits"]) == result["count"]

    hit = result["hits"][0]
    assert set(hit) == HIT_KEYS
    assert hit["item_id"] == item.id
    assert hit["document_id"]
    assert hit["chunk_id"]
    assert hit["title"] == ITEM_TITLE
    assert hit["primary_type"] == "note"
    assert isinstance(hit["tags"], list)
    assert isinstance(hit["score"], (int, float))
    assert len(hit["snippet"]) <= 400
    assert '"content"' not in json.dumps(result)


def test_info_search_applies_filters_limit_and_mode(
    registry, context, policy, item
) -> None:
    limited = registry.invoke(
        "info_search",
        {"query": "budget", "limit": 1, "mode": "fts"},
        context=context,
        policy=policy,
    )
    assert limited["ok"] is True
    assert limited["count"] <= 1
    assert limited["degraded"] is True  # fts-only mode is reported as degraded

    matching = registry.invoke(
        "info_search",
        {"query": "budget", "item_type": "note"},
        context=context,
        policy=policy,
    )
    assert matching["count"] >= 1

    other_type = registry.invoke(
        "info_search",
        {"query": "budget", "item_type": "webpage"},
        context=context,
        policy=policy,
    )
    assert other_type["ok"] is True
    assert other_type["count"] == 0


def test_info_search_invalid_mode_returns_structured_error(
    registry, context, policy
) -> None:
    result = registry.invoke(
        "info_search",
        {"query": "budget", "mode": "semantic"},
        context=context,
        policy=policy,
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "validation_error"
    assert result["error"]["operation"] == "info_search"


# ----------------------------------------------------------------------
# info_get
# ----------------------------------------------------------------------
def test_info_get_returns_item_sources_and_latest_text(
    registry, context, policy, item
) -> None:
    result = registry.invoke(
        "info_get", {"item_id": item.id}, context=context, policy=policy
    )

    assert result["ok"] is True
    assert result["item_id"] == item.id
    assert set(result["item"]) == ITEM_SUBSET_KEYS
    assert result["item"]["title"] == ITEM_TITLE
    assert result["item"]["current_revision"] == 1
    assert result["item"]["primary_type"] == "note"
    assert result["item"]["format"] == "text"

    assert len(result["sources"]) == 1
    source = result["sources"][0]
    assert source["kind"] == "text"
    assert source["uri"] == f"inline:{item.id}"

    document = result["document"]
    assert document["document_id"]
    assert document["revision"] == 1
    assert document["text"] == NOTE_TEXT
    assert document["text_truncated"] is False
    assert document["source_locator"] is None


def test_info_get_can_skip_or_bound_text(registry, context, policy, item) -> None:
    without_text = registry.invoke(
        "info_get",
        {"item_id": item.id, "include_text": False},
        context=context,
        policy=policy,
    )
    assert without_text["ok"] is True
    assert without_text["document"]["text"] is None
    assert without_text["document"]["text_truncated"] is False

    bounded = registry.invoke(
        "info_get",
        {"item_id": item.id, "max_text_chars": 10},
        context=context,
        policy=policy,
    )
    assert bounded["ok"] is True
    assert len(bounded["document"]["text"]) == 10
    assert bounded["document"]["text_truncated"] is True


def test_info_get_unknown_item_is_structured(
    registry, context, policy
) -> None:
    result = registry.invoke(
        "info_get",
        {"item_id": "00000000-0000-0000-0000-000000000000"},
        context=context,
        policy=policy,
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "item_not_found"


# ----------------------------------------------------------------------
# info_ask
# ----------------------------------------------------------------------
def test_info_ask_defaults_to_extractive(registry, context, policy, item) -> None:
    result = registry.invoke(
        "info_ask",
        {"question": "What is the project budget?"},
        context=context,
        policy=policy,
    )

    assert result["ok"] is True
    assert result["mode"] == "extractive"
    assert result["status"] == "answered"
    assert "1000" in result["answer"]
    assert result["grounded"] is True
    assert len(result["citations"]) >= 1
    citation = result["citations"][0]
    assert set(citation) == CITATION_KEYS
    assert citation["index"] == 1
    assert citation["item_id"] == item.id
    assert citation["title"] == ITEM_TITLE


def test_info_ask_no_answer_on_empty_library(tmp_path) -> None:
    empty = InfoService(tmp_path / "empty")
    try:
        registry = build_info_tools(empty)
        result = registry.invoke(
            "info_ask",
            {"question": "What is the project budget?"},
            context=ToolContext(session_id="empty-session"),
            policy=AgentPolicy(),
        )
    finally:
        empty.close()

    assert result["ok"] is True
    assert result["status"] == "no_answer"
    assert result["citations"] == []
    assert isinstance(result["answer"], str) and result["answer"]


# ----------------------------------------------------------------------
# info_job_status
# ----------------------------------------------------------------------
def test_info_job_status_by_item_and_job(registry, context, policy, service, item) -> None:
    job = service.enqueue_item(item.id)

    by_item = registry.invoke(
        "info_job_status",
        {"item_id": item.id},
        context=context,
        policy=policy,
    )
    assert by_item["ok"] is True
    assert len(by_item["jobs"]) >= 1
    entry = next(entry for entry in by_item["jobs"] if entry["id"] == job.id)
    assert set(entry) == JOB_KEYS
    assert entry["item_id"] == item.id
    assert entry["item_title"] == ITEM_TITLE
    assert entry["status"] in {"queued", "running", "retry_wait", "succeeded", "failed", "cancelled"}
    assert entry["type"] == "parse_document"
    assert isinstance(entry["updated_at"], str)

    by_job = registry.invoke(
        "info_job_status",
        {"job_id": job.id},
        context=context,
        policy=policy,
    )
    assert by_job["ok"] is True
    assert [entry["id"] for entry in by_job["jobs"]] == [job.id]

    both = registry.invoke(
        "info_job_status",
        {"job_id": job.id, "item_id": item.id},
        context=context,
        policy=policy,
    )
    assert both["ok"] is False
    assert both["error"]["code"] == "validation_error"


# ----------------------------------------------------------------------
# info_capture
# ----------------------------------------------------------------------
def test_info_capture_text_and_url(write_registry, write_policy, context, service) -> None:
    context = ToolContext(session_id="tools-write")

    text_result = write_registry.invoke(
        "info_capture",
        {"text": "Buy milk tomorrow", "title": "Groceries"},
        context=context,
        policy=write_policy,
    )
    assert text_result["ok"] is True
    assert text_result["captured"] == "text"
    assert set(text_result["item"]) == ITEM_SUBSET_KEYS
    assert text_result["item"]["title"] == "Groceries"
    detail = service.get_item(text_result["item_id"])
    assert detail.item.title == "Groceries"
    assert detail.documents[0].canonical_text == "Buy milk tomorrow"

    url_result = write_registry.invoke(
        "info_capture",
        {"url": "https://example.com/page"},
        context=context,
        policy=write_policy,
    )
    assert url_result["ok"] is True
    assert url_result["captured"] == "url"
    url_item = service.get_item(url_result["item_id"]).item
    assert url_item.primary_type.value == "webpage"


def test_info_capture_rejects_both_or_neither(write_registry, write_policy, context) -> None:
    both = write_registry.invoke(
        "info_capture",
        {"text": "x", "url": "https://example.com"},
        context=context,
        policy=write_policy,
    )
    assert both["ok"] is False
    assert both["error"]["code"] == "validation_error"
    assert both["error"]["details"]["field"] == "url"

    neither = write_registry.invoke(
        "info_capture", {}, context=context, policy=write_policy
    )
    assert neither["ok"] is False
    assert neither["error"]["code"] == "validation_error"
    assert neither["error"]["details"]["field"] == "text"


# ----------------------------------------------------------------------
# info_update
# ----------------------------------------------------------------------
def test_info_update_requires_confirmation(
    write_registry, write_policy, context, item, service
) -> None:
    result = write_registry.invoke(
        "info_update",
        {"item_id": item.id, "expected_revision": 1, "title": "Renamed"},
        context=context,
        policy=write_policy,
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "confirmation_required"
    assert result["error"]["details"] == {
        "risk": "high_write",
        "tool": "info_update",
    }
    assert service.get_item(item.id).item.title == ITEM_TITLE


def test_info_update_applies_fields_and_reports_revision_conflict(
    write_registry, write_policy, item, service
) -> None:
    context = ToolContext(
        session_id="tools-write", confirmed_tools=frozenset({"info_update"})
    )

    updated = write_registry.invoke(
        "info_update",
        {
            "item_id": item.id,
            "expected_revision": 1,
            "title": "Updated Budget",
            "tags": ["finance"],
        },
        context=context,
        policy=write_policy,
    )
    assert updated["ok"] is True
    assert updated["revision"] == 2
    assert updated["item"]["title"] == "Updated Budget"
    assert updated["item"]["tags"] == ["finance"]
    assert service.get_item(item.id).item.title == "Updated Budget"

    conflict = write_registry.invoke(
        "info_update",
        {"item_id": item.id, "expected_revision": 1, "title": "Stale"},
        context=context,
        policy=write_policy,
    )
    assert conflict["ok"] is False
    assert conflict["error"]["code"] == "revision_conflict"
    assert conflict["error"]["details"] == {
        "item_id": item.id,
        "expected_revision": 1,
        "current_revision": 2,
    }
    assert service.get_item(item.id).item.title == "Updated Budget"


# ----------------------------------------------------------------------
# Auditing
# ----------------------------------------------------------------------
def test_registry_audits_attempts(service, item) -> None:
    store = AgentAuditStore(service._db)
    registry = build_info_tools(service)
    registry.audit = store
    context = ToolContext(session_id="tools-audit")
    policy = AgentPolicy()

    registry.invoke(
        "info_search",
        {"query": "budget"},
        context=context,
        policy=policy,
    )
    registry.invoke(
        "info_search",
        {"query": "budget"},
        context=context,
        policy=AgentPolicy(allowed_scopes=frozenset({"other:scope"})),
    )

    rows = store.list(session_id="tools-audit")
    assert [row["tool"] for row in rows] == ["info_search", "info_search"]
    assert rows[0]["outcome"] == "denied"
    assert rows[0]["error_code"] == "scope_not_allowed"
    assert rows[1]["outcome"] == "ok"
    assert rows[1]["arguments"] == {"query": "budget"}
