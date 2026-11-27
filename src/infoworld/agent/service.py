"""Service-level orchestration for agent questions.

:class:`AgentService` is the thin bridge between :class:`InfoService` and the
tool-orchestration layer.  It builds the real information tools
(:func:`~infoworld.agent.tools.build_info_tools`), owns the audit trail, and
runs one of two paths:

* **llm** - the generic :class:`~infoworld.agent.engine.AgentEngine` tool
  loop with the configured chat provider;
* **deterministic** - a fixed, fully offline plan through the same registry
  and policy: ``info_search`` first, then ``info_ask`` (extractive) when the
  library actually has evidence.

``auto`` picks the LLM path only when the provider reports itself available,
so offline installations never depend on a model.  Tool calls in both paths go
through the registry, which enforces scopes/confirmation and writes audit rows.

Constructor work is cheap and side-effect free (no DB writes, no service
calls): :class:`InfoService` caches one instance for its ``agent_ask`` entry
point.
"""

from __future__ import annotations

from dataclasses import replace
from typing import TYPE_CHECKING, Any, Callable, Mapping

from ..domain.errors import InfoWorldError, ValidationError
from ..rag.answer import NO_ANSWER_TEXT
from ..rag.chat import ChatError
from .audit import AgentAuditStore
from .engine import AgentEngine
from .registry import summarize_arguments
from .tools import MEMORY_READ_SCOPE, build_info_tools
from .types import (
    MAX_SESSION_ID_LENGTH,
    AgentPolicy,
    ToolCallRecord,
    ToolContext,
)

if TYPE_CHECKING:  # pragma: no cover - typing only, avoids import cycles
    from ..services.info_service import InfoService

__all__ = ["AgentService", "normalize_session_id"]

READ_SCOPE = "info:read"
WRITE_SCOPE = "info:write"

_AGENT_MODES = ("auto", "llm", "deterministic")
_MAX_LIMIT = 20
_DEFAULT_LIMIT = 8


class AgentService:
    """Run LLM-driven or deterministic tool plans against one InfoService."""

    def __init__(
        self,
        service: "InfoService",
        *,
        chat_provider: Any = None,
        audit: Any = None,
        allow_writes: bool = False,
    ) -> None:
        if service is None:
            raise ValidationError("service is required", field="service")
        if not isinstance(allow_writes, bool):
            raise ValidationError(
                "allow_writes must be a boolean", field="allow_writes"
            )
        self._service = service
        self._chat_provider = chat_provider
        self._allow_writes = allow_writes

        if audit is None:
            database = getattr(service, "_db", None)
            if (
                database is None
                or not hasattr(database, "read")
                or not hasattr(database, "transaction")
            ):
                raise ValidationError(
                    "service must expose a database for agent auditing",
                    field="service",
                )
            audit = AgentAuditStore(database)
        elif not hasattr(audit, "record") or not hasattr(audit, "list"):
            raise ValidationError(
                "audit must expose record() and list()", field="audit"
            )
        self._audit = audit

        self._registry = build_info_tools(
            service, allow_writes=allow_writes, allow_memory=True
        )
        # Deterministic plans invoke tools directly through the registry, so
        # the registry needs the audit sink as well as the engine.
        self._registry.audit = audit
        self._engine = AgentEngine(self._registry, audit=audit)
        memory_scope = frozenset({MEMORY_READ_SCOPE})
        self._base_policy = AgentPolicy(
            allowed_scopes=(
                frozenset({READ_SCOPE, WRITE_SCOPE}) | memory_scope
                if allow_writes
                else frozenset({READ_SCOPE}) | memory_scope
            ),
            allow_writes=allow_writes,
        )

    # ------------------------------------------------------------------
    # Entry points
    # ------------------------------------------------------------------
    def run(
        self,
        question: str,
        *,
        session_id: str,
        mode: str = "auto",
        limit: int = _DEFAULT_LIMIT,
        confirmed_tools: frozenset[str] = frozenset(),
    ) -> dict[str, Any]:
        """Answer ``question`` and return a JSON-safe agent payload."""

        return self.run_stream(
            question,
            session_id=session_id,
            mode=mode,
            limit=limit,
            confirmed_tools=confirmed_tools,
        )

    def run_stream(
        self,
        question: str,
        *,
        session_id: str,
        mode: str = "auto",
        limit: int = _DEFAULT_LIMIT,
        confirmed_tools: frozenset[str] = frozenset(),
        on_event: Callable[[Mapping[str, Any]], None] | None = None,
        cancel: Callable[[], bool] | None = None,
    ) -> dict[str, Any]:
        """Answer ``question`` while reporting progress through ``on_event``.

        ``on_event`` receives JSON-safe ``{"type": "text", "text": ...}`` and
        ``{"type": "tool", "phase": "start"|"end", "name": ..., "ok": ...}``
        events in production order.  ``cancel`` is polled by the engine (and by
        the provider inside a stream); a cancelled LLM run ends with status
        ``"cancelled"`` and the partial answer.  Event delivery is best effort:
        a failing observer never aborts the run.
        """

        question_text, resolved_mode, limit_value = self.validate_request(
            question, mode=mode, limit=limit
        )
        confirmed = _confirmed_tools(confirmed_tools)
        _validate_hooks(on_event, cancel)

        if resolved_mode == "llm":
            if not self._provider_available():
                raise ChatError(
                    "chat provider is unavailable",
                    code="llm_unavailable",
                    details={
                        "provider": getattr(
                            self._chat_provider, "provider_id", "none"
                        )
                    },
                )
            return self._run_llm(
                question_text,
                session_id=session_id,
                confirmed_tools=confirmed,
                on_event=on_event,
                cancel=cancel,
            )
        if resolved_mode == "auto" and self._provider_available():
            return self._run_llm(
                question_text,
                session_id=session_id,
                confirmed_tools=confirmed,
                on_event=on_event,
                cancel=cancel,
            )
        return self._run_deterministic(
            question_text,
            session_id=session_id,
            limit=limit_value,
            confirmed_tools=confirmed,
            on_event=on_event,
            cancel=cancel,
        )

    @staticmethod
    def validate_request(
        question: Any,
        *,
        mode: Any = "auto",
        limit: Any = _DEFAULT_LIMIT,
    ) -> tuple[str, str, int]:
        """Validate the parameters shared by ``agent_ask`` and ``agent_start``."""

        return _question(question), _agent_mode(mode), _limit(limit)

    def audit(
        self,
        *,
        session_id: str | None = None,
        limit: int = 50,
    ) -> list[dict[str, Any]]:
        """Return recent tool-audit rows (masked arguments, newest first)."""

        return self._audit.list(session_id=session_id, limit=limit)

    # ------------------------------------------------------------------
    # LLM path
    # ------------------------------------------------------------------
    def _run_llm(
        self,
        question: str,
        *,
        session_id: str,
        confirmed_tools: frozenset[str],
        on_event: Callable[[Mapping[str, Any]], None] | None = None,
        cancel: Callable[[], bool] | None = None,
    ) -> dict[str, Any]:
        policy = replace(
            self._base_policy, confirmed_tools=confirmed_tools
        )
        result = self._engine.run(
            question,
            provider=self._chat_provider,
            policy=policy,
            session_id=session_id,
            confirmed_tools=confirmed_tools,
            on_event=on_event,
            cancel=cancel,
        )
        return {"mode": "llm", **result.to_dict()}

    # ------------------------------------------------------------------
    # Deterministic path
    # ------------------------------------------------------------------
    def _run_deterministic(
        self,
        question: str,
        *,
        session_id: str,
        limit: int,
        confirmed_tools: frozenset[str],
        on_event: Callable[[Mapping[str, Any]], None] | None = None,
        cancel: Callable[[], bool] | None = None,
    ) -> dict[str, Any]:
        policy = replace(
            self._base_policy, confirmed_tools=confirmed_tools
        )
        context = ToolContext(
            session_id=session_id, confirmed_tools=confirmed_tools
        )
        trace: list[ToolCallRecord] = []

        if _cancel_requested(cancel):
            return _deterministic_cancelled(context, trace)

        search_arguments = {
            "query": question,
            "limit": limit,
            "mode": "hybrid",
        }
        _emit(
            on_event,
            {"type": "tool", "phase": "start", "name": "info_search"},
        )
        search_result = self._invoke(
            "info_search", search_arguments, context, policy
        )
        _emit(
            on_event,
            {
                "type": "tool",
                "phase": "end",
                "name": "info_search",
                "ok": not _failed(search_result),
            },
        )
        trace.append(
            _trace_record(
                "info_search",
                search_result,
                search_arguments,
                policy=policy,
                context=context,
            )
        )
        if _failed(search_result):
            _raise_tool_error(search_result, "info_search")

        count = search_result.get("count")
        if not isinstance(count, int) or count <= 0:
            payload = {
                "mode": "deterministic",
                "status": "no_answer",
                "answer": NO_ANSWER_TEXT,
                "citations": [],
                "steps": 2,
                "tool_trace": [record.to_dict() for record in trace],
                "session_id": context.session_id,
            }
            _emit(on_event, {"type": "text", "text": NO_ANSWER_TEXT})
            return payload

        if _cancel_requested(cancel):
            return _deterministic_cancelled(context, trace)

        ask_arguments = {
            "question": question,
            "limit": limit,
            "mode": "extractive",
        }
        _emit(
            on_event,
            {"type": "tool", "phase": "start", "name": "info_ask"},
        )
        ask_result = self._invoke(
            "info_ask", ask_arguments, context, policy
        )
        _emit(
            on_event,
            {
                "type": "tool",
                "phase": "end",
                "name": "info_ask",
                "ok": not _failed(ask_result),
            },
        )
        trace.append(
            _trace_record(
                "info_ask",
                ask_result,
                ask_arguments,
                policy=policy,
                context=context,
            )
        )
        if _failed(ask_result):
            _raise_tool_error(ask_result, "info_ask")

        status = ask_result.get("status")
        if status not in {"answered", "no_answer"}:
            status = "answered" if ask_result.get("answer") else "no_answer"
        citations = [
            dict(citation)
            for citation in ask_result.get("citations", [])
            if isinstance(citation, Mapping)
        ][:12]
        payload = {
            "mode": "deterministic",
            "status": status,
            "answer": ask_result.get("answer"),
            "citations": citations,
            "steps": 2,
            "tool_trace": [record.to_dict() for record in trace],
            "session_id": context.session_id,
        }
        answer = payload["answer"]
        if isinstance(answer, str) and answer:
            _emit(on_event, {"type": "text", "text": answer})
        return payload

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------
    def _invoke(
        self,
        tool: str,
        arguments: Mapping[str, Any],
        context: ToolContext,
        policy: AgentPolicy,
    ) -> dict[str, Any]:
        return self._registry.invoke(
            tool,
            arguments,
            context=context,
            policy=policy,
            audit=self._audit,
        )

    def _provider_available(self) -> bool:
        provider = self._chat_provider
        if provider is None:
            return False
        available = getattr(provider, "available", None)
        if not callable(available):
            # A provider-like double without ``available`` is assumed usable;
            # ``AgentEngine`` still handles a failing ``chat`` gracefully.
            return callable(getattr(provider, "chat", None))
        try:
            return bool(available())
        except Exception:
            return False


# ----------------------------------------------------------------------
# Module helpers
# ----------------------------------------------------------------------
def _question(value: Any) -> str:
    if not isinstance(value, str):
        raise ValidationError("question must be text", field="question")
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError("question must not be empty", field="question")
    return cleaned


def _agent_mode(value: Any) -> str:
    if not isinstance(value, str):
        raise ValidationError("mode must be text", field="mode")
    cleaned = value.strip().lower()
    if cleaned not in _AGENT_MODES:
        raise ValidationError(
            "mode must be one of: auto, llm, deterministic", field="mode"
        )
    return cleaned


def normalize_session_id(value: Any) -> str | None:
    """Validate an optional caller-supplied session id (``None`` allowed)."""

    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError("session_id must be text", field="session_id")
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError("session_id must not be empty", field="session_id")
    if len(cleaned) > MAX_SESSION_ID_LENGTH:
        raise ValidationError(
            f"session_id must be at most {MAX_SESSION_ID_LENGTH} characters",
            field="session_id",
        )
    return cleaned


def _validate_hooks(
    on_event: Callable[[Mapping[str, Any]], None] | None,
    cancel: Callable[[], bool] | None,
) -> None:
    if on_event is not None and not callable(on_event):
        raise ValidationError("on_event must be callable", field="on_event")
    if cancel is not None and not callable(cancel):
        raise ValidationError("cancel must be callable", field="cancel")


def _cancel_requested(cancel: Callable[[], bool] | None) -> bool:
    if cancel is None:
        return False
    try:
        return bool(cancel())
    except Exception:  # noqa: BLE001 - a broken flag must not break the run
        return False


def _emit(
    on_event: Callable[[Mapping[str, Any]], None] | None,
    event: Mapping[str, Any],
) -> None:
    if on_event is None:
        return
    try:
        on_event(event)
    except Exception:  # noqa: BLE001 - progress reporting is best effort
        return


def _deterministic_cancelled(
    context: ToolContext, trace: list[ToolCallRecord]
) -> dict[str, Any]:
    """Payload for a deterministic run stopped by the caller."""

    return {
        "mode": "deterministic",
        "status": "cancelled",
        "answer": None,
        "citations": [],
        "steps": len(trace),
        "tool_trace": [record.to_dict() for record in trace],
        "session_id": context.session_id,
    }


def _limit(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("limit must be an integer", field="limit")
    if not 1 <= value <= _MAX_LIMIT:
        raise ValidationError(
            f"limit must be between 1 and {_MAX_LIMIT}", field="limit"
        )
    return value


def _confirmed_tools(value: Any) -> frozenset[str]:
    if isinstance(value, str) or not isinstance(
        value, (frozenset, set, list, tuple)
    ):
        raise ValidationError(
            "confirmed_tools must be a collection of tool names",
            field="confirmed_tools",
        )
    confirmed: set[str] = set()
    for item in value:
        if not isinstance(item, str) or not item.strip():
            raise ValidationError(
                "confirmed_tools must contain non-empty names",
                field="confirmed_tools",
            )
        confirmed.add(item.strip())
    return frozenset(confirmed)


def _failed(result: Mapping[str, Any]) -> bool:
    return result.get("ok") is False


def _trace_record(
    name: str,
    result: Mapping[str, Any],
    arguments: Mapping[str, Any],
    *,
    policy: AgentPolicy,
    context: ToolContext,
) -> ToolCallRecord:
    ok = result.get("ok") is not False
    error_code: str | None = None
    if not ok:
        error = result.get("error")
        if isinstance(error, Mapping):
            candidate = error.get("code")
            if isinstance(candidate, str) and candidate.strip():
                error_code = candidate.strip()[:200]
    risk = "read"
    confirmed = bool(
        risk in policy.require_confirmation
        and (
            name in context.confirmed_tools
            or name in policy.confirmed_tools
        )
    )
    return ToolCallRecord(
        name=name,
        ok=ok,
        error_code=error_code,
        confirmed=confirmed,
        arguments=summarize_arguments(arguments),
        risk=risk,
    )


def _raise_tool_error(result: Mapping[str, Any], tool: str) -> None:
    error = result.get("error")
    if isinstance(error, Mapping):
        details = error.get("details")
        raise InfoWorldError(
            str(error.get("message") or f"{tool} failed"),
            code=str(error.get("code") or "tool_error"),
            details=dict(details) if isinstance(details, Mapping) else {},
        )
    raise InfoWorldError(f"{tool} failed", code="tool_error")
