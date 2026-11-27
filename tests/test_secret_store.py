"""Platform-specific protection and failure hygiene for ``secrets.json``."""

from __future__ import annotations

import json
import os
import stat

import pytest

from infoworld.domain.errors import ValidationError
from infoworld.runtime.acl import read_directory_acl
from infoworld.storage.secrets import (
    MAX_API_KEY_CHARS,
    SecretStore,
    SecretStoreError,
    provider_secret_name,
)


def test_secret_store_roundtrip_replace_clear_and_atomic_cleanup(tmp_path) -> None:
    store = SecretStore(tmp_path)
    first = "first-secret-not-persisted-as-plaintext-on-windows"
    second = "replacement-secret"
    store.write_api_key(first)

    # Plaintext is intentionally returned only to in-process provider wiring.
    assert store.read_api_key() == first
    raw = store.path.read_text(encoding="utf-8")
    payload = json.loads(raw)
    entry = payload["secrets"]["llm_api_key"]
    if os.name == "nt":
        assert entry["protection"] == "dpapi_current_user"
        assert first not in raw
        acl = read_directory_acl(store.path)
        assert acl.protected is True
        assert "S-1-5-18" in acl.allowed_sids
        assert len(acl.allowed_sids) == 2
        assert acl.inheritable_sids == ()
        assert acl.denied_sids == ()
    else:
        assert entry["protection"] == "none"
        assert stat.S_IMODE(store.path.stat().st_mode) == 0o600

    store.write_api_key(second)
    assert store.read_api_key() == second
    store.clear_api_key()
    assert store.read_api_key() is None
    store.clear_api_key()  # idempotent
    assert list(tmp_path.glob(".secrets.*.tmp")) == []


def test_secret_store_corruption_error_does_not_include_file_contents(tmp_path) -> None:
    secret = "corrupt-file-secret-that-must-not-leak"
    store = SecretStore(tmp_path)
    store.path.write_text(secret + "{not-json", encoding="utf-8")

    with pytest.raises(SecretStoreError) as caught:
        store.read_api_key()
    assert secret not in str(caught.value)
    assert secret not in json.dumps(caught.value.details)


def test_secret_store_rejects_invalid_values_without_echoing(tmp_path) -> None:
    store = SecretStore(tmp_path)
    values = ["", "   ", "line\nbreak", "nul\x00byte", "x" * (MAX_API_KEY_CHARS + 1)]
    for value in values:
        with pytest.raises(ValidationError) as caught:
            store.write_api_key(value)
        if value:
            assert value not in str(caught.value)
    assert not store.path.exists()


# ----------------------------------------------------------------------
# Per-provider credentials
# ----------------------------------------------------------------------
def _secret_entries(store: SecretStore) -> dict:
    return json.loads(store.path.read_text(encoding="utf-8"))["secrets"]


def test_provider_secret_names_are_scoped_and_validated() -> None:
    assert provider_secret_name("go") == "llm_api_key:go"
    assert provider_secret_name("a" * 64) == "llm_api_key:" + "a" * 64
    for invalid in ("", "GO", "1go", "_go", "has space", "go:extra", "a" * 65):
        with pytest.raises(ValidationError) as caught:
            provider_secret_name(invalid)
        assert caught.value.field == "provider_id"
        if invalid:
            assert invalid not in str(caught.value)


def test_provider_secret_lifecycle_is_independent(tmp_path) -> None:
    store = SecretStore(tmp_path)
    first = "go-provider-secret"
    second = "ollama-provider-secret"
    legacy = "legacy-single-provider-secret"

    store.write_provider_api_key("go", first)
    store.write_provider_api_key("local", second)
    assert store.read_provider_api_key("go") == first
    assert store.read_provider_api_key("local") == second
    assert store.read_provider_api_key("missing") is None
    # The legacy slot is not touched by provider writes.
    assert store.read_api_key() is None

    entries = _secret_entries(store)
    assert set(entries) == {"llm_api_key:go", "llm_api_key:local"}
    raw = store.path.read_text(encoding="utf-8")
    assert first not in raw
    assert second not in raw

    store.write_provider_api_key("go", "replaced-go-secret")
    assert store.read_provider_api_key("go") == "replaced-go-secret"

    store.clear_provider_api_key("go")
    assert store.read_provider_api_key("go") is None
    assert store.read_provider_api_key("local") == second
    store.clear_provider_api_key("go")  # idempotent

    # The legacy credential keeps working and is independent of the new slots.
    store.write_api_key(legacy)
    assert store.read_api_key() == legacy
    assert store.read_provider_api_key("local") == second
    store.clear_provider_api_key("local")
    assert store.read_api_key() == legacy
    assert list(tmp_path.glob(".secrets.*.tmp")) == []


def test_provider_secret_write_rejects_invalid_values_without_echoing(
    tmp_path,
) -> None:
    store = SecretStore(tmp_path)
    value = "bad\nprovider-secret"
    with pytest.raises(ValidationError) as caught:
        store.write_provider_api_key("go", value)
    assert value not in str(caught.value)
    assert not store.path.exists()

    with pytest.raises(ValidationError):
        store.write_provider_api_key("GO", "value")
    with pytest.raises(ValidationError):
        store.read_provider_api_key("go:extra")


def test_migrate_legacy_api_key_copies_once_and_keeps_the_legacy_entry(
    tmp_path,
) -> None:
    store = SecretStore(tmp_path)
    legacy = "legacy-key-to-migrate"

    assert store.migrate_legacy_api_key("go") is False  # nothing to copy yet

    store.write_api_key(legacy)
    assert store.migrate_legacy_api_key("go") is True
    assert store.read_provider_api_key("go") == legacy
    assert store.read_api_key() == legacy  # the legacy entry is preserved

    entries = _secret_entries(store)
    assert entries["llm_api_key"]["protection"] == entries["llm_api_key:go"][
        "protection"
    ]
    raw = store.path.read_text(encoding="utf-8")
    assert legacy not in raw

    # Idempotent: an existing provider entry is never overwritten.
    assert store.migrate_legacy_api_key("go") is False
    store.write_provider_api_key("go", "explicit-provider-key")
    assert store.migrate_legacy_api_key("go") is False
    assert store.read_provider_api_key("go") == "explicit-provider-key"

    # A second provider gets its own copy; removing the legacy entry later
    # leaves the migrated copies usable.
    store.clear_provider_api_key("go")
    assert store.migrate_legacy_api_key("local") is True
    store.clear_api_key()
    assert store.read_provider_api_key("local") == legacy
    assert store.migrate_legacy_api_key("go") is False
