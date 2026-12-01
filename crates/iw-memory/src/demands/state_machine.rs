//! Deterministic demand state machine and window-driven activity labels.

use super::*;

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

pub(super) struct Transition {
    pub(super) status: MemoryStatus,
    pub(super) reason: Option<&'static str>,
    pub(super) activity_state: &'static str,
}

/// Read-only result of one refresh, applied in the caller's transaction.
pub(super) struct PreparedRefresh {
    pub(super) entry: DemandEntry,
    pub(super) windows: Vec<DemandWindowDto>,
    pub(super) transition: Transition,
}

pub(super) fn evaluate_transition(
    entry: &DemandEntry,
    windows: &[DemandWindowDto],
    settings: &MemorySettings,
    suppressed: bool,
) -> Result<Transition> {
    let ninety = find_window(windows, 90)?;
    let driving = find_window(windows, settings.high_frequency.window_days)?;
    let current = entry.status;
    if suppressed {
        return Ok(Transition {
            status: current,
            reason: None,
            activity_state: ACTIVITY_SUPPRESSED,
        });
    }
    if current == MemoryStatus::Rejected {
        return Ok(Transition {
            status: current,
            reason: None,
            activity_state: ACTIVITY_REJECTED,
        });
    }
    if current == MemoryStatus::Archived {
        if !entry.confirmation_is_valid()
            && ninety
                .retained_window_last
                .is_some_and(|latest| latest >= entry.updated_at)
        {
            // Only evidence that arrived after the archive revives the
            // projection, and it stays a candidate: a shadow rebuild must not
            // override a user's manual archive, and one event must not jump
            // straight back to a threshold-backed active.
            return Ok(Transition {
                status: MemoryStatus::Candidate,
                reason: Some(REASON_REVIVE),
                activity_state: ACTIVITY_CANDIDATE,
            });
        }
        return Ok(Transition {
            status: MemoryStatus::Archived,
            reason: None,
            activity_state: ACTIVITY_ARCHIVED,
        });
    }
    if entry.confirmation_is_valid() {
        let idle = ninety.qualified_count == 0;
        return Ok(Transition {
            status: MemoryStatus::Active,
            reason: if current == MemoryStatus::Active {
                None
            } else {
                Some(REASON_PROMOTION)
            },
            activity_state: if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            },
        });
    }
    if ninety.qualified_count == 0 {
        if entry.pinned {
            return Ok(Transition {
                status: current,
                reason: None,
                activity_state: ACTIVITY_STALE,
            });
        }
        return Ok(Transition {
            status: MemoryStatus::Archived,
            reason: Some(REASON_ARCHIVE),
            activity_state: ACTIVITY_ARCHIVED,
        });
    }
    if DemandProjector::thresholds_met(driving, settings) {
        return Ok(Transition {
            status: MemoryStatus::Active,
            reason: if current == MemoryStatus::Active {
                None
            } else {
                Some(REASON_PROMOTION)
            },
            activity_state: ACTIVITY_ACTIVE,
        });
    }
    if current == MemoryStatus::Active {
        return Ok(Transition {
            status: MemoryStatus::Candidate,
            reason: Some(REASON_DEMOTE),
            activity_state: ACTIVITY_CANDIDATE,
        });
    }
    Ok(Transition {
        status: current,
        reason: None,
        activity_state: ACTIVITY_CANDIDATE,
    })
}

pub(super) fn read_activity_state(
    entry: &DemandEntry,
    by_days: &BTreeMap<u32, DemandWindowDto>,
) -> Result<&'static str> {
    let idle = by_days
        .get(&90)
        .is_some_and(|window| window.computed && window.qualified_count == 0);
    Ok(match entry.status {
        MemoryStatus::Rejected => ACTIVITY_REJECTED,
        MemoryStatus::Archived => ACTIVITY_ARCHIVED,
        MemoryStatus::Active if entry.confirmation_is_valid() => {
            if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            }
        }
        MemoryStatus::Active => ACTIVITY_ACTIVE,
        MemoryStatus::Candidate if entry.confirmation_is_valid() => {
            if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            }
        }
        MemoryStatus::Candidate if idle => ACTIVITY_STALE,
        MemoryStatus::Candidate => ACTIVITY_CANDIDATE,
    })
}

pub(super) fn emerging(
    entry: &DemandEntry,
    by_days: &BTreeMap<u32, DemandWindowDto>,
    settings: &MemorySettings,
) -> Result<bool> {
    if entry.status != MemoryStatus::Candidate {
        return Ok(false);
    }
    let driving = by_days
        .get(&settings.high_frequency.window_days)
        .ok_or_else(|| IwError::internal("the driving demand window is missing"))?;
    Ok(!DemandProjector::thresholds_met(driving, settings))
}

pub(super) fn emerging_from_windows(
    entry: &DemandEntry,
    windows: &[DemandWindowDto],
    settings: &MemorySettings,
) -> Result<bool> {
    if entry.status != MemoryStatus::Candidate {
        return Ok(false);
    }
    let driving = find_window(windows, settings.high_frequency.window_days)?;
    Ok(!DemandProjector::thresholds_met(driving, settings))
}

pub(super) fn find_window(windows: &[DemandWindowDto], days: u32) -> Result<&DemandWindowDto> {
    windows
        .iter()
        .find(|window| window.window_days == days)
        .ok_or_else(|| IwError::internal("a required demand window is missing"))
}
