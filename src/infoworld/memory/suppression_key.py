"""Local signing key for forgotten-memory suppressions.

A suppression signature is a keyed HMAC over the canonical semantic identity
of a forgotten memory.  The key lives in its own file (never in
``app_metadata``, DTOs, or ordinary logs) so a backup can record only ``key_id``
and restore the key through a separate secret-backup path.  When the key is
missing or unreadable, automatic demand rebuilding must stay blocked: it is
better to refuse than to relearn something the user asked to forget.

The file is created with ``0o600`` and written atomically (temp file + replace).
``key_id`` is a short digest fingerprint, not the key itself.
"""

from __future__ import annotations

import hashlib
import hmac
import os
import secrets
import sqlite3
import uuid
from pathlib import Path
from typing import Any, Mapping

from ..domain.errors import MemorySuppressionKeyError, ValidationError
from ..domain.memory import (
    SUPPRESSION_ALGORITHM_VERSION,
    canonical_json,
    sha256_hex,
)

__all__ = [
    "SUPPRESSION_KEY_FILENAME",
    "compute_signature",
    "key_id_for",
    "load_or_create_suppression_key",
    "read_suppression_key",
    "semantic_key_hash",
    "suppression_signature",
]

SUPPRESSION_KEY_FILENAME = "memory_suppression.key"
_KEY_BYTES = 32
_KEY_FILE_MAX_BYTES = 4096


def _key_path(data_dir: str | Path) -> Path:
    return Path(data_dir).expanduser().resolve() / SUPPRESSION_KEY_FILENAME


def key_id_for(key: bytes) -> str:
    """Return the stable public fingerprint of a signing key."""

    return hashlib.sha256(key).hexdigest()[:16]


def _decode(text: str) -> bytes:
    raw = text.strip()
    if not raw:
        return b""
    try:
        return bytes.fromhex(raw)
    except ValueError:
        return b""


def read_suppression_key(data_dir: str | Path) -> tuple[bytes, str]:
    """Read the key or raise the stable fail-closed error."""

    path = _key_path(data_dir)
    try:
        size = path.stat().st_size
    except FileNotFoundError as exc:
        raise MemorySuppressionKeyError(
            "the suppression signing key is missing",
            details={"key_file": SUPPRESSION_KEY_FILENAME},
        ) from exc
    except OSError as exc:
        raise MemorySuppressionKeyError(
            "the suppression signing key cannot be inspected",
            details={"key_file": SUPPRESSION_KEY_FILENAME},
        ) from exc
    if size > _KEY_FILE_MAX_BYTES:
        raise MemorySuppressionKeyError(
            "the suppression signing key file is too large",
            details={"key_file": SUPPRESSION_KEY_FILENAME},
        )
    try:
        text = path.read_text(encoding="ascii")
    except OSError as exc:
        raise MemorySuppressionKeyError(
            "the suppression signing key cannot be read",
            details={"key_file": SUPPRESSION_KEY_FILENAME},
        ) from exc
    key = _decode(text)
    if len(key) != _KEY_BYTES:
        raise MemorySuppressionKeyError(
            "the suppression signing key is invalid",
            details={"key_file": SUPPRESSION_KEY_FILENAME},
        )
    return key, key_id_for(key)


def load_or_create_suppression_key(data_dir: str | Path) -> tuple[bytes, str]:
    """Return the key, creating it atomically on first use."""

    try:
        return read_suppression_key(data_dir)
    except MemorySuppressionKeyError as exc:
        if exc.details.get("key_file") != SUPPRESSION_KEY_FILENAME:
            raise
        path = _key_path(data_dir)
        if path.exists():
            # The file exists but is unusable: never overwrite it, because a
            # replacement key would silently un-suppress forgotten memories.
            raise
    directory = _key_path(data_dir).parent
    try:
        directory.mkdir(parents=True, exist_ok=True)
    except OSError as exc:  # pragma: no cover - data dir is validated earlier
        raise MemorySuppressionKeyError(
            "cannot create the directory for the suppression key"
        ) from exc
    key = secrets.token_bytes(_KEY_BYTES)
    path = _key_path(data_dir)
    temporary = path.with_name(f"{path.name}.{uuid.uuid4().hex}.tmp")
    try:
        with open(temporary, "w", encoding="ascii", newline="\n") as handle:
            handle.write(key.hex())
            handle.flush()
            os.fsync(handle.fileno())
        try:
            os.chmod(temporary, 0o600)
        except OSError:  # pragma: no cover - Windows ACLs, not POSIX modes
            pass
        os.replace(temporary, path)
        try:
            os.chmod(path, 0o600)
        except OSError:  # pragma: no cover
            pass
    except OSError as exc:
        try:
            temporary.unlink(missing_ok=True)
        except OSError:  # pragma: no cover
            pass
        raise MemorySuppressionKeyError(
            "cannot write the suppression signing key"
        ) from exc
    return key, key_id_for(key)


def semantic_key_hash(
    *, kind: str, intent: str | None, subject_json: str, semantic_text: str
) -> str:
    """Hash the normalised semantic identity used inside a suppression.

    ``semantic_text`` is normalised (whitespace collapsed, case-folded) before
    hashing so a trivially reworded entry still matches its suppression.
    """

    if not isinstance(semantic_text, str):
        raise ValidationError(
            "semantic text must be text", field="semantic_text"
        )
    normalized = " ".join(semantic_text.split()).casefold()
    return sha256_hex(
        canonical_json(
            {
                "kind": kind,
                "intent": intent,
                "subject": subject_json,
                "semantic": normalized,
            }
        )
    )


def compute_signature(
    key: bytes,
    *,
    kind: str,
    intent: str | None,
    subject_json: str,
    semantic_key: str,
    algorithm_version: str = SUPPRESSION_ALGORITHM_VERSION,
) -> str:
    """Return the hex HMAC-SHA256 suppression signature."""

    if not isinstance(key, bytes) or not key:
        raise MemorySuppressionKeyError("the suppression signing key is invalid")
    if not isinstance(algorithm_version, str) or not algorithm_version.strip():
        raise ValidationError(
            "algorithm_version must be text", field="algorithm_version"
        )
    message = canonical_json(
        {
            "algorithm_version": algorithm_version,
            "kind": kind,
            "intent": intent,
            "subject": subject_json,
            "semantic_key": semantic_key,
        }
    )
    return hmac.new(key, message.encode("utf-8"), hashlib.sha256).hexdigest()


def suppression_signature(
    data_dir: str | Path,
    *,
    kind: str,
    intent: str | None,
    subject_json: str,
    semantic_text: str,
    algorithm_version: str = SUPPRESSION_ALGORITHM_VERSION,
) -> tuple[str, str, str]:
    """Compute a signature, returning ``(signature, key_id, semantic_key)``."""

    key, key_id = load_or_create_suppression_key(data_dir)
    semantic_key = semantic_key_hash(
        kind=kind,
        intent=intent,
        subject_json=subject_json,
        semantic_text=semantic_text,
    )
    signature = compute_signature(
        key,
        kind=kind,
        intent=intent,
        subject_json=subject_json,
        semantic_key=semantic_key,
        algorithm_version=algorithm_version,
    )
    return signature, key_id, semantic_key


def suppression_exists(
    conn: sqlite3.Connection, signature: str
) -> tuple[str, str] | None:
    """Return ``(suppression_id, key_id)`` when the signature is suppressed."""

    row = conn.execute(
        "SELECT id, key_id FROM memory_suppressions WHERE signature = ?",
        (signature,),
    ).fetchone()
    if row is None:
        return None
    return str(row["id"]), str(row["key_id"])


def create_suppression(
    conn: sqlite3.Connection,
    *,
    signature: str,
    key_id: str,
    reason_code: str | None,
    now: Any,
    algorithm_version: str = SUPPRESSION_ALGORITHM_VERSION,
) -> str:
    """Insert a suppression row (idempotent per signature) and return its id."""

    from ..domain.validation import format_timestamp

    existing = conn.execute(
        "SELECT id FROM memory_suppressions WHERE signature = ?", (signature,)
    ).fetchone()
    if existing is not None:
        return str(existing["id"])
    suppression_id = str(uuid.uuid4())
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_suppressions("
        "id, signature, key_id, algorithm_version, reason_code, "
        "forgotten_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        (
            suppression_id,
            signature,
            key_id,
            algorithm_version,
            reason_code,
            stamp,
            stamp,
        ),
    )
    return suppression_id


def delete_suppression(
    conn: sqlite3.Connection, suppression_id: str
) -> dict[str, Any] | None:
    """Release one suppression by id; returns the released row or ``None``."""

    from ..domain.validation import coerce_uuid

    canonical_id = coerce_uuid(suppression_id, field="suppression_id")
    row = conn.execute(
        "SELECT id, algorithm_version, forgotten_at FROM memory_suppressions "
        "WHERE id = ?",
        (canonical_id,),
    ).fetchone()
    if row is None:
        return None
    conn.execute(
        "DELETE FROM memory_suppressions WHERE id = ?", (canonical_id,)
    )
    return {
        "suppression_id": str(row["id"]),
        "algorithm_version": str(row["algorithm_version"]),
        "forgotten_at": str(row["forgotten_at"]),
    }


def suppression_payload(
    suppression_id: str, signature: str, key_id: str
) -> Mapping[str, Any]:
    """Return the minimal DTO returned to a forget caller."""

    return {
        "suppression_id": suppression_id,
        "key_id": key_id,
        "algorithm_version": SUPPRESSION_ALGORITHM_VERSION,
        "signature_length": len(signature),
    }
