"""End-to-end CLI tests for the ``memory`` command group.

Every invocation goes through ``main([...])`` with an isolated ``tmp_path`` data
directory, so the CLI adapter, ``ApplicationAPI``, ``InfoService`` and the real
SQLite schema are exercised without touching the user's data directory.
"""

from __future__ import annotations

import json

from infoworld.api import ApplicationAPI
from infoworld.cli import EXIT_INPUT, EXIT_NOT_FOUND, EXIT_USAGE, main
from infoworld.storage import SCHEMA_VERSION


def _json_out(capsys):
    captured = capsys.readouterr()
    assert captured.err == ""
    return json.loads(captured.out)


def _error_out(capsys):
    captured = capsys.readouterr()
    assert captured.out == ""
    return json.loads(captured.err)


def test_memory_status_json_and_human_output(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-status"

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "status"]) == 0
    )
    payload = _json_out(capsys)
    assert payload["ok"] is True
    data = payload["data"]
    assert data["schema_version"] == SCHEMA_VERSION
    assert data["collection"] == {
        "enabled": False,
        "store_query_text": False,
        "observation_started_at": None,
        "backfill_status": "none",
    }
    assert data["outbox"]["head_sequence"] == 0
    assert data["outbox"]["counts"] == {}
    assert data["snapshots"]["ready_count"] == 0
    assert data["snapshots"]["stale_count"] == 0
    assert set(data["counts"]) == {
        "entries",
        "events",
        "suppressions",
        "demands",
    }
    assert data["counts"] == {
        "entries": 0,
        "events": 0,
        "suppressions": 0,
        "demands": 0,
    }
    assert data["coverage"]["state"] in {"full", "partial"}

    assert main(["--data-dir", str(data_dir), "memory", "status"]) == 0
    human = capsys.readouterr()
    assert human.err == ""
    assert f"Schema:      {SCHEMA_VERSION}" in human.out
    assert "Collection:  disabled" in human.out
    assert "Outbox:" in human.out
    assert "Snapshots:" in human.out
    assert "Counts:      entries=0 events=0 demands=0 suppressions=0" in (
        human.out
    )


def test_memory_settings_update_and_audit(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-settings"

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "settings"]) == 0
    )
    payload = _json_out(capsys)
    settings = payload["data"]
    assert settings["demand_collection_enabled"] is False
    assert settings["store_query_text"] is False
    assert settings["half_life_days"] == 30
    assert settings["settings_revision"] == 1
    assert settings["defaults"] is True

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "update-settings",
                "--enable-collection",
                "--store-query-text",
                "--half-life-days",
                "14",
            ]
        )
        == 0
    )
    updated = _json_out(capsys)["data"]
    assert updated["demand_collection_enabled"] is True
    assert updated["store_query_text"] is True
    assert updated["half_life_days"] == 14
    assert updated["settings_revision"] == 2
    assert updated["defaults"] is False

    # The change is persisted, not just echoed.
    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "settings"]) == 0
    )
    persisted = _json_out(capsys)["data"]
    assert persisted["demand_collection_enabled"] is True
    assert persisted["store_query_text"] is True
    assert persisted["settings_revision"] == 2

    # Status reflects the collection gate.
    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "status"]) == 0
    )
    status = _json_out(capsys)["data"]
    assert status["collection"]["enabled"] is True
    assert status["collection"]["store_query_text"] is True

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "audit",
                "--limit",
                "10",
            ]
        )
        == 0
    )
    audit = _json_out(capsys)["data"]
    assert audit["count"] == len(audit["entries"]) >= 3
    operations = {entry["operation"] for entry in audit["entries"]}
    assert {"collection_enabled", "query_text_enabled", "settings_update"} <= (
        operations
    )
    for entry in audit["entries"]:
        # Audit rows never carry content, queries, or refs.
        assert not {"query_text", "content", "title", "ref"} & set(
            entry["details"]
        )

    # Human-readable update output.
    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "memory",
                "update-settings",
                "--disable-collection",
            ]
        )
        == 0
    )
    human = capsys.readouterr()
    assert human.err == ""
    assert "Memory settings updated" in human.out
    assert "collection=off" in human.out

    # Human-readable settings output is the persisted payload as JSON.
    assert main(["--data-dir", str(data_dir), "memory", "settings"]) == 0
    settings_human = capsys.readouterr()
    assert settings_human.err == ""
    decoded = json.loads(settings_human.out)
    assert decoded["demand_collection_enabled"] is False
    assert decoded["half_life_days"] == 14


def test_memory_update_settings_requires_a_setting(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-settings-empty"

    rc = main(["--data-dir", str(data_dir), "--json", "memory", "update-settings"])
    assert rc == EXIT_INPUT
    error = _error_out(capsys)
    assert error["ok"] is False
    assert error["error"]["code"] == "validation_error"
    assert error["error"]["details"]["field"] == "settings"

    # Mutually exclusive flags fail as a usage error before any write.
    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "memory",
            "update-settings",
            "--enable-collection",
            "--disable-collection",
        ]
    )
    captured = capsys.readouterr()
    assert rc == EXIT_USAGE
    assert captured.out == ""


def test_memory_find_and_read_round_trip(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-find"
    with ApplicationAPI(data_dir) as api:
        created = api.memory_upsert(
            kind="note",
            title="Project alpha",
            content="Ship the migration next week",
        )
    entry_id = created["entry_id"]

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "find",
                "Project alpha",
                "--kind",
                "note",
                "--status",
                "active",
                "--limit",
                "5",
            ]
        )
        == 0
    )
    found = _json_out(capsys)["data"]
    assert found["count"] == 1
    assert found["limit"] == 5
    assert found["audience"] == "local"
    entry = found["entries"][0]
    assert entry["entry_id"] == entry_id
    assert entry["status"] == "active"
    assert entry["kind"] == "note"
    assert entry["title"] == "Project alpha"
    ref = entry["ref"]
    assert ref.startswith("iwmem1.")

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "read", ref])
        == 0
    )
    read = _json_out(capsys)["data"]
    assert read["ref"] == ref
    assert read["current"] is True
    assert read["revision"] == 1
    assert read["content"] == "Ship the migration next week"
    assert read["offset"] == 0
    assert read["next_offset"] is None
    assert read["entry"]["entry_id"] == entry_id
    assert read["entry"]["content_length"] == len(
        "Ship the migration next week"
    )
    assert "content" not in read["entry"]
    assert read["audience"] == "local"

    # Paged reads return one bounded page plus an explicit next_offset.
    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "read",
                ref,
                "--offset",
                "5",
                "--limit",
                "7",
            ]
        )
        == 0
    )
    page = _json_out(capsys)["data"]
    assert page["content"] == "the mig"
    assert page["next_offset"] == 12

    # Human-readable find/read output carries the documented fields.
    assert (
        main(["--data-dir", str(data_dir), "memory", "find", "Project alpha"])
        == 0
    )
    human = capsys.readouterr()
    assert human.err == ""
    assert entry_id in human.out
    assert ref in human.out
    assert "active" in human.out
    assert "note" in human.out
    assert "Project alpha" in human.out

    assert main(["--data-dir", str(data_dir), "memory", "read", ref]) == 0
    human_read = capsys.readouterr()
    assert human_read.err == ""
    assert "Revision:    1 (current)" in human_read.out
    assert "next_offset=-" in human_read.out
    assert "Ship the migration next week" in human_read.out


def test_memory_find_without_matches_is_not_an_error(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-empty-find"

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "find", "nope"])
        == 0
    )
    payload = _json_out(capsys)["data"]
    assert payload["count"] == 0
    assert payload["entries"] == []

    assert main(["--data-dir", str(data_dir), "memory", "find", "nope"]) == 0
    human = capsys.readouterr()
    assert "No memory entries." in human.out


def test_memory_invalid_arguments_and_stable_error_codes(tmp_path, capsys) -> None:
    data_dir = tmp_path / "memory-errors"

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "--json",
            "memory",
            "find",
            "alpha",
            "--limit",
            "0",
        ]
    )
    assert rc == EXIT_INPUT
    assert _error_out(capsys)["error"]["code"] in {
        "validation_error",
        "memory_invalid_query",
    }

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "--json",
            "memory",
            "read",
            "iwmem1.not-a-real-ref",
        ]
    )
    assert rc == EXIT_INPUT
    error = _error_out(capsys)
    assert error["error"]["code"] == "memory_invalid_ref"
    assert error["error"]["details"] == {}

    # A structurally valid ref for an entry that does not exist is not found.
    from infoworld.domain.memory import ENTRY_ALGORITHM_VERSION, encode_ref

    missing_ref = encode_ref(
        entry_id="00000000-0000-0000-0000-000000000000",
        revision=1,
        content_hash="0" * 64,
        algorithm_version=ENTRY_ALGORITHM_VERSION,
    )
    rc = main(
        ["--data-dir", str(data_dir), "--json", "memory", "read", missing_ref]
    )
    assert rc == EXIT_NOT_FOUND
    assert _error_out(capsys)["error"]["code"] == "memory_not_found"

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "--json",
            "memory",
            "composition",
            "--dimension",
            "not-a-dimension",
        ]
    )
    assert rc == EXIT_INPUT
    assert _error_out(capsys)["error"]["code"] == "validation_error"

    # Missing positional arguments stay usage errors with a JSON envelope.
    rc = main(["--data-dir", str(data_dir), "--json", "memory", "read"])
    captured = capsys.readouterr()
    assert rc == EXIT_USAGE
    assert captured.out == ""
    assert json.loads(captured.err)["error"]["code"] == "usage_error"


def test_memory_overview_composition_completeness_demands(
    tmp_path, capsys
) -> None:
    data_dir = tmp_path / "memory-aggregates"
    with ApplicationAPI(data_dir) as api:
        api.capture_text("aggregate body for memory", title="Aggregate note")

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "overview"]) == 0
    )
    overview = _json_out(capsys)["data"]
    assert overview["read_mode"] == "snapshot"
    assert overview["state"] in {"bootstrap", "ready"}
    assert "coverage" in overview

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "overview",
                "--live",
            ]
        )
        == 0
    )
    live = _json_out(capsys)["data"]
    assert live["read_mode"] == "live"
    assert live["composition"]["totals"]["item_count"] == 1
    assert live["completeness"]["units"]
    assert "demands" in live

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "memory",
                "composition",
                "--dimension",
                "primary_type",
            ]
        )
        == 0
    )
    composition = _json_out(capsys)["data"]
    assert composition["dimension"] == "primary_type"
    assert composition["totals"]["item_count"] == 1
    assert composition["buckets"][0]["key"] == "note"
    assert composition["audience"] == "local"

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "completeness"])
        == 0
    )
    completeness = _json_out(capsys)["data"]
    assert completeness["applicable_count"] >= 1
    assert "known_success_rate" in completeness
    assert completeness["coverage"]["state"] in {"full", "partial"}

    assert (
        main(["--data-dir", str(data_dir), "--json", "memory", "demands"]) == 0
    )
    demands = _json_out(capsys)["data"]
    assert demands["windows"] == [7, 30, 90]
    assert demands["count"] == 0
    assert demands["demands"] == []

    # Human-readable aggregates stay compact and never raise.
    for argv in (
        ["memory", "overview", "--live"],
        ["memory", "composition"],
        ["memory", "completeness"],
        ["memory", "demands"],
        ["memory", "audit"],
    ):
        assert main(["--data-dir", str(data_dir), *argv]) == 0
    human = capsys.readouterr()
    assert human.err == ""
    assert "Mode:        live" in human.out
    assert "Dimension:   primary_type" in human.out
    assert "No demands." in human.out
