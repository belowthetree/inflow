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
