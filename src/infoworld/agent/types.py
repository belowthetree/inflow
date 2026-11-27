"""Immutable value objects for the agent tool-orchestration layer.

The agent package is deliberately transport agnostic: a :class:`ToolSpec`
describes one callable capability, an :class:`AgentPolicy` bounds what the
model may do, and :class:`ToolContext` carries the per-run identity.
:class:`AgentRunResult` and :class:`ToolCallRecord` are the audit-friendly
results returned to the service/API layers.

Everything here is a frozen, slotted dataclass validated at construction time
with the same :class:`~infoworld.domain.errors.ValidationError` used elsewhere
in the core.  No I/O, no SQLite, and no imports outside the domain layer live
in this module.
"""

from __future__ import annotations

import math
import re
from dataclasses import dataclass, field
from typing import Any, Callable, Literal, Mapping

from ..domain.errors import ValidationError

__all__ = [
    "AUDIT_OUTCOMES",
    "AUDIT_OUTCOME_SET",
    "AgentPolicy",
    "AgentRunResult",
    "MAX_ACTOR_LENGTH",
    "MAX_SESSION_ID_LENGTH",
    "MAX_TRACE_TOOL_NAME_LENGTH",
    "RISK_SET",
    "RISK_VALUES",
    "RUN_STATUSES",
    "RUN_STATUS_SET",
    "Risk",
    "RunStatus",
    "ToolCallRecord",
    "ToolContext",
    "ToolSpec",
]

#: Permission/risk level of a tool.
Risk = Literal["read", "low_write", "high_write"]

#: Terminal status of one agent orchestration run.
RunStatus = Literal[
    "answered",
    "no_answer",
    "max_steps",
    "llm_unavailable",
    "policy_denied",
    "empty_reply",
    "cancelled",
]

RISK_VALUES: tuple[str, ...] = ("read", "low_write", "high_write")
RISK_SET = frozenset(RISK_VALUES)

RUN_STATUSES: tuple[str, ...] = (
    "answered",
    "no_answer",
    "max_steps",
    "llm_unavailable",
    "policy_denied",
    "empty_reply",
    "cancelled",
)
RUN_STATUS_SET = frozenset(RUN_STATUSES)

AUDIT_OUTCOMES: tuple[str, ...] = ("ok", "error", "denied", "needs_confirmation")
AUDIT_OUTCOME_SET = frozenset(AUDIT_OUTCOMES)

MAX_SESSION_ID_LENGTH = 200
MAX_ACTOR_LENGTH = 100
MAX_TOOL_NAME_LENGTH = 64
MAX_SCOPE_LENGTH = 200
MAX_ERROR_CODE_LENGTH = 200
MAX_TRACE_TOOL_NAME_LENGTH = 200

_TOOL_NAME_RE = re.compile(r"^[a-z][a-z0-9_]{0,63}$")

_JSON_MAX_DEPTH = 12


def _text(
    value: Any,
    *,
    field_name: str,
    maximum: int | None,
    allow_empty: bool = False,
) -> str:
    """Validate a required text value and return it stripped."""

    if not isinstance(value, str):
        raise ValidationError(f"{field_name} must be text", field=field_name)
    cleaned = value.strip()
    if not cleaned and not allow_empty:
        raise ValidationError(f"{field_name} must not be empty", field=field_name)
    if maximum is not None and len(cleaned) > maximum:
        raise ValidationError(
            f"{field_name} must be at most {maximum} characters",
            field=field_name,
            details={"max_length": maximum},
        )
    return cleaned


def _optional_text(
    value: Any, *, field_name: str, maximum: int | None
) -> str | None:
    """Validate an optional text value (``None`` stays ``None``)."""

    if value is None:
        return None
    cleaned = _text(value, field_name=field_name, maximum=maximum)
    return cleaned


def _bool(value: Any, *, field_name: str) -> bool:
    if not isinstance(value, bool):
        raise ValidationError(f"{field_name} must be a boolean", field=field_name)
    return value


def _int(
    value: Any,
    *,
    field_name: str,
    minimum: int,
    maximum: int | None = None,
) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field_name} must be an integer", field=field_name)
    if value < minimum or (maximum is not None and value > maximum):
        if maximum is None:
            message = f"{field_name} must be at least {minimum}"
        else:
            message = f"{field_name} must be between {minimum} and {maximum}"
        raise ValidationError(message, field=field_name)
    return value


def _string_frozenset(
    value: Any,
    *,
    field_name: str,
    allow_empty: bool = True,
    allowed: frozenset[str] | None = None,
) -> frozenset[str]:
    """Validate a collection of non-empty strings and freeze it."""

    if isinstance(value, str) or not isinstance(
        value, (set, frozenset, list, tuple)
    ):
        raise ValidationError(
            f"{field_name} must be a collection of strings", field=field_name
        )
    cleaned: set[str] = set()
    for item in value:
        if not isinstance(item, str):
            raise ValidationError(
                f"{field_name} must contain only text", field=field_name
            )
        candidate = item.strip()
        if not candidate:
            raise ValidationError(
                f"{field_name} must not contain empty values", field=field_name
            )
        if len(candidate) > MAX_SCOPE_LENGTH:
            raise ValidationError(
                f"{field_name} values must be at most {MAX_SCOPE_LENGTH} characters",
                field=field_name,
            )
        if allowed is not None and candidate not in allowed:
            raise ValidationError(
                f"{field_name} contains an unsupported value: {candidate}",
                field=field_name,
                details={"allowed": sorted(allowed)},
            )
        cleaned.add(candidate)
    if not cleaned and not allow_empty:
        raise ValidationError(f"{field_name} must not be empty", field=field_name)
    return frozenset(cleaned)


def _json_safe(value: Any, *, depth: int = 0) -> Any:
    """Defensively convert a value into a JSON-serialisable structure."""

    if depth > _JSON_MAX_DEPTH:
        return str(value)[:200]
    if value is None or isinstance(value, (bool, int)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else None
    if isinstance(value, str):
        return value
    if isinstance(value, Mapping):
        return {
            str(key): _json_safe(item, depth=depth + 1)
            for key, item in value.items()
        }
    if isinstance(value, (list, tuple, set, frozenset)):
        return [_json_safe(item, depth=depth + 1) for item in value]
    return str(value)[:200]


def _json_safe_mapping(value: Any, *, field_name: str) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise ValidationError(
            f"{field_name} must be a mapping", field=field_name
        )
    converted = _json_safe(value)
    if not isinstance(converted, dict):  # pragma: no cover - defensive guard
        raise ValidationError(
            f"{field_name} must be a mapping", field=field_name
        )
    return converted


def _json_plain(value: Any, *, field_name: str) -> Any:
    """Return a JSON round-tripped plain copy, rejecting non-JSON values."""

    import json

    try:
        encoded = json.dumps(value, ensure_ascii=False, allow_nan=False)
        return json.loads(encoded)
    except (TypeError, ValueError) as exc:
        raise ValidationError(
            f"{field_name} must be JSON-serialisable", field=field_name
        ) from exc


@dataclass(frozen=True, slots=True)
class ToolSpec:
    """One capability exposed to the model.

    ``parameters`` is a small JSON-Schema ``object`` document; the registry
    validates model-provided arguments against a dependency-free subset of it
    (``type``, ``required``, ``properties``, ``additionalProperties``,
    ``maxLength``, ``maxItems``).

    ``audit_arguments``/``audit_error_details`` are optional field whitelists
    for tools whose arguments or error details must never reach the audit log
    verbatim (persistent-memory tools).  ``None`` keeps the historical
    "summarize every argument / keep every detail" behaviour.
    """

    name: str
    description: str
    risk: str
    scopes: frozenset[str]
    parameters: dict[str, Any]
    handler: Callable[[Mapping[str, Any], "ToolContext"], dict[str, Any]]
    audit_arguments: frozenset[str] | None = None
    audit_error_details: frozenset[str] | None = None

    def __post_init__(self) -> None:
        name = _text(
            self.name,
            field_name="name",
            maximum=MAX_TOOL_NAME_LENGTH,
        )
        if not _TOOL_NAME_RE.match(name):
            raise ValidationError(
                "name must match [a-z][a-z0-9_]{0,63}",
                field="name",
                details={"pattern": "[a-z][a-z0-9_]{0,63}"},
            )
        description = _text(
            self.description, field_name="description", maximum=None
        )
        risk = _text(self.risk, field_name="risk", maximum=32)
        if risk not in RISK_SET:
            raise ValidationError(
                "risk must be one of: " + ", ".join(RISK_VALUES),
                field="risk",
                details={"allowed": list(RISK_VALUES)},
            )
        scopes = _string_frozenset(
            self.scopes, field_name="scopes", allow_empty=False
        )
        parameters = self._validated_parameters(self.parameters)
        if not callable(self.handler):
            raise ValidationError(
                "handler must be callable", field="handler"
            )
        object.__setattr__(self, "name", name)
        object.__setattr__(self, "description", description)
        object.__setattr__(self, "risk", risk)
        object.__setattr__(self, "scopes", scopes)
        object.__setattr__(self, "parameters", parameters)
        object.__setattr__(
            self,
            "audit_arguments",
            self._validated_audit_fields(
                self.audit_arguments, field_name="audit_arguments"
            ),
        )
        object.__setattr__(
            self,
            "audit_error_details",
            self._validated_audit_fields(
                self.audit_error_details, field_name="audit_error_details"
            ),
        )

    @staticmethod
    def _validated_audit_fields(
        value: Any, *, field_name: str
    ) -> frozenset[str] | None:
        """Validate an optional audit field whitelist (``None`` = legacy)."""

        if value is None:
            return None
        return _string_frozenset(
            value, field_name=field_name, allow_empty=True
        )

    @staticmethod
    def _validated_parameters(value: Any) -> dict[str, Any]:
        if not isinstance(value, Mapping):
            raise ValidationError(
                "parameters must be a JSON Schema object",
                field="parameters",
            )
        candidate = _json_plain(dict(value), field_name="parameters")
        if not isinstance(candidate, dict) or candidate.get("type") != "object":
            raise ValidationError(
                "parameters must be a JSON Schema with type 'object'",
                field="parameters",
                details={"expected_type": "object"},
            )
        properties = candidate.get("properties")
        if properties is not None and not isinstance(properties, Mapping):
            raise ValidationError(
                "parameters.properties must be an object",
                field="parameters",
            )
        required = candidate.get("required")
        if required is not None and (
            not isinstance(required, list)
            or any(not isinstance(item, str) for item in required)
        ):
            raise ValidationError(
                "parameters.required must be a list of strings",
                field="parameters",
            )
        additional = candidate.get("additionalProperties")
        if additional is not None and not isinstance(
            additional, (bool, Mapping)
        ):
            raise ValidationError(
                "parameters.additionalProperties must be a boolean or object",
                field="parameters",
            )
        return candidate


@dataclass(frozen=True, slots=True)
class AgentPolicy:
    """Bounds applied to every model-initiated tool call of one run."""

    allowed_scopes: frozenset[str] = frozenset({"info:read"})
    allow_writes: bool = False
    require_confirmation: frozenset[str] = frozenset({"high_write"})
    max_steps: int = 8
    max_tool_output_chars: int = 12_000
    confirmed_tools: frozenset[str] = frozenset()

    def __post_init__(self) -> None:
        object.__setattr__(
            self,
            "allowed_scopes",
            _string_frozenset(
                self.allowed_scopes, field_name="allowed_scopes"
            ),
        )
        object.__setattr__(
            self, "allow_writes", _bool(self.allow_writes, field_name="allow_writes")
        )
        object.__setattr__(
            self,
            "require_confirmation",
            _string_frozenset(
                self.require_confirmation,
                field_name="require_confirmation",
                allowed=RISK_SET,
            ),
        )
        object.__setattr__(
            self,
            "max_steps",
            _int(self.max_steps, field_name="max_steps", minimum=1, maximum=20),
        )
        object.__setattr__(
            self,
            "max_tool_output_chars",
            _int(
                self.max_tool_output_chars,
                field_name="max_tool_output_chars",
                minimum=256,
            ),
        )
        object.__setattr__(
            self,
            "confirmed_tools",
            _string_frozenset(
                self.confirmed_tools, field_name="confirmed_tools"
            ),
        )


@dataclass(frozen=True, slots=True)
class ToolContext:
    """Per-run identity passed to every tool handler."""

    session_id: str
    actor: str = "agent"
    confirmed_tools: frozenset[str] = frozenset()

    def __post_init__(self) -> None:
        object.__setattr__(
            self,
            "session_id",
            _text(
                self.session_id,
                field_name="session_id",
                maximum=MAX_SESSION_ID_LENGTH,
            ),
        )
        object.__setattr__(
            self,
            "actor",
            _text(
                self.actor,
                field_name="actor",
                maximum=MAX_ACTOR_LENGTH,
            ),
        )
        object.__setattr__(
            self,
            "confirmed_tools",
            _string_frozenset(
                self.confirmed_tools, field_name="confirmed_tools"
            ),
        )


@dataclass(frozen=True, slots=True)
class ToolCallRecord:
    """Audit-friendly summary of one tool invocation."""

    name: str
    ok: bool
    error_code: str | None = None
    confirmed: bool = False
    arguments: dict[str, Any] = field(default_factory=dict)
    risk: str = "read"

    def __post_init__(self) -> None:
        object.__setattr__(
            self,
            "name",
            _text(
                self.name,
                field_name="name",
                maximum=MAX_TRACE_TOOL_NAME_LENGTH,
            ),
        )
        object.__setattr__(self, "ok", _bool(self.ok, field_name="ok"))
        object.__setattr__(
            self,
            "error_code",
            _optional_text(
                self.error_code,
                field_name="error_code",
                maximum=MAX_ERROR_CODE_LENGTH,
            ),
        )
        object.__setattr__(
            self, "confirmed", _bool(self.confirmed, field_name="confirmed")
        )
        object.__setattr__(
            self,
            "arguments",
            _json_safe_mapping(self.arguments, field_name="arguments"),
        )
        risk = _text(self.risk, field_name="risk", maximum=32)
        if risk not in RISK_SET and risk != "unknown":
            raise ValidationError(
                "risk must be one of: "
                + ", ".join(RISK_VALUES)
                + " or 'unknown'",
                field="risk",
            )
        object.__setattr__(self, "risk", risk)

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for traces and API payloads."""

        return {
            "name": self.name,
            "ok": self.ok,
            "error_code": self.error_code,
            "confirmed": self.confirmed,
            "arguments": _json_safe(self.arguments),
            "risk": self.risk,
        }


@dataclass(frozen=True, slots=True)
class AgentRunResult:
    """Outcome of one :class:`~infoworld.agent.engine.AgentEngine` run."""

    status: str
    answer: str | None = None
    steps: int = 0
    tool_trace: tuple[ToolCallRecord, ...] = ()
    session_id: str = ""
    messages: tuple[dict[str, Any], ...] = ()

    def __post_init__(self) -> None:
        status = _text(self.status, field_name="status", maximum=32)
        if status not in RUN_STATUS_SET:
            raise ValidationError(
                "status is not a supported agent run status",
                field="status",
                details={"allowed": list(RUN_STATUSES)},
            )
        object.__setattr__(self, "status", status)
        if self.answer is not None and not isinstance(self.answer, str):
            raise ValidationError("answer must be text", field="answer")
        object.__setattr__(
            self,
            "steps",
            _int(self.steps, field_name="steps", minimum=0),
        )
        if isinstance(self.tool_trace, ToolCallRecord):
            raise ValidationError(
                "tool_trace must be a sequence of ToolCallRecord",
                field="tool_trace",
            )
        if not isinstance(self.tool_trace, (tuple, list)):
            raise ValidationError(
                "tool_trace must be a sequence of ToolCallRecord",
                field="tool_trace",
            )
        trace = tuple(self.tool_trace)
        for record in trace:
            if not isinstance(record, ToolCallRecord):
                raise ValidationError(
                    "tool_trace must contain only ToolCallRecord values",
                    field="tool_trace",
                )
        object.__setattr__(self, "tool_trace", trace)
        object.__setattr__(
            self,
            "session_id",
            _text(
                self.session_id,
                field_name="session_id",
                maximum=MAX_SESSION_ID_LENGTH,
                allow_empty=True,
            ),
        )
        if not isinstance(self.messages, (tuple, list)):
            raise ValidationError(
                "messages must be a sequence of objects", field="messages"
            )
        plain_messages: list[dict[str, Any]] = []
        for message in self.messages:
            if not isinstance(message, Mapping):
                raise ValidationError(
                    "messages must contain only objects", field="messages"
                )
            converted = _json_safe(message)
            if not isinstance(converted, dict):  # pragma: no cover - guard
                raise ValidationError(
                    "messages must contain only objects", field="messages"
                )
            plain_messages.append(converted)
        object.__setattr__(self, "messages", tuple(plain_messages))

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for API/IPC boundaries."""

        return {
            "status": self.status,
            "answer": self.answer,
            "steps": self.steps,
            "tool_trace": [record.to_dict() for record in self.tool_trace],
            "session_id": self.session_id,
            "messages": [_json_safe(message) for message in self.messages],
        }
