"""Structured exceptions raised by the InfoWorld core.

Every error exposed by the domain, storage, and service layers derives from
:class:`InfoWorldError` and carries a stable ``code`` plus optional structured
``details``.  Callers (CLI, IPC, MCP, UI) can therefore map errors to stable
machine-readable responses without parsing message text.
"""

from __future__ import annotations

from typing import Any, Mapping


class InfoWorldError(Exception):
    """Base class for all structured InfoWorld errors."""

    default_code = "infoworld_error"

    def __init__(
        self,
        message: str,
        *,
        code: str | None = None,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.code = code or self.default_code
        self.details: dict[str, Any] = dict(details or {})

    def __str__(self) -> str:
        return f"{self.code}: {self.message}"

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-serialisable representation for API boundaries."""

        return {
            "code": self.code,
            "message": self.message,
            "details": dict(self.details),
        }


class ValidationError(InfoWorldError):
    """Input failed validation before any persistent write happened."""

    default_code = "validation_error"

    def __init__(
        self,
        message: str,
        *,
        field: str | None = None,
        code: str | None = None,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        merged = dict(details or {})
        if field is not None:
            merged.setdefault("field", field)
        super().__init__(message, code=code, details=merged)
        self.field = field


class InvalidUrlError(ValidationError):
    """A URL is malformed or uses a scheme unsupported in this milestone."""

    default_code = "invalid_url"


class InvalidQueryError(ValidationError):
    """A search query cannot be turned into a safe full-text query."""

    default_code = "invalid_query"


class ItemNotFoundError(InfoWorldError):
    """The requested item does not exist (or is soft-deleted)."""

    default_code = "item_not_found"

    def __init__(self, item_id: str) -> None:
        super().__init__(
            f"item not found: {item_id}", details={"item_id": item_id}
        )


class UnsupportedOperationError(InfoWorldError):
    """The operation is intentionally not supported in this milestone."""

    default_code = "unsupported_operation"


class SecurityViolationError(InfoWorldError):
    """The requested operation would violate the security policy."""

    default_code = "security_violation"


class ServiceClosedError(InfoWorldError):
    """The service has already been closed and can no longer be used."""

    default_code = "service_closed"


class MemoryError(InfoWorldError):
    """Base class for persistent-memory failures with stable codes."""

    default_code = "memory_error"


class MemoryNotFoundError(MemoryError):
    """The requested memory entry or revision does not exist."""

    default_code = "memory_not_found"

    def __init__(
        self,
        message: str = "memory entry not found",
        *,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message, details=details)


class MemorySnapshotNotFoundError(MemoryError):
    """No persisted snapshot matches the requested scope, period, and as_of."""

    default_code = "memory_snapshot_not_found"


class MemoryInvalidRefError(MemoryError):
    """An ``iwmem1.`` ref is malformed, unsupported, or tampered with."""

    default_code = "memory_invalid_ref"


class MemoryCursorExpiredError(MemoryError):
    """The paging cursor expired or was already consumed for another query."""

    default_code = "memory_cursor_expired"


class MemoryScopeChangedError(MemoryError):
    """Query, audience, settings, or permission epoch changed under a cursor."""

    default_code = "memory_scope_changed"


class MemoryRevisionConflictError(MemoryError):
    """``expected_revision`` no longer matches the current entry revision."""

    default_code = "memory_revision_conflict"


class MemorySourceChangedError(MemoryError):
    """An evidence source changed revision or hash and must be re-confirmed."""

    default_code = "memory_source_changed"


class MemoryConfirmationRequiredError(MemoryError):
    """A high-risk memory operation needs a target-bound confirmation token."""

    default_code = "memory_confirmation_required"


class MemoryDisabledError(MemoryError):
    """The operation needs behaviour learning, which is currently disabled."""

    default_code = "memory_disabled"


class MemorySuppressedError(MemoryError):
    """A forgotten semantic signature blocks recreating the same memory."""

    default_code = "memory_suppressed"


class MemoryActionConflictError(MemoryError):
    """The same ``action_id`` was replayed with a different normalised payload."""

    default_code = "memory_action_conflict"


class MemorySuppressionKeyError(MemoryError):
    """The suppression signing key is missing or unreadable (fail closed)."""

    default_code = "memory_suppression_key_missing"


class StorageError(InfoWorldError):
    """The SQLite database or metadata store failed."""

    default_code = "storage_error"


class SchemaError(StorageError):
    """The database schema is unavailable or newer than this application."""

    default_code = "schema_error"


class ObjectStoreError(StorageError):
    """Content-addressed object storage failed."""

    default_code = "object_store_error"
