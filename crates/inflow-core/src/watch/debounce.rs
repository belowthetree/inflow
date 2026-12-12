//! L2 pure-logic adaptive debouncer, burst storm escalator and hot-item
//! exponential cooldown circuit breaker.
//!
//! Accepts explicit `Instant` clocks so every timing edge case is verified
//! deterministically without flaky thread sleeps.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use inflow_domain::ids::ItemId;
use inflow_domain::limits;
use inflow_storage::watch::WatchTargetKind;

use super::platform::PowerProfile;
use super::settings::WatchSettings;

/// Events within this window that exceed `BURST_EVENT_THRESHOLD` escalate a
/// folder's debounce window to absorb `git checkout` / `npm install` storms.
const BURST_WINDOW: Duration = Duration::from_secs(2);
const BURST_EVENT_THRESHOLD: u32 = 50;

/// Quiet interval after which a hot item's exponential backoff resets to 0.
const HOT_RESET_QUIET: Duration = Duration::from_secs(15 * 60);

/// One pending coalesced change waiting for its quiet window to elapse.
#[derive(Debug, Clone)]
pub struct PendingChange {
    pub item_id: ItemId,
    pub target_kind: WatchTargetKind,
    pub is_heavy: bool,
    pub first_event_at: Instant,
    pub last_event_at: Instant,
    pub due_at: Instant,
    pub burst_window_start: Instant,
    pub burst_events: u32,
    pub burst_escalated: bool,
}

/// Per-item hot-trigger rate limiter state.
#[derive(Debug, Clone, Default)]
struct HotTracker {
    recent_syncs: VecDeque<Instant>,
    cooldown_step: u32,
    cooldown_until: Option<Instant>,
}

/// Outcome returned when evaluating whether a due item may execute now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrottleDecision {
    Allow,
    Cooldown {
        until: Instant,
        consecutive_triggers: u32,
    },
}

/// Deterministic in-memory debounce + burst + hot-item cooldown engine.
#[derive(Debug, Default)]
pub struct DebounceScheduler {
    pending: HashMap<ItemId, PendingChange>,
    hot: HashMap<ItemId, HotTracker>,
}

impl DebounceScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one filtered filesystem event for `item_id`.
    pub fn record_event(
        &mut self,
        item_id: ItemId,
        target_kind: WatchTargetKind,
        is_heavy: bool,
        now: Instant,
        profile: PowerProfile,
        settings: &WatchSettings,
    ) {
        let (base_quiet, max_wait) = windows_for(target_kind, is_heavy, profile, settings, false);
        let cooldown_floor = self
            .hot
            .get(&item_id)
            .and_then(|h| h.cooldown_until)
            .filter(|&until| until > now);

        match self.pending.get_mut(&item_id) {
            Some(entry) => {
                entry.is_heavy |= is_heavy;
                entry.last_event_at = now;
                if now.saturating_duration_since(entry.burst_window_start) <= BURST_WINDOW {
                    entry.burst_events = entry.burst_events.saturating_add(1);
                } else {
                    entry.burst_window_start = now;
                    entry.burst_events = 1;
                }
                if target_kind == WatchTargetKind::Folder
                    && entry.burst_events >= BURST_EVENT_THRESHOLD
                {
                    entry.burst_escalated = true;
                }
                let (quiet, ceil) = windows_for(
                    entry.target_kind,
                    entry.is_heavy,
                    profile,
                    settings,
                    entry.burst_escalated,
                );
                let mut due = (now + quiet).min(entry.first_event_at + ceil);
                if let Some(floor) = cooldown_floor {
                    due = due.max(floor);
                }
                entry.due_at = due;
            }
            None => {
                let mut due = (now + base_quiet).min(now + max_wait);
                if let Some(floor) = cooldown_floor {
                    due = due.max(floor);
                }
                self.pending.insert(
                    item_id,
                    PendingChange {
                        item_id,
                        target_kind,
                        is_heavy,
                        first_event_at: now,
                        last_event_at: now,
                        due_at: due,
                        burst_window_start: now,
                        burst_events: 1,
                        burst_escalated: false,
                    },
                );
            }
        }
    }

    /// Re-schedule an item explicitly after a write-quiescence or cooldown delay.
    pub fn reschedule(
        &mut self,
        item_id: ItemId,
        target_kind: WatchTargetKind,
        is_heavy: bool,
        now: Instant,
        delay: Duration,
    ) {
        let due = now + delay;
        self.pending
            .entry(item_id)
            .and_modify(|e| {
                e.due_at = due;
                e.is_heavy |= is_heavy;
            })
            .or_insert(PendingChange {
                item_id,
                target_kind,
                is_heavy,
                first_event_at: now,
                last_event_at: now,
                due_at: due,
                burst_window_start: now,
                burst_events: 1,
                burst_escalated: false,
            });
    }

    /// Drop pending debounce state for a removed/disabled item.
    pub fn cancel(&mut self, item_id: ItemId) {
        self.pending.remove(&item_id);
    }

    /// Earliest pending deadline so the scheduler thread can sleep on a `Condvar`
    /// with zero idle wakeups.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|e| e.due_at).min()
    }

    /// Number of items currently coalescing.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Pop all items whose debounce window has elapsed at `now`.
    pub fn drain_due(&mut self, now: Instant) -> Vec<PendingChange> {
        let due_ids: Vec<ItemId> = self
            .pending
            .iter()
            .filter(|(_, entry)| entry.due_at <= now)
            .map(|(&id, _)| id)
            .collect();
        let mut out = Vec::with_capacity(due_ids.len());
        for id in due_ids {
            if let Some(entry) = self.pending.remove(&id) {
                out.push(entry);
            }
        }
        out.sort_by_key(|e| e.due_at);
        out
    }

    /// Check hot-item circuit breaker before dispatching an automatic sync.
    ///
    /// Returns [`ThrottleDecision::Allow`] and records the trigger, or
    /// [`ThrottleDecision::Cooldown`] with exponential backoff (`30s -> 2m -> 10m -> 30m`).
    pub fn check_and_record_sync(&mut self, item_id: ItemId, now: Instant) -> ThrottleDecision {
        let tracker = self.hot.entry(item_id).or_default();
        let window = Duration::from_secs(limits::WATCH_HOT_ITEM_WINDOW_SECONDS as u64);

        // Reset backoff after a long quiet period.
        if let Some(&latest) = tracker.recent_syncs.back() {
            if now.saturating_duration_since(latest) >= HOT_RESET_QUIET {
                tracker.recent_syncs.clear();
                tracker.cooldown_step = 0;
                tracker.cooldown_until = None;
            }
        }

        while let Some(&oldest) = tracker.recent_syncs.front() {
            if now.saturating_duration_since(oldest) > window {
                tracker.recent_syncs.pop_front();
            } else {
                break;
            }
        }

        if let Some(until) = tracker.cooldown_until {
            if now < until {
                return ThrottleDecision::Cooldown {
                    until,
                    consecutive_triggers: tracker.recent_syncs.len() as u32,
                };
            }
            tracker.cooldown_until = None;
        }

        if tracker.recent_syncs.len() as u32 >= limits::WATCH_HOT_ITEM_THRESHOLD {
            let secs = cooldown_seconds_for_step(tracker.cooldown_step);
            tracker.cooldown_step = tracker.cooldown_step.saturating_add(1);
            let until = now + Duration::from_secs(secs);
            tracker.cooldown_until = Some(until);
            return ThrottleDecision::Cooldown {
                until,
                consecutive_triggers: tracker.recent_syncs.len() as u32,
            };
        }

        tracker.recent_syncs.push_back(now);
        ThrottleDecision::Allow
    }
}

fn cooldown_seconds_for_step(step: u32) -> u64 {
    let raw = match step {
        0 => 30,
        1 => 120,
        2 => 600,
        _ => limits::WATCH_MAX_COOLDOWN_SECONDS as u64,
    };
    raw.min(limits::WATCH_MAX_COOLDOWN_SECONDS as u64)
}

fn windows_for(
    kind: WatchTargetKind,
    is_heavy: bool,
    profile: PowerProfile,
    settings: &WatchSettings,
    burst_escalated: bool,
) -> (Duration, Duration) {
    let base = u64::from(settings.debounce_seconds.max(1));
    match (kind, is_heavy, profile) {
        (WatchTargetKind::Folder, _, PowerProfile::Ac) => {
            if burst_escalated {
                (Duration::from_secs(base.max(15)), Duration::from_secs(90))
            } else {
                (Duration::from_secs(base.max(5)), Duration::from_secs(60))
            }
        }
        (WatchTargetKind::Folder, _, PowerProfile::Battery | PowerProfile::EcoSaver) => {
            if burst_escalated {
                (
                    Duration::from_secs(base.saturating_mul(6).max(60)),
                    Duration::from_secs(300),
                )
            } else {
                (
                    Duration::from_secs(base.saturating_mul(4).max(30)),
                    Duration::from_secs(240),
                )
            }
        }
        (WatchTargetKind::File, true, PowerProfile::Ac) => (
            Duration::from_secs(base.saturating_add(3).max(8)),
            Duration::from_secs(60),
        ),
        (WatchTargetKind::File, true, PowerProfile::Battery | PowerProfile::EcoSaver) => (
            Duration::from_secs(base.saturating_mul(6).max(30)),
            Duration::from_secs(180),
        ),
        (WatchTargetKind::File, false, PowerProfile::Ac) => (
            Duration::from_secs(base.clamp(1, 10)),
            Duration::from_secs(30),
        ),
        (WatchTargetKind::File, false, PowerProfile::Battery | PowerProfile::EcoSaver) => (
            Duration::from_secs(base.saturating_mul(3).max(15)),
            Duration::from_secs(120),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_events_on_folder_escalate_quiet_window_and_coalesce_to_one() {
        let mut sched = DebounceScheduler::new();
        let folder = ItemId::new_v7();
        let settings = WatchSettings::default();
        let t0 = Instant::now();

        for i in 0..60 {
            sched.record_event(
                folder,
                WatchTargetKind::Folder,
                false,
                t0 + Duration::from_millis(i * 10),
                PowerProfile::Ac,
                &settings,
            );
        }
        assert_eq!(sched.pending_count(), 1);
        // Not due after only 6s because burst escalated quiet window to 15s.
        assert!(sched.drain_due(t0 + Duration::from_secs(6)).is_empty());
        let due = sched.drain_due(t0 + Duration::from_secs(16));
        assert_eq!(due.len(), 1);
        assert!(due[0].burst_escalated);
    }

    #[test]
    fn hot_item_enters_exponential_cooldown_and_resets_after_quiet_period() {
        let mut sched = DebounceScheduler::new();
        let item = ItemId::new_v7();
        let t0 = Instant::now();

        // First 3 syncs within 5 minutes are allowed.
        for i in 0..3 {
            assert_eq!(
                sched.check_and_record_sync(item, t0 + Duration::from_secs(i * 10)),
                ThrottleDecision::Allow
            );
        }
        // 4th triggers 30s cooldown.
        let decision = sched.check_and_record_sync(item, t0 + Duration::from_secs(35));
        let ThrottleDecision::Cooldown { until, .. } = decision else {
            panic!("expected cooldown on 4th trigger");
        };
        assert_eq!(until, t0 + Duration::from_secs(65));

        // After 15 minutes of quiet, hot state resets cleanly.
        assert_eq!(
            sched.check_and_record_sync(item, t0 + Duration::from_secs(20 * 60)),
            ThrottleDecision::Allow
        );
    }
}
