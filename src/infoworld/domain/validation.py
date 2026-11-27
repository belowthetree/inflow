"""Small, dependency-free validation helpers used across the core."""

from __future__ import annotations

import json
import re
import uuid
from datetime import datetime, timezone
from types import MappingProxyType
from typing import Any, Mapping
from urllib.parse import urlsplit

from .enums import ItemFormat
from .errors import InvalidUrlError, StorageError, ValidationError

UTC = timezone.utc

_UUID_RE = re.compile(
    r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-"
    r"[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"
)
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
_OBJECT_KEY_RE = re.compile(r"^[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}$")
_MIME_RE = re.compile(
    r"^[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]{0,126}/"
    r"[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]{0,126}$"
)
_HEADING_RE = re.compile(r"^#{1,6}\s+")
_WHITESPACE_RE = re.compile(r"\s+")

MAX_TITLE_LENGTH = 500
MAX_URL_LENGTH = 4096
MAX_TAGS = 12
MAX_TAG_LENGTH = 32
MAX_CATEGORY_LENGTH = 32


def utc_now() -> datetime:
    """Return the current time as an aware UTC datetime."""

    return datetime.now(UTC)


def ensure_utc(value: datetime, *, field: str = "timestamp") -> datetime:
    """Normalise ``value`` to UTC, rejecting naive datetimes."""

    if not isinstance(value, datetime):
        raise ValidationError(
            f"{field} must be a datetime", field=field
        )
    if value.tzinfo is None or value.utcoffset() is None:
        raise ValidationError(
            f"{field} must be timezone-aware (UTC is required)",
            field=field,
        )
    return value.astimezone(UTC)


def format_timestamp(value: datetime) -> str:
    """Format an aware datetime as a sortable UTC ISO-8601 string."""

    return ensure_utc(value).isoformat(timespec="microseconds")


def parse_timestamp(value: str, *, field: str = "timestamp") -> datetime:
    """Parse a persisted ISO-8601 timestamp and normalise it to UTC."""

    if not isinstance(value, str):
        raise StorageError(
            f"stored {field} is not text", details={"field": field}
        )
    try:
        parsed = datetime.fromisoformat(value)
    except ValueError as exc:
        raise StorageError(
            f"stored {field} is not a valid ISO-8601 timestamp",
            details={"field": field},
        ) from exc
    if parsed.tzinfo is None or parsed.utcoffset() is None:
        raise StorageError(
            f"stored {field} has no timezone", details={"field": field}
        )
    return parsed.astimezone(UTC)


def coerce_uuid(value: str, *, field: str = "id") -> str:
    """Validate a UUID string and return its canonical lower-case form."""

    if not isinstance(value, str) or not _UUID_RE.match(value):
        raise ValidationError(f"{field} must be a UUID string", field=field)
    try:
        return str(uuid.UUID(value))
    except ValueError as exc:  # pragma: no cover - regex already guards shape
        raise ValidationError(
            f"{field} must be a UUID string", field=field
        ) from exc


def is_uuid(value: str) -> bool:
    """Return whether ``value`` is a syntactically valid UUID string."""

    return isinstance(value, str) and bool(_UUID_RE.match(value))


def coerce_sha256(value: str, *, field: str = "sha256") -> str:
    """Validate a SHA-256 hex digest and return it lower-case."""

    if not isinstance(value, str):
        raise ValidationError(f"{field} must be a hex string", field=field)
    lowered = value.lower()
    if not _SHA256_RE.match(lowered):
        raise ValidationError(
            f"{field} must be a 64-character SHA-256 hex digest", field=field
        )
    return lowered


def coerce_object_key(value: str, *, field: str = "object_key") -> str:
    """Validate a content-addressed object key (``ab/cd/<sha256>``)."""

    if not isinstance(value, str) or not _OBJECT_KEY_RE.match(value):
        raise ValidationError(
            f"{field} must have the form 'ab/cd/<sha256>'", field=field
        )
    return value


def normalize_title(value: str, *, field: str = "title") -> str:
    """Trim and collapse whitespace in an explicit title."""

    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    normalized = _WHITESPACE_RE.sub(" ", value).strip()
    if not normalized:
        raise ValidationError(f"{field} must not be empty", field=field)
    if len(normalized) > MAX_TITLE_LENGTH:
        raise ValidationError(
            f"{field} must be at most {MAX_TITLE_LENGTH} characters",
            field=field,
            details={"max_length": MAX_TITLE_LENGTH},
        )
    return normalized


def normalize_tags(value: Any, *, field: str = "tags") -> tuple[str, ...]:
    """Validate display tags as a deduplicated, bounded tuple of strings."""

    if value is None:
        return ()
    if isinstance(value, str) or not isinstance(value, (list, tuple, set, frozenset)):
        raise ValidationError(
            f"{field} must be a sequence of strings", field=field
        )
    normalized: list[str] = []
    seen: set[str] = set()
    for raw in value:
        if not isinstance(raw, str):
            raise ValidationError(
                f"{field} must contain text", field=field
            )
        cleaned = _WHITESPACE_RE.sub(" ", raw.strip().lstrip("#")).strip()
        if not cleaned:
            continue
        if len(cleaned) > MAX_TAG_LENGTH:
            raise ValidationError(
                f"each tag must be at most {MAX_TAG_LENGTH} characters",
                field=field,
            )
        key = cleaned.casefold()
        if key in seen:
            continue
        seen.add(key)
        normalized.append(cleaned)
        if len(normalized) > MAX_TAGS:
            raise ValidationError(
                f"{field} must contain at most {MAX_TAGS} tags", field=field
            )
    return tuple(normalized)


def normalize_category(
    value: str | None, *, field: str = "category"
) -> str | None:
    """Validate an optional short display category."""

    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = _WHITESPACE_RE.sub(" ", value).strip()
    if not cleaned:
        return None
    if len(cleaned) > MAX_CATEGORY_LENGTH:
        raise ValidationError(
            f"{field} must be at most {MAX_CATEGORY_LENGTH} characters",
            field=field,
        )
    return cleaned


def normalize_format(value: str | ItemFormat | None) -> str | None:
    """Validate an optional intrinsic item format and return its enum value."""

    if value is None:
        return None
    if isinstance(value, str) and not value.strip():
        return None
    return ItemFormat.parse(value, field="format").value


def derive_title(text: str, *, fallback: str = "Untitled note") -> str:
    """Derive a short title from the first meaningful line of captured text."""

    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        line = _HEADING_RE.sub("", line).strip()
        if not line:
            continue
        line = _WHITESPACE_RE.sub(" ", line)
        if len(line) > MAX_TITLE_LENGTH:
            return line[: MAX_TITLE_LENGTH - 1].rstrip() + "…"
        return line
    return fallback


def normalize_http_url(value: str, *, field: str = "url") -> str:
    """Validate and lightly normalise an HTTP(S) URL without any network I/O.

    Only ``http`` and ``https`` are accepted.  Embedded credentials,
    whitespace/control characters, missing hosts, and invalid ports are
    rejected so a URL capture cannot smuggle another protocol or secret into
    the database.
    """

    if not isinstance(value, str):
        raise InvalidUrlError(f"{field} must be text", field=field)
    candidate = value.strip()
    if not candidate:
        raise InvalidUrlError(f"{field} must not be empty", field=field)
    if len(candidate) > MAX_URL_LENGTH:
        raise InvalidUrlError(
            f"{field} must be at most {MAX_URL_LENGTH} characters",
            field=field,
        )
    if any(char.isspace() or ord(char) < 0x20 for char in candidate):
        raise InvalidUrlError(
            f"{field} must not contain whitespace or control characters",
            field=field,
        )

    try:
        parts = urlsplit(candidate)
        # Accessing port validates malformed/out-of-range ports.
        port = parts.port
        hostname = parts.hostname
    except ValueError as exc:
        raise InvalidUrlError(f"{field} is malformed", field=field) from exc

    if parts.scheme.lower() not in {"http", "https"}:
        raise InvalidUrlError(
            f"{field} must use http or https", field=field
        )
    if not parts.netloc or not hostname:
        raise InvalidUrlError(f"{field} must include a host", field=field)
    if parts.username is not None or parts.password is not None:
        raise InvalidUrlError(
            f"{field} must not embed credentials", field=field
        )
    if port is not None and not (0 < port < 65536):
        raise InvalidUrlError(f"{field} has an invalid port", field=field)
    return candidate


def normalize_mime_type(value: str | None, *, default: str = "application/octet-stream") -> str:
    """Normalise a MIME type, falling back to ``default`` when absent."""

    if value is None or (isinstance(value, str) and not value.strip()):
        return default
    if not isinstance(value, str):
        raise ValidationError("mime_type must be text", field="mime_type")
    media_type = value.split(";", 1)[0].strip().lower()
    if not _MIME_RE.match(media_type):
        raise ValidationError(
            "mime_type must look like type/subtype", field="mime_type"
        )
    return media_type


def coerce_mapping(
    value: Mapping[str, Any] | None, *, field: str
) -> Mapping[str, Any]:
    """Return an immutable shallow copy of a string-keyed mapping."""

    if value is None:
        return MappingProxyType({})
    if not isinstance(value, Mapping):
        raise ValidationError(f"{field} must be a mapping", field=field)
    copied: dict[str, Any] = {}
    for key, item in value.items():
        if not isinstance(key, str):
            raise ValidationError(
                f"{field} keys must be strings", field=field
            )
        copied[key] = item
    return MappingProxyType(copied)


def ensure_json_mapping(
    value: Mapping[str, Any] | None, *, field: str
) -> dict[str, Any]:
    """Validate that a mapping is JSON-serialisable and return a plain copy."""

    if value is None:
        return {}
    if not isinstance(value, Mapping):
        raise ValidationError(f"{field} must be a mapping", field=field)
    copied: dict[str, Any] = {}
    for key, item in value.items():
        if not isinstance(key, str):
            raise ValidationError(
                f"{field} keys must be strings", field=field
            )
        copied[key] = item
    try:
        json.dumps(copied, ensure_ascii=False, allow_nan=False)
    except (TypeError, ValueError) as exc:
        raise ValidationError(
            f"{field} must contain only JSON-serialisable values",
            field=field,
        ) from exc
    return copied
