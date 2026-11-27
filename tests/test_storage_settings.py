"""Data-directory precedence, bootstrap updates, and storage RPC tests."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from infoworld.api import ApplicationAPI, default_data_dir
from infoworld.domain.errors import UnsupportedOperationError, ValidationError
from infoworld.ipc.client import CoreClient
from infoworld.runtime.core import CoreService
from infoworld.runtime.data_dir import (
    bootstrap_path,
    read_bootstrap_data_dir,
    resolve_data_dir,
)


def _home(tmp_path: Path, monkeypatch) -> Path:
    home = (tmp_path / "portable-home").resolve()
    monkeypatch.setenv("INFOWORLD_HOME", str(home))
    monkeypatch.delenv("INFOWORLD_DATA_DIR", raising=False)
    return home


def _write_bootstrap(home: Path, payload: str) -> None:
    home.mkdir(parents=True, exist_ok=True)
    (home / "bootstrap.json").write_text(payload, encoding="utf-8")


def test_default_root_and_storage_dto(tmp_path, monkeypatch) -> None:
    home = _home(tmp_path, monkeypatch)
    monkeypatch.setenv("INFOWORLD_DATA_DIR", "   ")

    assert default_data_dir() == home
    with ApplicationAPI() as api:
        payload = api.get_storage_settings()
        assert payload == {
            "data_dir": str(home),
            "default_data_dir": str(home),
            "configured_data_dir": str(home),
            "source": "default",
            "can_update": True,
            "restart_required": False,
        }
        assert api.invoke("get_storage_settings")["data"] == payload


def test_precedence_and_automatic_path_forwarding_retain_source(
    tmp_path, monkeypatch
) -> None:
    home = _home(tmp_path, monkeypatch)
    configured = tmp_path / "from-bootstrap"
    environment = tmp_path / "from-environment"
    explicit = tmp_path / "from-explicit"
    _write_bootstrap(
        home, json.dumps({"version": 1, "data_dir": str(configured)})
    )

    assert resolve_data_dir().source == "settings"
    assert default_data_dir() == configured.resolve()
    monkeypatch.setenv("INFOWORLD_DATA_DIR", str(environment))
    assert resolve_data_dir().source == "environment"
    assert default_data_dir() == environment.resolve()
    assert resolve_data_dir(explicit).source == "explicit"
    assert resolve_data_dir(explicit).data_dir == explicit.resolve()

    # CoreManager historically forwards default_data_dir() as --data-dir.  A
    # no-op explicit value must not disable the settings page.
    with ApplicationAPI(environment) as api:
        payload = api.get_storage_settings()
        assert payload["source"] == "environment"
        assert payload["can_update"] is False
        assert payload["configured_data_dir"] == str(configured.resolve())

    with ApplicationAPI(explicit) as api:
        assert api.get_storage_settings()["source"] == "explicit"
        assert api.get_storage_settings()["can_update"] is False

    monkeypatch.delenv("INFOWORLD_DATA_DIR")
    with ApplicationAPI(configured) as api:
        payload = api.get_storage_settings()
        assert payload["source"] == "settings"
        assert payload["can_update"] is True


def test_core_service_forwarded_bootstrap_path_keeps_settings_writable(
    tmp_path, monkeypatch
) -> None:
    home = _home(tmp_path, monkeypatch)
    configured = tmp_path / "sidecar-data"
    _write_bootstrap(
        home, json.dumps({"version": 1, "data_dir": str(configured)})
    )
    service = CoreService(default_data_dir(), worker_interval=0.05)
    service.start()
    try:
        client = CoreClient.from_data_dir(str(configured))
        payload = client.request("get_storage_settings", {})
        assert payload["source"] == "settings"
        assert payload["can_update"] is True
        assert payload["restart_required"] is False
    finally:
        service.stop()


def test_bootstrap_expanduser_relative_path_and_extra_fields(tmp_path, monkeypatch) -> None:
    home = _home(tmp_path, monkeypatch)
    _write_bootstrap(
        home,
        json.dumps(
            {"version": 1, "data_dir": "relative-data", "future": "ignored"}
        ),
    )
    assert read_bootstrap_data_dir() == (home / "relative-data").resolve()

    monkeypatch.setenv("INFOWORLD_DATA_DIR", "~/infoworld-environment")
    expected = (Path.home() / "infoworld-environment").resolve()
    assert default_data_dir() == expected


@pytest.mark.parametrize(
    "raw",
    [
        "not-json",
        "[]",
        "null",
        "{}",
        json.dumps({"version": True, "data_dir": "elsewhere"}),
        json.dumps({"version": "1", "data_dir": "elsewhere"}),
        json.dumps({"version": 2, "data_dir": "elsewhere"}),
        json.dumps({"version": 1, "data_dir": None}),
        json.dumps({"version": 1, "data_dir": "   "}),
        json.dumps({"version": 1, "data_dir": 123}),
    ],
)
def test_missing_or_corrupt_bootstrap_falls_back_to_default(
    tmp_path, monkeypatch, raw
) -> None:
    home = _home(tmp_path, monkeypatch)
    _write_bootstrap(home, raw)

    assert read_bootstrap_data_dir() is None
    resolved = resolve_data_dir()
    assert resolved.data_dir == home
    assert resolved.configured_data_dir == home
    assert resolved.source == "default"


def test_update_writes_only_locator_and_restart_uses_new_directory(
    tmp_path, monkeypatch
) -> None:
    home = _home(tmp_path, monkeypatch)
    target = tmp_path / "new-active-data"
    with ApplicationAPI() as api:
        api.capture_text("old data must remain here", title="old")
        old_database = home / "infoworld.db"
        assert old_database.exists()

        updated = api.invoke(
            "update_storage_settings", settings={"data_dir": str(target)}
        )
        assert updated["ok"] is True
        payload = updated["data"]
        assert payload["data_dir"] == str(home)  # running core did not move
        assert payload["default_data_dir"] == str(home)
        assert payload["configured_data_dir"] == str(target.resolve())
        assert payload["source"] == "default"
        assert payload["can_update"] is True
        assert payload["restart_required"] is True
        assert api.data_directory == home
        assert api.search("old data")["count"] == 1

        locator = json.loads(bootstrap_path().read_text(encoding="utf-8"))
        assert locator == {"version": 1, "data_dir": str(target.resolve())}
        assert target.is_dir()
        assert not (target / "infoworld.db").exists()
        assert not (target / "secrets.json").exists()
        assert list(home.glob(".bootstrap.*.tmp")) == []

    with ApplicationAPI() as restarted:
        payload = restarted.get_storage_settings()
        assert restarted.data_directory == target.resolve()
        assert payload["source"] == "settings"
        assert payload["configured_data_dir"] == str(target.resolve())
        assert payload["restart_required"] is False
        assert restarted.search("old data")["count"] == 0


def test_update_does_not_overwrite_existing_target_database(tmp_path, monkeypatch) -> None:
    home = _home(tmp_path, monkeypatch)
    target = tmp_path / "existing"
    target.mkdir()
    database = target / "infoworld.db"
    original = b"pre-existing-database-bytes"
    database.write_bytes(original)

    with ApplicationAPI() as api:
        payload = api.update_storage_settings({"data_dir": str(target)})
        assert payload["restart_required"] is True
    assert database.read_bytes() == original
    assert (home / "infoworld.db").exists()


def test_successful_update_same_directory_still_requests_restart(
    tmp_path, monkeypatch
) -> None:
    home = _home(tmp_path, monkeypatch)
    with ApplicationAPI() as api:
        result = api.update_storage_settings({"data_dir": str(home)})
        assert result["data_dir"] == str(home)
        assert result["configured_data_dir"] == str(home)
        assert result["restart_required"] is True


def test_environment_and_explicit_overrides_reject_update(tmp_path, monkeypatch) -> None:
    home = _home(tmp_path, monkeypatch)
    environment = tmp_path / "environment"
    monkeypatch.setenv("INFOWORLD_DATA_DIR", str(environment))
    with ApplicationAPI() as api:
        assert api.get_storage_settings()["source"] == "environment"
        with pytest.raises(UnsupportedOperationError) as caught:
            api.update_storage_settings({"data_dir": str(tmp_path / "target")})
        assert caught.value.code == "storage_update_forbidden"
        assert caught.value.details["source"] == "environment"
    assert not bootstrap_path().exists()

    monkeypatch.delenv("INFOWORLD_DATA_DIR")
    with ApplicationAPI(tmp_path / "explicit") as api:
        with pytest.raises(UnsupportedOperationError):
            api.update_storage_settings({"data_dir": str(tmp_path / "target")})
    assert not bootstrap_path().exists()


def test_storage_update_rejects_bad_shapes_without_writing(tmp_path, monkeypatch) -> None:
    _home(tmp_path, monkeypatch)
    with ApplicationAPI() as api:
        for settings in (None, {}, {"data_dir": ""}, {"other": "x"}, {"data_dir": "x", "other": 1}):
            with pytest.raises((ValidationError, TypeError)):
                api.update_storage_settings(settings)  # type: ignore[arg-type]
    assert not bootstrap_path().exists()
