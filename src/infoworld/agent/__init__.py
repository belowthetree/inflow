"""Agent tool orchestration: registry, policy, audit, and the LLM loop.

This package is storage-agnostic except for :class:`~infoworld.agent.audit.
AgentAuditStore`, which reads/writes the ``agent_audit`` table created by the
core schema.  Service/API/MCP layers build a :class:`ToolRegistry`, wrap it in
an :class:`AgentEngine`, and pass a :class:`~infoworld.rag.chat.ChatProvider`
when one is configured.
"""

from .audit import AgentAuditStore
from .engine import (
    DEFAULT_SYSTEM_PROMPT,
    INSUFFICIENT_EVIDENCE,
    MAX_STEPS,
    AgentEngine,
)
from .registry import ToolRegistry, parameters_schema, summarize_arguments
from .types import (
    AUDIT_OUTCOMES,
    AUDIT_OUTCOME_SET,
    MAX_ACTOR_LENGTH,
    MAX_SESSION_ID_LENGTH,
    RISK_SET,
    RISK_VALUES,
    RUN_STATUSES,
    RUN_STATUS_SET,
    AgentPolicy,
    AgentRunResult,
    Risk,
    RunStatus,
    ToolCallRecord,
    ToolContext,
    ToolSpec,
)

__all__ = [
    "AUDIT_OUTCOMES",
    "AUDIT_OUTCOME_SET",
    "AgentAuditStore",
    "AgentEngine",
    "AgentPolicy",
    "AgentRunResult",
    "DEFAULT_SYSTEM_PROMPT",
    "INSUFFICIENT_EVIDENCE",
    "MAX_ACTOR_LENGTH",
    "MAX_SESSION_ID_LENGTH",
    "MAX_STEPS",
    "RISK_SET",
    "RISK_VALUES",
    "RUN_STATUSES",
    "RUN_STATUS_SET",
    "Risk",
    "RunStatus",
    "ToolCallRecord",
    "ToolContext",
    "ToolRegistry",
    "ToolSpec",
    "parameters_schema",
    "summarize_arguments",
]
