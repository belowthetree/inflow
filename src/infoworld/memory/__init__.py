"""Persistent memory for InfoWorld.

The package is layered exactly like the design:

* :mod:`infoworld.memory.settings` -- ``memory_settings`` version 1;
* :mod:`infoworld.memory.outbox` -- transactional change feed + checkpoints;
* :mod:`infoworld.memory.timezones` -- local calendar windows;
* :mod:`infoworld.memory.events` -- desensitised explicit behaviour;
* :mod:`infoworld.memory.demands` -- rebuildable rolling demand projections;
* :mod:`infoworld.memory.composition` -- real-time data composition;
* :mod:`infoworld.memory.completeness` + :mod:`infoworld.memory.integrity` --
  per item × capability completion and physical-availability observations;
* :mod:`infoworld.memory.entries` + ``evidence`` -- semantic entries,
  revisions, evidence, feedback, forget, and memory refs;
* :mod:`infoworld.memory.context` -- bounded, permission-filtered Agent context;
* :mod:`infoworld.memory.snapshots` -- day/month history and ready snapshots;
* :mod:`infoworld.memory.jobs` -- durable bootstrap/rebuild/verify/cleanup;
* :mod:`infoworld.memory.service` -- the single facade every entry point uses.

Only :class:`MemoryService` (and the settings payload it exposes) may be used by
the application service, Agent tools, IPC, MCP, or the CLI.
"""

from .audit import (
    MEMORY_AUDIT_OPERATIONS,
    MemoryAuditOutcome,
    list_memory_audit,
    record_audit,
)
from .completeness import CompletenessService
from .composition import CompositionService
from .confirmations import CONFIRMATION_OPERATIONS, ConfirmationService
from .context import ContextBuilder
from .demands import DemandProjector, DemandWindow
from .entries import EntryService
from .entry_store import EntrySnapshot, EntryStore, confirmation_is_valid
from .events import EventRequest, MemoryEventService
from .integrity import latest_checks, record_check
from .jobs import run_memory_job
from .outbox import (
    MEMORY_PROJECTIONS,
    MemoryOutbox,
    OutboxRow,
    PROJECTION_COMPLETENESS,
    PROJECTION_COMPOSITION,
    PROJECTION_CONTEXT,
    PROJECTION_DEMANDS,
    PROJECTION_ENTRIES,
)
from .permissions import (
    bump_permission_epoch,
    mark_observation_started,
    observation_started_at,
    permission_epoch,
)
from .service import MemoryService
from .settings import (
    MEMORY_SETTINGS_KEY,
    MEMORY_SETTINGS_VERSION,
    HighFrequencyThresholds,
    MemorySettings,
    load_memory_settings,
    memory_settings_payload,
    merge_memory_settings,
    save_memory_settings,
)
from .snapshots import SnapshotStore
from .status import MemoryStatusService
from .suppression_key import (
    SUPPRESSION_KEY_FILENAME,
    compute_signature,
    load_or_create_suppression_key,
    read_suppression_key,
    semantic_key_hash,
    suppression_signature,
)
from .timezones import (
    MemoryTimeZone,
    active_day_count,
    local_day,
    local_to_utc,
    local_wall_time,
    resolve_time_zone,
    utc_subtract_days,
    window_bounds,
)

__all__ = [
    "CONFIRMATION_OPERATIONS",
    "CompletenessService",
    "CompositionService",
    "ConfirmationService",
    "ContextBuilder",
    "DemandProjector",
    "DemandWindow",
    "EntryService",
    "EntrySnapshot",
    "EntryStore",
    "EventRequest",
    "HighFrequencyThresholds",
    "MEMORY_AUDIT_OPERATIONS",
    "MEMORY_PROJECTIONS",
    "MEMORY_SETTINGS_KEY",
    "MEMORY_SETTINGS_VERSION",
    "MemoryAuditOutcome",
    "MemoryEventService",
    "MemoryOutbox",
    "MemoryService",
    "MemorySettings",
    "MemoryStatusService",
    "MemoryTimeZone",
    "OutboxRow",
    "PROJECTION_COMPLETENESS",
    "PROJECTION_COMPOSITION",
    "PROJECTION_CONTEXT",
    "PROJECTION_DEMANDS",
    "PROJECTION_ENTRIES",
    "SUPPRESSION_KEY_FILENAME",
    "SnapshotStore",
    "active_day_count",
    "bump_permission_epoch",
    "compute_signature",
    "confirmation_is_valid",
    "latest_checks",
    "list_memory_audit",
    "load_memory_settings",
    "load_or_create_suppression_key",
    "local_day",
    "local_to_utc",
    "local_wall_time",
    "mark_observation_started",
    "memory_settings_payload",
    "merge_memory_settings",
    "observation_started_at",
    "permission_epoch",
    "read_suppression_key",
    "record_audit",
    "record_check",
    "resolve_time_zone",
    "run_memory_job",
    "save_memory_settings",
    "semantic_key_hash",
    "suppression_signature",
    "utc_subtract_days",
    "window_bounds",
]
