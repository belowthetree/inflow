"""Tool registration, argument validation, permission checks, and auditing.

The registry is the *only* place tools are invoked.  A model (or a
deterministic planner) asks for a tool by name; the registry validates the
request against the :class:`~infoworld.agent.types.AgentPolicy`, validates the
arguments against the tool's JSON-Schema subset, calls the handler, bounds the
result size, and writes an audit row for every attempt (including denials).

Policy denials are data, not exceptions: they are returned as
``{"ok": False, "error": {...}}`` envelopes and fed back to the model as tool
results.  Handlers are never called for an unknown, unauthorised, unconfirmed,
or invalid request.
"""

from __future__ import annotations

import copy
import json
import math
from types import MappingProxyType
from typing import Any, Callable, Mapping

from ..domain.errors import InfoWorldError, ValidationError
from .audit import AgentAuditStore
from .types import AgentPolicy, ToolContext, ToolSpec

__all__ = [
    "ToolRegistry",
    "parameters_schema",
    "summarize_arguments",
]

#: Default JSON-Schema bounds when a tool does not specify its own.
DEFAULT_MAX_STRING_LENGTH = 20_000
DEFAULT_MAX_ARRAY_ITEMS = 100

#: Values never truncated by the output limiter (stable identifiers).
_EXEMPT_RESULT_KEYS = frozenset({"ok", "code", "id", "item_id"})

#: Argument names whose values are never written to the audit log.
_SENSITIVE_ARGUMENT_KEYS = frozenset(
    {"api_key", "token", "password", "secret"}
)

_MAX_SUMMARY_STRING_CHARS = 200
_MAX_SUMMARY_JSON_CHARS = 1_000

_TYPE_CHECKERS: dict[str, Callable[[Any], bool]] = {
    "string": lambda value: isinstance(value, str),
    "integer": lambda value: isinstance(value, int)
    and not isinstance(value, bool),
    "number": lambda value: isinstance(value, (int, float))
    and not isinstance(value, bool),
    "boolean": lambda value: isinstance(value, bool),
    "array": lambda value: isinstance(value, (list, tuple)),
    "object": lambda value: isinstance(value, Mapping),
    "null": lambda value: value is None,
}


def parameters_schema(spec: ToolSpec) -> dict[str, Any]:
    """Return ``spec`` as an OpenAI-style tool definition."""

    if not isinstance(spec, ToolSpec):
        raise ValidationError("spec must be a ToolSpec", field="spec")
    return {
        "type": "function",
        "function": {
            "name": spec.name,
            "description": spec.description,
            "parameters": copy.deepcopy(spec.parameters),
        },
    }


def summarize_arguments(
    arguments: Any,
    *,
    max_string_chars: int = _MAX_SUMMARY_STRING_CHARS,
    max_json_chars: int = _MAX_SUMMARY_JSON_CHARS,
) -> dict[str, Any]:
    """Build the bounded, desensitised argument summary used for auditing.

    String values are clipped, values under ``api_key``/``token``/
    ``password``/``secret`` keys (case-insensitive, at any depth) become
    ``"***"``, and the final encoded JSON is capped at ``max_json_chars``.
    The return value is always a JSON-safe ``dict``.
    """

    if isinstance(arguments, Mapping):
        summary: dict[str, Any] = _summary_mapping(
            arguments, max_string_chars, depth=0
        )
    else:
        summary = {"value": _summary_value(arguments, max_string_chars)}
    try:
        encoded = json.dumps(summary, ensure_ascii=False)
    except (TypeError, ValueError):  # pragma: no cover - summary is JSON-safe
        return {"_truncated": True}
    if len(encoded) <= max_json_chars:
        return summary
    preview = encoded[:max_json_chars]
    wrapper: dict[str, Any] = {"_truncated": True, "preview": preview}
    while preview:
        encoded_wrapper = json.dumps(wrapper, ensure_ascii=False)
        if len(encoded_wrapper) <= max_json_chars:
            return wrapper
        overflow = len(encoded_wrapper) - max_json_chars
        preview = preview[: max(0, len(preview) - (overflow + 4))]
        wrapper = {"_truncated": True, "preview": preview}
    return {"_truncated": True}


def _summary_mapping(
    arguments: Mapping[Any, Any], max_string_chars: int, *, depth: int
) -> dict[str, Any]:
    return {
        str(key): (
            "***"
            if str(key).casefold() in _SENSITIVE_ARGUMENT_KEYS
            else _summary_value(item, max_string_chars, depth=depth + 1)
        )
        for key, item in arguments.items()
    }


def _summarize_for_audit(
    arguments: Any, allowed: frozenset[str] | None
) -> dict[str, Any]:
    """Summarise arguments for the audit log, optionally field-whitelisted.

    Tools that declare ``audit_arguments`` record only those keys, so free text
    (queries, titles, content) and opaque targets (refs, cursors) never reach
    ``agent_audit`` even when the model supplied them.
    """

    if allowed is None:
        return summarize_arguments(arguments)
    if isinstance(arguments, Mapping):
        filtered = {
            str(key): value
            for key, value in arguments.items()
            if str(key) in allowed
        }
    else:
        filtered = {}
    return summarize_arguments(filtered)


def _summary_value(value: Any, max_string_chars: int, *, depth: int = 0) -> Any:
    if depth > 10:
        return str(value)[:max_string_chars]
    if value is None or isinstance(value, (bool, int)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else str(value)
    if isinstance(value, str):
        return value[:max_string_chars]
    if isinstance(value, Mapping):
        return _summary_mapping(value, max_string_chars, depth=depth)
    if isinstance(value, (list, tuple)):
        return [
            _summary_value(item, max_string_chars, depth=depth + 1)
            for item in value
        ]
    if isinstance(value, (set, frozenset)):
        return [
            _summary_value(item, max_string_chars, depth=depth + 1)
            for item in sorted(value, key=repr)
        ]
    return str(value)[:max_string_chars]


class ToolRegistry:
    """An ordered, name-unique collection of :class:`ToolSpec` values."""

    def __init__(self, audit: AgentAuditStore | None = None) -> None:
        self._specs: dict[str, ToolSpec] = {}
        #: Optional audit sink; can also be overridden per invocation.
        self.audit = audit

    # ------------------------------------------------------------------
    # Registration and lookup
    # ------------------------------------------------------------------
    def register(self, spec: ToolSpec) -> None:
        """Register ``spec``, rejecting duplicate tool names."""

        if not isinstance(spec, ToolSpec):
            raise ValidationError("spec must be a ToolSpec", field="spec")
        if spec.name in self._specs:
            raise ValidationError(
                f"tool already registered: {spec.name}",
                code="duplicate_tool",
                field="name",
                details={"tool": spec.name},
            )
        self._specs[spec.name] = spec

    def get(self, name: str) -> ToolSpec | None:
        """Return the tool named ``name``, or ``None`` when it is unknown."""

        if not isinstance(name, str):
            return None
        return self._specs.get(name)

    def names(self) -> tuple[str, ...]:
        """Return registered tool names in stable registration order."""

        return tuple(self._specs)

    def specs(self) -> tuple[ToolSpec, ...]:
        """Return registered specs in stable registration order."""

        return tuple(self._specs.values())

    # ------------------------------------------------------------------
    # Invocation
    # ------------------------------------------------------------------
    def invoke(
        self,
        name: str,
        arguments: Mapping[str, Any],
        *,
        context: ToolContext,
        policy: AgentPolicy,
        audit: AgentAuditStore | None = None,
    ) -> dict[str, Any]:
        """Validate and run one tool call, returning a result envelope.

        ``audit`` overrides the registry-level sink for this call (the
        :class:`~infoworld.agent.engine.AgentEngine` uses it to forward the
        audit store it was constructed with).  The method never raises for
        policy or handler failures.
        """

        if not isinstance(context, ToolContext):
            raise ValidationError(
                "context must be a ToolContext", field="context"
            )
        if not isinstance(policy, AgentPolicy):
            raise ValidationError("policy must be an AgentPolicy", field="policy")
        store = audit if audit is not None else self.audit

        tool_name = _clip_text(name, 200) if isinstance(name, str) else "unknown"
        if not tool_name:
            tool_name = "unknown"
        spec = self._specs.get(tool_name)

        if spec is None:
            envelope = _error_envelope(
                "tool_not_found",
                f"tool is not registered: {tool_name}",
                details={"tool": tool_name},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk="unknown",
                scopes=(),
                arguments=arguments,
                outcome="denied",
                error_code="tool_not_found",
                confirmed=False,
            )
            return envelope

        # 1. Scope check: every scope required by the tool must be allowed.
        required_scopes = sorted(spec.scopes)
        missing_scopes = [
            scope for scope in required_scopes if scope not in policy.allowed_scopes
        ]
        if missing_scopes:
            envelope = _error_envelope(
                "scope_not_allowed",
                "tool requires scopes that the policy does not allow",
                details={
                    "tool": tool_name,
                    "required_scopes": required_scopes,
                    "missing_scopes": missing_scopes,
                },
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments,
                outcome="denied",
                error_code="scope_not_allowed",
                confirmed=False,
            )
            return envelope

        # 2. Write check.
        if spec.risk != "read" and not policy.allow_writes:
            envelope = _error_envelope(
                "write_not_allowed",
                "tool writes are disabled by policy",
                details={"tool": tool_name, "risk": spec.risk},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments,
                outcome="denied",
                error_code="write_not_allowed",
                confirmed=False,
            )
            return envelope

        # 3. Confirmation check.
        needs_confirmation = spec.risk in policy.require_confirmation
        is_confirmed = needs_confirmation and (
            tool_name in context.confirmed_tools
            or tool_name in policy.confirmed_tools
        )
        if needs_confirmation and not is_confirmed:
            envelope = _error_envelope(
                "confirmation_required",
                "tool requires explicit confirmation",
                details={"risk": spec.risk, "tool": tool_name},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments,
                outcome="needs_confirmation",
                error_code="confirmation_required",
                confirmed=False,
            )
            return envelope

        # 4. Argument shape and JSON-Schema subset validation.
        if not isinstance(arguments, Mapping):
            envelope = _error_envelope(
                "invalid_arguments",
                "arguments must be a JSON object",
                details={"field": "arguments"},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments,
                outcome="error",
                error_code="invalid_arguments",
                confirmed=is_confirmed,
            )
            return envelope
        try:
            arguments_copy = copy.deepcopy(dict(arguments))
        except Exception:
            arguments_copy = dict(arguments)
        argument_error = _validate_arguments(arguments_copy, spec.parameters)
        if argument_error is not None:
            envelope = _error_envelope(
                "invalid_arguments",
                str(argument_error["message"]),
                details=argument_error["details"],
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments_copy,
                outcome="error",
                error_code="invalid_arguments",
                confirmed=is_confirmed,
            )
            return envelope

        # 5. Call the handler.  Handlers get an immutable shallow mapping.
        handler_arguments: Mapping[str, Any] = MappingProxyType(arguments_copy)
        try:
            result = spec.handler(handler_arguments, context)
        except InfoWorldError as exc:
            envelope = _error_envelope(
                exc.code,
                exc.message,
                details=_safe_details(
                    exc.details, allowed=spec.audit_error_details
                ),
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments_copy,
                outcome="error",
                error_code=exc.code,
                confirmed=is_confirmed,
            )
            return envelope
        except Exception:
            envelope = _error_envelope(
                "internal_error",
                "internal error",
                details={},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments_copy,
                outcome="error",
                error_code="internal_error",
                confirmed=is_confirmed,
            )
            return envelope

        if not isinstance(result, dict):
            envelope = _error_envelope(
                "internal_error",
                "tool returned an invalid result",
                details={},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments_copy,
                outcome="error",
                error_code="internal_error",
                confirmed=is_confirmed,
            )
            return envelope

        # Guarantee the documented success envelope; a handler that already
        # sets "ok" keeps full control over its own value.
        if "ok" not in result:
            result = {"ok": True, **result}

        try:
            result = _limit_result(result, policy.max_tool_output_chars)
        except (TypeError, ValueError, RecursionError):
            envelope = _error_envelope(
                "internal_error",
                "tool returned an invalid result",
                details={},
                operation=tool_name,
            )
            self._audit_attempt(
                store,
                context,
                spec=spec,
                tool=tool_name,
                risk=spec.risk,
                scopes=spec.scopes,
                arguments=arguments_copy,
                outcome="error",
                error_code="internal_error",
                confirmed=is_confirmed,
            )
            return envelope

        succeeded = result.get("ok") is not False
        error_code: str | None = None
        if not succeeded:
            error = result.get("error")
            if isinstance(error, Mapping):
                candidate = error.get("code")
                if isinstance(candidate, str) and candidate.strip():
                    error_code = candidate.strip()[:200]
        self._audit_attempt(
            store,
            context,
            spec=spec,
            tool=tool_name,
            risk=spec.risk,
            scopes=spec.scopes,
            arguments=arguments_copy,
            outcome="ok" if succeeded else "error",
            error_code=error_code,
            confirmed=is_confirmed,
        )
        return result

    # ------------------------------------------------------------------
    # Auditing
    # ------------------------------------------------------------------
    def _audit_attempt(
        self,
        store: AgentAuditStore | None,
        context: ToolContext,
        *,
        tool: str,
        risk: str,
        scopes: Any,
        arguments: Any,
        outcome: str,
        error_code: str | None,
        confirmed: bool,
        spec: ToolSpec | None = None,
    ) -> None:
        if store is None:
            return
        try:
            store.record(
                session_id=context.session_id,
                tool=tool,
                risk=risk,
                scopes=scopes,
                arguments=_summarize_for_audit(
                    arguments,
                    spec.audit_arguments if spec is not None else None,
                ),
                outcome=outcome,
                error_code=error_code,
                confirmed=confirmed,
                actor=context.actor,
            )
        except Exception:
            # Auditing must never break the invocation being audited.
            return


# ----------------------------------------------------------------------
# Argument validation (dependency-free JSON-Schema subset)
# ----------------------------------------------------------------------
def _validate_arguments(
    arguments: Mapping[str, Any], schema: Mapping[str, Any]
) -> dict[str, Any] | None:
    """Validate ``arguments`` against the supported JSON-Schema subset.

    Returns ``None`` when valid, otherwise an error description with a stable
    ``message`` and ``details.field``.
    """

    raw_properties = schema.get("properties")
    properties: dict[str, Any] = (
        dict(raw_properties) if isinstance(raw_properties, Mapping) else {}
    )
    required = schema.get("required")
    if isinstance(required, (list, tuple)):
        for field_name in required:
            if not isinstance(field_name, str):
                continue
            if field_name not in arguments:
                return {
                    "message": f"missing required argument: {field_name}",
                    "details": {"field": field_name, "reason": "required"},
                }

    additional_allowed = schema.get("additionalProperties") is True
    if not additional_allowed:
        for key in arguments:
            if not isinstance(key, str):
                return {
                    "message": "argument names must be text",
                    "details": {"field": _field_name(key)},
                }
            if key not in properties:
                return {
                    "message": f"unknown argument: {key}",
                    "details": {"field": key, "reason": "unknown_property"},
                }

    for key, value in arguments.items():
        property_schema = properties.get(key)
        if not isinstance(property_schema, Mapping):
            continue
        field_name = _field_name(key)
        expected = property_schema.get("type")
        expected_types: list[str] = []
        if isinstance(expected, str):
            expected_types = [expected]
        elif isinstance(expected, (list, tuple)):
            expected_types = [item for item in expected if isinstance(item, str)]
        known_types = [
            item for item in expected_types if item in _TYPE_CHECKERS
        ]
        if known_types and not any(
            _TYPE_CHECKERS[item](value) for item in known_types
        ):
            expected_text = " or ".join(expected_types)
            return {
                "message": f"argument {field_name} must be a {expected_text}",
                "details": {
                    "field": field_name,
                    "expected": expected_types,
                },
            }
        if isinstance(value, str):
            max_length = _schema_int(
                property_schema, "maxLength", DEFAULT_MAX_STRING_LENGTH
            )
            if len(value) > max_length:
                return {
                    "message": (
                        f"argument {field_name} must be at most "
                        f"{max_length} characters"
                    ),
                    "details": {
                        "field": field_name,
                        "max_length": max_length,
                    },
                }
        elif isinstance(value, (list, tuple)):
            max_items = _schema_int(
                property_schema, "maxItems", DEFAULT_MAX_ARRAY_ITEMS
            )
            if len(value) > max_items:
                return {
                    "message": (
                        f"argument {field_name} must have at most "
                        f"{max_items} items"
                    ),
                    "details": {
                        "field": field_name,
                        "max_items": max_items,
                    },
                }
    return None


def _schema_int(schema: Mapping[str, Any], key: str, default: int) -> int:
    value = schema.get(key)
    if isinstance(value, bool) or not isinstance(value, int):
        return default
    if value < 0:
        return default
    return value


def _field_name(key: Any) -> str:
    return key if isinstance(key, str) else str(key)[:100]


# ----------------------------------------------------------------------
# Output size limiting
# ----------------------------------------------------------------------
def _encoded_size(value: Any) -> int:
    return len(json.dumps(value, ensure_ascii=False, indent=2))


def _limit_result(result: dict[str, Any], limit: int) -> dict[str, Any]:
    """Bound a tool result to ``limit`` encoded JSON characters.

    Strings outside the stable-identifier keys are clipped first, then list
    items are dropped from the end, and ``output_truncated`` is always added
    when anything was removed.  The returned value is always a ``dict``.
    """

    if _encoded_size(result) <= limit:
        return result
    flagged = dict(result)
    flagged["output_truncated"] = True

    trimmed = _truncate_long_strings(flagged, limit)
    if _encoded_size(trimmed) <= limit:
        return trimmed

    dropped = _drop_list_items(trimmed, limit)
    if _encoded_size(dropped) <= limit:
        return dropped

    return _fallback_fit(result, limit)


def _map_strings(value: Any, cap: int, *, key: str | None = None) -> Any:
    if isinstance(value, str):
        if key is not None and key in _EXEMPT_RESULT_KEYS:
            return value
        return value[:cap]
    if isinstance(value, Mapping):
        return {
            str(item_key): _map_strings(item, cap, key=str(item_key))
            for item_key, item in value.items()
        }
    if isinstance(value, (list, tuple)):
        return [_map_strings(item, cap) for item in value]
    return value


def _truncate_long_strings(root: dict[str, Any], limit: int) -> dict[str, Any]:
    cap = max(64, min(2_000, limit // 4))
    current = _map_strings(root, cap)
    for _ in range(10):
        if _encoded_size(current) <= limit:
            break
        if cap <= 16:
            break
        cap = max(16, cap // 2)
        current = _map_strings(root, cap)
    return current


def _collect_lists(value: Any) -> list[list[Any]]:
    found: list[list[Any]] = []

    def walk(item: Any) -> None:
        if isinstance(item, list):
            found.append(item)
            for child in item:
                walk(child)
        elif isinstance(item, Mapping):
            for child in item.values():
                walk(child)

    walk(value)
    return found


def _drop_list_items(root: dict[str, Any], limit: int) -> dict[str, Any]:
    while True:
        size = _encoded_size(root)
        if size <= limit:
            return root
        lists = [item for item in _collect_lists(root) if item]
        if not lists:
            return root
        target = max(lists, key=len)
        try:
            average = max(
                1,
                len(json.dumps(target, ensure_ascii=False, indent=2))
                // len(target),
            )
        except (TypeError, ValueError):  # pragma: no cover - JSON-safe input
            average = 1
        drop = min(len(target), max(1, (size - limit) // average + 1))
        del target[-drop:]


def _fallback_fit(original: dict[str, Any], limit: int) -> dict[str, Any]:
    fallback: dict[str, Any] = {"output_truncated": True}
    if isinstance(original.get("ok"), bool):
        fallback["ok"] = original["ok"]
    for key in ("code", "id", "item_id"):
        value = original.get(key)
        if isinstance(value, str) and len(value) <= 200:
            fallback[key] = value
    for key in ("id", "item_id", "code", "ok"):
        if _encoded_size(fallback) <= limit:
            break
        fallback.pop(key, None)
    if _encoded_size(fallback) > limit:  # pragma: no cover - limit >= 256
        return {"output_truncated": True}
    return fallback


# ----------------------------------------------------------------------
# Envelope helpers
# ----------------------------------------------------------------------
def _error_envelope(
    code: str,
    message: str,
    *,
    details: Mapping[str, Any] | None = None,
    operation: str,
) -> dict[str, Any]:
    return {
        "ok": False,
        "error": {
            "code": code,
            "message": message,
            "details": dict(details or {}),
            "operation": operation,
        },
    }


def _safe_details(
    details: Mapping[str, Any] | None,
    *,
    allowed: frozenset[str] | None = None,
) -> dict[str, Any]:
    """Convert error details to a conservative, optionally filtered dictionary.

    ``allowed=None`` keeps the historical behaviour.  A tool that declares
    ``audit_error_details`` keeps only those flat keys, so nested or free-text
    values cannot echo a query, ref, path, or content back to the model or the
    audit log.
    """

    converted = _summary_value(dict(details or {}), 2_000)
    if not isinstance(converted, dict):
        return {}
    if allowed is None:
        return converted
    return {
        key: value
        for key, value in converted.items()
        if key in allowed and not isinstance(value, (Mapping, list, tuple))
    }


def _clip_text(value: str, maximum: int) -> str:
    return value.strip()[:maximum]
