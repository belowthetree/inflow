"""Structured errors for the background job subsystem."""

from __future__ import annotations

from typing import Any, Mapping

from ..domain.errors import InfoWorldError


class JobError(InfoWorldError):
    """Base class for job queue errors."""

    default_code = "job_error"


class JobNotFoundError(JobError):
    """The requested job id does not exist."""

    default_code = "job_not_found"

    def __init__(self, job_id: str) -> None:
        super().__init__(
            f"job not found: {job_id}", details={"job_id": job_id}
        )


class JobStateError(JobError):
    """A state transition is not allowed from the job's current status."""

    default_code = "job_state_error"

    def __init__(
        self,
        message: str,
        *,
        job_id: str | None = None,
        current_status: str | None = None,
        target_status: str | None = None,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        merged = dict(details or {})
        if job_id is not None:
            merged.setdefault("job_id", job_id)
        if current_status is not None:
            merged.setdefault("current_status", current_status)
        if target_status is not None:
            merged.setdefault("target_status", target_status)
        super().__init__(message, code="job_state_error", details=merged)
