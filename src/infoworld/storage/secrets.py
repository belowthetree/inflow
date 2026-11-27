"""Write-only-at-the-boundary secret storage for model provider credentials.

Only non-secret configuration belongs in SQLite.  This module keeps per-provider
API keys in ``<active data dir>/secrets.json`` and supplies them directly to the
chat provider when a request is made.  Windows values are encrypted with DPAPI
CurrentUser and the file DACL contains only the current user and SYSTEM.  On
other platforms values are merely base64-encoded (not represented as encrypted)
and the file is restricted to mode ``0600``.

Each saved provider owns the entry ``llm_api_key:<provider_id>``.  The
pre-multi-provider entry ``llm_api_key`` is kept as a legacy slot and is copied
into the first provider that needs it (:meth:`SecretStore.migrate_legacy_api_key`
never deletes it).

No method returns a diagnostic DTO containing secret material.  The single
plaintext read method is intentionally internal to provider wiring; public
model-settings responses expose only ``api_key_configured`` and its source.
"""

from __future__ import annotations

import base64
import binascii
import ctypes
import json
import os
import re
import tempfile
import threading
from ctypes import wintypes
from pathlib import Path
from typing import Any, Mapping

from ..domain.errors import StorageError, ValidationError
from ..runtime.acl import restrict_file_to_current_user

__all__ = [
    "API_KEY_SECRET_NAME",
    "MAX_API_KEY_CHARS",
    "PROVIDER_SECRET_PREFIX",
    "SecretStore",
    "SecretStoreError",
    "provider_secret_name",
    "validate_api_key",
]

API_KEY_SECRET_NAME = "llm_api_key"
PROVIDER_SECRET_PREFIX = "llm_api_key:"
MAX_API_KEY_CHARS = 8192
_SECRETS_VERSION = 1
_DPAPI_CURRENT_USER = "dpapi_current_user"
_UNENCRYPTED = "none"
_CRYPTPROTECT_UI_FORBIDDEN = 0x01
_IS_WINDOWS = os.name == "nt"
# Provider ids are validated by ``rag.settings``; this copy keeps the store
# self-contained (and safe to call with untrusted ids) without importing RAG.
_PROVIDER_ID_PATTERN = re.compile(r"^[a-z][a-z0-9_-]{0,63}$")


class SecretStoreError(StorageError):
    """The separate credential file could not be safely read or written."""

    default_code = "secret_store_error"


def provider_secret_name(provider_id: str) -> str:
    """Return the per-provider storage key, rejecting unsafe ids.

    The id becomes part of a JSON object key, so it is restricted to the same
    character set the settings layer enforces; invalid values raise a
    :class:`ValidationError` that never echoes the rejected text.
    """

    if not isinstance(provider_id, str) or not _PROVIDER_ID_PATTERN.fullmatch(
        provider_id
    ):
        raise ValidationError("provider_id is invalid", field="provider_id")
    return f"{PROVIDER_SECRET_PREFIX}{provider_id}"


class SecretStore:
    """Small JSON credential store with atomic, permission-checked writes."""

    def __init__(self, data_dir: str | Path) -> None:
        self._path = Path(data_dir) / "secrets.json"
        self._lock = threading.Lock()

    @property
    def path(self) -> Path:
        """Path for local diagnostics/tests; never includes file contents."""

        return self._path

    def read_api_key(self) -> str | None:
        """Return plaintext only for in-process provider construction."""

        with self._lock:
            payload = self._read()
        entry = payload["secrets"].get(API_KEY_SECRET_NAME)
        if entry is None:
            return None
        return self._decode_entry(entry)

    def write_api_key(self, value: str) -> None:
        """Save or replace the LLM key without logging or echoing it."""

        validate_api_key(value)
        entry = self._encode_entry(value)
        with self._lock:
            payload = self._read()
            payload["secrets"][API_KEY_SECRET_NAME] = entry
            self._write(payload)

    def clear_api_key(self) -> None:
        """Delete only the LLM key, preserving any future independent entries."""

        with self._lock:
            payload = self._read()
            if API_KEY_SECRET_NAME not in payload["secrets"]:
                return
            payload["secrets"].pop(API_KEY_SECRET_NAME, None)
            self._write(payload)

    # ------------------------------------------------------------------
    # Per-provider credentials
    # ------------------------------------------------------------------
    def read_provider_api_key(self, provider_id: str) -> str | None:
        """Return one provider's plaintext key for in-process wiring only."""

        name = provider_secret_name(provider_id)
        with self._lock:
            payload = self._read()
        entry = payload["secrets"].get(name)
        if entry is None:
            return None
        return self._decode_entry(entry)

    def write_provider_api_key(self, provider_id: str, value: str) -> None:
        """Save or replace one provider's key without echoing it."""

        name = provider_secret_name(provider_id)
        validate_api_key(value)
        entry = self._encode_entry(value)
        with self._lock:
            payload = self._read()
            payload["secrets"][name] = entry
            self._write(payload)

    def clear_provider_api_key(self, provider_id: str) -> None:
        """Delete one provider's key; the legacy key is left untouched."""

        name = provider_secret_name(provider_id)
        with self._lock:
            payload = self._read()
            if name not in payload["secrets"]:
                return
            payload["secrets"].pop(name, None)
            self._write(payload)

    def migrate_legacy_api_key(self, provider_id: str) -> bool:
        """Copy the legacy key into a provider slot when it has none yet.

        The legacy ``llm_api_key`` entry is *copied* (never moved or deleted) so
        an older core can still read it.  The call is idempotent: it returns
        ``True`` only when a new provider entry was written.
        """

        name = provider_secret_name(provider_id)
        with self._lock:
            payload = self._read()
            if name in payload["secrets"]:
                return False
            legacy = payload["secrets"].get(API_KEY_SECRET_NAME)
            if legacy is None:
                return False
            # Copy the opaque entry: no plaintext is decoded here, and the
            # per-provider copy keeps the same DPAPI/base64 protection.
            payload["secrets"][name] = legacy
            self._write(payload)
            return True

    # ------------------------------------------------------------------
    # JSON persistence
    # ------------------------------------------------------------------
    def _read(self) -> dict[str, Any]:
        try:
            with open(self._path, "r", encoding="utf-8") as handle:
                raw: Any = json.load(handle)
        except FileNotFoundError:
            return {"version": _SECRETS_VERSION, "secrets": {}}
        except (OSError, UnicodeError, ValueError, TypeError) as exc:
            raise SecretStoreError("cannot read the model credential store") from exc

        if not isinstance(raw, Mapping) or raw.get("version") != _SECRETS_VERSION:
            raise SecretStoreError("the model credential store has an invalid format")
        version = raw.get("version")
        if isinstance(version, bool) or not isinstance(version, int):
            raise SecretStoreError("the model credential store has an invalid format")
        entries = raw.get("secrets")
        if not isinstance(entries, Mapping):
            raise SecretStoreError("the model credential store has an invalid format")
        if not all(isinstance(name, str) for name in entries):
            raise SecretStoreError("the model credential store has an invalid format")
        # Copy only the structural container.  Entries remain opaque until the
        # one requested credential is decoded and validated.
        return {"version": _SECRETS_VERSION, "secrets": dict(entries)}

    def _write(self, payload: Mapping[str, Any]) -> None:
        temporary: Path | None = None
        try:
            self._path.parent.mkdir(parents=True, exist_ok=True)
            descriptor, temporary_name = tempfile.mkstemp(
                prefix=".secrets.", suffix=".tmp", dir=self._path.parent
            )
            temporary = Path(temporary_name)
            with os.fdopen(descriptor, "w", encoding="utf-8", newline="\n") as handle:
                json.dump(
                    payload,
                    handle,
                    ensure_ascii=False,
                    sort_keys=True,
                    separators=(",", ":"),
                )
                handle.write("\n")
                handle.flush()
                os.fsync(handle.fileno())
            # Protect the temporary file *before* it becomes the live secret
            # store.  os.replace preserves that file's ACL/mode.
            restrict_file_to_current_user(temporary)
            os.replace(temporary, self._path)
            temporary = None
            restrict_file_to_current_user(self._path)
        except Exception as exc:
            # Never propagate an OS/ctypes message that might contain data read
            # from the credential file.  Paths and values are omitted here too.
            if isinstance(exc, SecretStoreError):
                raise
            raise SecretStoreError("cannot write the model credential store") from exc
        finally:
            if temporary is not None:
                try:
                    temporary.unlink(missing_ok=True)
                except OSError:
                    pass

    # ------------------------------------------------------------------
    # Platform value protection
    # ------------------------------------------------------------------
    @staticmethod
    def _encode_entry(value: str) -> dict[str, str]:
        if _IS_WINDOWS:
            protected = _dpapi_protect(value.encode("utf-8"))
            protection = _DPAPI_CURRENT_USER
        else:
            # Honest development fallback: base64 is an encoding, not encryption.
            protected = value.encode("utf-8")
            protection = _UNENCRYPTED
        return {
            "protection": protection,
            "value": base64.b64encode(protected).decode("ascii"),
        }

    @staticmethod
    def _decode_entry(entry: Any) -> str:
        if not isinstance(entry, Mapping):
            raise SecretStoreError("the model credential entry is invalid")
        protection = entry.get("protection")
        encoded = entry.get("value")
        if not isinstance(encoded, str):
            raise SecretStoreError("the model credential entry is invalid")
        try:
            raw = base64.b64decode(encoded.encode("ascii"), validate=True)
        except (UnicodeError, ValueError, binascii.Error) as exc:
            raise SecretStoreError("the model credential entry is invalid") from exc
        if protection == _DPAPI_CURRENT_USER:
            if not _IS_WINDOWS:
                raise SecretStoreError("the model credential cannot be decrypted")
            raw = _dpapi_unprotect(raw)
        elif protection != _UNENCRYPTED:
            raise SecretStoreError("the model credential entry is invalid")
        try:
            value = raw.decode("utf-8", errors="strict")
        except UnicodeDecodeError as exc:
            raise SecretStoreError("the model credential entry is invalid") from exc
        try:
            validate_api_key(value)
        except ValidationError as exc:
            raise SecretStoreError("the model credential entry is invalid") from exc
        return value


def validate_api_key(value: str) -> None:
    """Validate a credential without ever including its value in an error."""

    if not isinstance(value, str):
        raise ValidationError("api_key must be text", field="api_key")
    if not value.strip():
        raise ValidationError("api_key must not be whitespace", field="api_key")
    if len(value) > MAX_API_KEY_CHARS:
        raise ValidationError(
            f"api_key must be at most {MAX_API_KEY_CHARS} characters",
            field="api_key",
        )
    if "\x00" in value or "\r" in value or "\n" in value:
        raise ValidationError("api_key contains invalid characters", field="api_key")


# ----------------------------------------------------------------------
# Windows DPAPI (lazy bindings keep non-Windows imports lightweight)
# ----------------------------------------------------------------------
class _DataBlob(ctypes.Structure):
    _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.c_void_p)]


_crypt32: Any = None
_kernel32: Any = None


def _bind_dpapi() -> None:
    global _crypt32, _kernel32
    if _crypt32 is not None:
        return
    _crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    blob_pointer = ctypes.POINTER(_DataBlob)
    _crypt32.CryptProtectData.argtypes = (
        blob_pointer,
        wintypes.LPCWSTR,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.DWORD,
        blob_pointer,
    )
    _crypt32.CryptProtectData.restype = wintypes.BOOL
    _crypt32.CryptUnprotectData.argtypes = (
        blob_pointer,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.DWORD,
        blob_pointer,
    )
    _crypt32.CryptUnprotectData.restype = wintypes.BOOL
    _kernel32.LocalFree.argtypes = (ctypes.c_void_p,)
    _kernel32.LocalFree.restype = ctypes.c_void_p


def _input_blob(data: bytes) -> tuple[_DataBlob, Any]:
    buffer = ctypes.create_string_buffer(data, max(1, len(data)))
    return (
        _DataBlob(len(data), ctypes.cast(buffer, ctypes.c_void_p)),
        buffer,
    )


def _dpapi_protect(data: bytes) -> bytes:
    _bind_dpapi()
    source, source_buffer = _input_blob(data)
    output = _DataBlob()
    if not _crypt32.CryptProtectData(
        ctypes.byref(source),
        "InfoWorld model credential",
        None,
        None,
        None,
        _CRYPTPROTECT_UI_FORBIDDEN,
        ctypes.byref(output),
    ):
        raise SecretStoreError("cannot protect the model credential")
    try:
        return ctypes.string_at(output.pbData, output.cbData)
    finally:
        _kernel32.LocalFree(output.pbData)
        # Keep the input buffer alive through the native call.
        del source_buffer


def _dpapi_unprotect(data: bytes) -> bytes:
    _bind_dpapi()
    source, source_buffer = _input_blob(data)
    output = _DataBlob()
    if not _crypt32.CryptUnprotectData(
        ctypes.byref(source), None, None, None, None,
        _CRYPTPROTECT_UI_FORBIDDEN, ctypes.byref(output)
    ):
        raise SecretStoreError("cannot decrypt the model credential")
    try:
        return ctypes.string_at(output.pbData, output.cbData)
    finally:
        _kernel32.LocalFree(output.pbData)
        del source_buffer
