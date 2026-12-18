//! Background power-aware scheduler for periodic external subscription polling
//! (OS power state listener, 15s resume catch-up, bounded concurrency, EcoQoS).

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use inflow_domain::enums::{SubscriptionRunTrigger, SubscriptionStatus};
use inflow_domain::Result;
use inflow_jobs::worker::WorkerWakeup;
use inflow_parsing::TextChunker;
use inflow_storage::db::Db;
use inflow_storage::objects::ObjectStore;
use inflow_storage::secrets::SecretFile;
use inflow_storage::subscriptions as sub_store;
use inflow_subscriptions::{ImapTransport, SubscriptionHttpTransport};

use crate::core::LibraryMutatedHookSlot;
use crate::watch::{EcoQosGuard, PowerEvent, PowerListenerHandle, PowerMonitor, PowerState};

use super::digest::{run_subscription_digest_once, DigestChatOverrideSlot};
use super::ingest::sync_subscription_once;
use super::settings::{load_subscription_settings, SubscriptionSettings};

const MAX_WAIT_SLICE: Duration = Duration::from_secs(30);
const RESUME_CATCHUP_DELAY_SEC: i64 = 15;

/// Live runtime telemetry surfaced to the desktop Settings UI.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubscriptionRuntimeSnapshot {
    pub running: bool,
    pub enabled: bool,
    pub paused_by_power: bool,
    pub power_pause_reason: Option<String>,
    pub active_syncs: u32,
    pub total_subscriptions: u32,
    pub enabled_subscriptions: u32,
    pub next_due_at: Option<DateTime<Utc>>,
}

struct SharedState {
    stopping: bool,
    settings: SubscriptionSettings,
    power: PowerState,
    rescan_requested: bool,
    resume_catchup_until: Option<DateTime<Utc>>,
    active_syncs: u32,
    snapshot: SubscriptionRuntimeSnapshot,
}

/// Long-running subscription polling service bound to `IwCore`'s worker lifecycle.
pub struct SubscriptionService {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    stopping_flag: Arc<AtomicBool>,
    power_handle: Option<PowerListenerHandle>,
    power_fwd_thread: Option<JoinHandle<()>>,
    scheduler_thread: Option<JoinHandle<()>>,
}

impl SubscriptionService {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        db: Arc<Db>,
        objects: ObjectStore,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        transport: Arc<dyn SubscriptionHttpTransport>,
        imap_transport: Arc<dyn ImapTransport>,
        wakeup: WorkerWakeup,
        power_monitor: Arc<dyn PowerMonitor>,
        library_mutated_hook: LibraryMutatedHookSlot,
        runtime_locale: Arc<AtomicU8>,
        digest_chat_override: DigestChatOverrideSlot,
    ) -> Result<Self> {
        let settings = load_subscription_settings(&db)?;
        let power = power_monitor.current_state();
        let initial_snapshot = compute_initial_snapshot(&db, &settings, &power, 0)?;

        let shared = Arc::new((
            Mutex::new(SharedState {
                stopping: false,
                settings,
                power,
                rescan_requested: true,
                resume_catchup_until: None,
                active_syncs: 0,
                snapshot: initial_snapshot,
            }),
            Condvar::new(),
        ));

        let stopping_flag = Arc::new(AtomicBool::new(false));
        let (pwr_tx, pwr_rx) = std::sync::mpsc::channel::<PowerEvent>();
        let power_handle = power_monitor.subscribe(pwr_tx);
        let fwd_shared = Arc::clone(&shared);
        let fwd_stop = Arc::clone(&stopping_flag);
        let power_fwd_thread = Some(
            thread::Builder::new()
                .name("iw-sub-power-fwd".to_owned())
                .spawn(move || {
                    let _eco = EcoQosGuard::enter();
                    while !fwd_stop.load(Ordering::Acquire) {
                        let ev = match pwr_rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(ev) => ev,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        let (lock, cvar) = &*fwd_shared;
                        let mut guard = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.stopping {
                            break;
                        }
                        match ev {
                            PowerEvent::StatusChanged(next_power) => {
                                guard.power = next_power;
                            }
                            PowerEvent::Suspend => {
                                guard.resume_catchup_until = None;
                            }
                            PowerEvent::Resume => {
                                guard.power = power_monitor.current_state();
                                guard.resume_catchup_until = Some(
                                    Utc::now() + ChronoDuration::seconds(RESUME_CATCHUP_DELAY_SEC),
                                );
                            }
                        }
                        guard.rescan_requested = true;
                        cvar.notify_all();
                    }
                })
                .map_err(|e| {
                    inflow_domain::IwError::internal(format!(
                        "failed to spawn subscription power listener thread: {e}"
                    ))
                })?,
        );

        let sched_shared = Arc::clone(&shared);
        let scheduler_thread = Some(
            thread::Builder::new()
                .name("iw-sub-scheduler".to_owned())
                .spawn(move || {
                    let _eco = EcoQosGuard::enter();
                    run_scheduler_loop(
                        db,
                        objects,
                        chunker,
                        secrets,
                        transport,
                        imap_transport,
                        wakeup,
                        library_mutated_hook,
                        runtime_locale,
                        digest_chat_override,
                        sched_shared,
                    );
                })
                .map_err(|e| {
                    inflow_domain::IwError::internal(format!(
                        "failed to spawn subscription scheduler thread: {e}"
                    ))
                })?,
        );

        Ok(Self {
            shared,
            stopping_flag,
            power_handle,
            power_fwd_thread,
            scheduler_thread,
        })
    }

    /// Wake the scheduler after subscription rows were added, edited, deleted, or manually synced.
    pub fn on_mutated(&self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.rescan_requested = true;
        cvar.notify_all();
    }

    /// Hot-reload validated subscription settings and wake the scheduler.
    pub fn apply_settings(&self, settings: SubscriptionSettings) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.settings = settings;
        guard.rescan_requested = true;
        cvar.notify_all();
    }

    /// Live runtime snapshot for UI diagnostics.
    #[must_use]
    pub fn runtime_status(&self) -> SubscriptionRuntimeSnapshot {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .clone()
    }

    /// Signal stop and join background scheduler + power forwarder threads cleanly.
    pub fn stop(&mut self) {
        self.stopping_flag.store(true, Ordering::Release);
        drop(self.power_handle.take());
        {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.stopping = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.scheduler_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.power_fwd_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SubscriptionService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn compute_power_pause_reason(
    power: &PowerState,
    settings: &SubscriptionSettings,
) -> Option<&'static str> {
    if settings.pause_on_energy_saver && power.energy_saver {
        return Some("energy_saver");
    }
    if settings.pause_on_battery && !power.on_ac {
        return Some("on_battery");
    }
    None
}

fn compute_initial_snapshot(
    db: &Db,
    settings: &SubscriptionSettings,
    power: &PowerState,
    active_syncs: u32,
) -> Result<SubscriptionRuntimeSnapshot> {
    let (subs, digests) = db.snapshot(|conn| {
        Ok((
            sub_store::list_subscriptions(conn)?,
            sub_store::list_subscription_digests(conn)?,
        ))
    })?;
    let pause_reason = compute_power_pause_reason(power, settings);
    let enabled_subs: Vec<_> = subs
        .iter()
        .filter(|s| is_schedulable_subscription(s))
        .collect();
    let next_due_at = next_overall_due_at(&subs, &digests);

    Ok(SubscriptionRuntimeSnapshot {
        running: true,
        enabled: settings.enabled,
        paused_by_power: pause_reason.is_some(),
        power_pause_reason: pause_reason.map(str::to_owned),
        active_syncs,
        total_subscriptions: u32::try_from(subs.len()).unwrap_or(u32::MAX),
        enabled_subscriptions: u32::try_from(enabled_subs.len()).unwrap_or(u32::MAX),
        next_due_at,
    })
}

pub(crate) fn next_overall_due_at(
    subs: &[sub_store::SubscriptionRecord],
    digests: &[sub_store::SubscriptionDigestRecord],
) -> Option<DateTime<Utc>> {
    let sub_due = subs
        .iter()
        .filter(|s| is_schedulable_subscription(s))
        .filter_map(effective_due_at)
        .min();
    let digest_due = digests
        .iter()
        .filter(|d| d.enabled)
        .filter_map(|d| d.next_run_at)
        .min();
    match (sub_due, digest_due) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scheduler_loop(
    db: Arc<Db>,
    objects: ObjectStore,
    chunker: TextChunker,
    secrets: Arc<SecretFile>,
    transport: Arc<dyn SubscriptionHttpTransport>,
    imap_transport: Arc<dyn ImapTransport>,
    wakeup: WorkerWakeup,
    library_mutated_hook: LibraryMutatedHookSlot,
    runtime_locale: Arc<AtomicU8>,
    digest_chat_override: DigestChatOverrideSlot,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
) {
    let (lock, cvar) = &*shared;
    loop {
        let (settings, power, resume_until, active_syncs) = {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stopping {
                guard.snapshot.running = false;
                return;
            }
            guard.rescan_requested = false;
            (
                guard.settings.clone(),
                guard.power,
                guard.resume_catchup_until,
                guard.active_syncs,
            )
        };

        if let Ok(snap) = compute_initial_snapshot(&db, &settings, &power, active_syncs) {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard.stopping {
                guard.snapshot = snap;
            }
        }

        let now = Utc::now();
        let paused_by_power = compute_power_pause_reason(&power, &settings).is_some();

        let mut wait_dur = MAX_WAIT_SLICE;
        let mut due_ids: Vec<(String, SubscriptionRunTrigger)> = Vec::new();
        let mut due_digest_ids: Vec<(String, SubscriptionRunTrigger)> = Vec::new();

        if settings.enabled && !paused_by_power {
            if let Some(target_resume) = resume_until {
                if now < target_resume {
                    let rem_ms = (target_resume - now).num_milliseconds().max(10) as u64;
                    wait_dur = MAX_WAIT_SLICE.min(Duration::from_millis(rem_ms));
                } else {
                    {
                        let mut guard = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.resume_catchup_until = None;
                    }
                    due_ids = collect_due_subscriptions(&db, now, SubscriptionRunTrigger::Wake);
                    due_digest_ids = collect_due_digests(&db, now, SubscriptionRunTrigger::Wake);
                }
            } else {
                due_ids = collect_due_subscriptions(&db, now, SubscriptionRunTrigger::Schedule);
                due_digest_ids = collect_due_digests(&db, now, SubscriptionRunTrigger::Schedule);
                if due_ids.is_empty() && due_digest_ids.is_empty() {
                    if let Ok((subs, digests)) = db.snapshot(|conn| {
                        Ok((
                            sub_store::list_subscriptions(conn)?,
                            sub_store::list_subscription_digests(conn)?,
                        ))
                    }) {
                        if let Some(next_at) = next_overall_due_at(&subs, &digests) {
                            let rem_ms = (next_at - now).num_milliseconds().max(50) as u64;
                            wait_dur = MAX_WAIT_SLICE.min(Duration::from_millis(rem_ms));
                        }
                    }
                }
            }
        }

        if !due_ids.is_empty() || !due_digest_ids.is_empty() {
            if !due_ids.is_empty() {
                execute_due_batch(
                    &db,
                    &objects,
                    chunker,
                    &secrets,
                    &transport,
                    &imap_transport,
                    &wakeup,
                    &library_mutated_hook,
                    &shared,
                    due_ids,
                    settings.max_concurrent_syncs,
                );
            }
            if !due_digest_ids.is_empty() {
                execute_due_digests(
                    &db,
                    &chunker,
                    &secrets,
                    &runtime_locale,
                    &digest_chat_override,
                    &wakeup,
                    &library_mutated_hook,
                    &shared,
                    due_digest_ids,
                );
            }
            continue;
        }

        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.stopping {
            return;
        }
        if guard.rescan_requested {
            continue;
        }
        let _ = cvar.wait_timeout(guard, wait_dur);
    }
}

/// Whether a subscription participates in scheduled retries and batch syncs.
/// Enabled subscriptions in transient `Error` state stay schedulable so their
/// exponential `backoff_until` can fire and auto-recover.
pub(crate) fn is_schedulable_subscription(sub: &sub_store::SubscriptionRecord) -> bool {
    sub.enabled
        && matches!(
            sub.status,
            SubscriptionStatus::Active | SubscriptionStatus::Error
        )
}

pub(crate) fn effective_due_at(sub: &sub_store::SubscriptionRecord) -> Option<DateTime<Utc>> {
    match (sub.next_sync_at, sub.backoff_until) {
        (Some(next), Some(backoff)) => Some(next.max(backoff)),
        (Some(next), None) => Some(next),
        (None, Some(backoff)) => Some(backoff),
        (None, None) => Some(sub.created_at),
    }
}

fn collect_due_subscriptions(
    db: &Db,
    now: DateTime<Utc>,
    trigger: SubscriptionRunTrigger,
) -> Vec<(String, SubscriptionRunTrigger)> {
    let Ok(subs) = db.snapshot(sub_store::list_subscriptions) else {
        return Vec::new();
    };
    let mut due: Vec<_> = subs
        .into_iter()
        .filter(is_schedulable_subscription)
        .filter_map(|s| {
            let due_at = effective_due_at(&s)?;
            (due_at <= now).then_some((due_at, s.id))
        })
        .collect();
    due.sort_by_key(|(due_at, _)| *due_at);
    due.into_iter().map(|(_, id)| (id, trigger)).collect()
}

fn collect_due_digests(
    db: &Db,
    now: DateTime<Utc>,
    trigger: SubscriptionRunTrigger,
) -> Vec<(String, SubscriptionRunTrigger)> {
    let Ok(digests) = db.snapshot(sub_store::list_subscription_digests) else {
        return Vec::new();
    };
    let mut due: Vec<_> = digests
        .into_iter()
        .filter(|d| d.enabled)
        .filter_map(|d| {
            let next_at = d.next_run_at?;
            (next_at <= now).then_some((next_at, d.id))
        })
        .collect();
    due.sort_by_key(|(due_at, _)| *due_at);
    due.into_iter().map(|(_, id)| (id, trigger)).collect()
}

#[allow(clippy::too_many_arguments)]
fn execute_due_digests(
    db: &Arc<Db>,
    chunker: &TextChunker,
    secrets: &Arc<SecretFile>,
    runtime_locale: &Arc<AtomicU8>,
    digest_chat_override: &DigestChatOverrideSlot,
    wakeup: &WorkerWakeup,
    library_mutated_hook: &LibraryMutatedHookSlot,
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    due: Vec<(String, SubscriptionRunTrigger)>,
) {
    let (lock, _) = &**shared;
    {
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active_syncs = 1;
        guard.snapshot.active_syncs = 1;
    }

    let mut total_enqueued = 0u32;
    let mut created_digests = 0u32;
    for (digest_id, trigger) in due {
        {
            if lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stopping
            {
                break;
            }
        }
        if let Ok(res) = run_subscription_digest_once(
            db,
            chunker,
            secrets,
            runtime_locale,
            digest_chat_override,
            &digest_id,
            trigger,
            None,
            Utc::now(),
        ) {
            total_enqueued = total_enqueued.saturating_add(res.enqueued_jobs);
            if res.digest_item_id.is_some() {
                created_digests = created_digests.saturating_add(1);
            }
        }
    }

    if total_enqueued > 0 {
        wakeup.notify_work();
    }
    if created_digests > 0 {
        let hook = library_mutated_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(callback) = hook {
            callback();
        }
    }

    let mut guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.active_syncs = 0;
    guard.snapshot.active_syncs = 0;
}

#[allow(clippy::too_many_arguments)]
fn execute_due_batch(
    db: &Arc<Db>,
    objects: &ObjectStore,
    chunker: TextChunker,
    secrets: &Arc<SecretFile>,
    transport: &Arc<dyn SubscriptionHttpTransport>,
    imap_transport: &Arc<dyn ImapTransport>,
    wakeup: &WorkerWakeup,
    library_mutated_hook: &LibraryMutatedHookSlot,
    shared: &Arc<(Mutex<SharedState>, Condvar)>,
    due: Vec<(String, SubscriptionRunTrigger)>,
    max_concurrent: u32,
) {
    let concurrency = (max_concurrent as usize).clamp(1, 8).min(due.len());
    let (lock, _) = &**shared;
    {
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active_syncs = u32::try_from(concurrency).unwrap_or(1);
        guard.snapshot.active_syncs = guard.active_syncs;
    }

    let mut total_enqueued = 0u32;
    let queue = Mutex::new(due.into_iter());
    let enqueued_sum = Mutex::new(0u32);
    let ingested_sum = Mutex::new(0u32);

    thread::scope(|scope| {
        for _ in 0..concurrency {
            let db_ref = Arc::clone(db);
            let objects_ref = objects.clone();
            let secrets_ref = Arc::clone(secrets);
            let transport_ref = Arc::clone(transport);
            let imap_ref = Arc::clone(imap_transport);
            let queue_ref = &queue;
            let sum_ref = &enqueued_sum;
            let ingested_ref = &ingested_sum;
            let shared_ref = Arc::clone(shared);

            scope.spawn(move || {
                let _eco = EcoQosGuard::enter();
                loop {
                    {
                        let (l, _) = &*shared_ref;
                        if l.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .stopping
                        {
                            break;
                        }
                    }
                    let next = {
                        queue_ref
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .next()
                    };
                    let Some((sub_id, trigger)) = next else {
                        break;
                    };
                    if let Ok(res) = sync_subscription_once(
                        &db_ref,
                        &objects_ref,
                        &chunker,
                        &secrets_ref,
                        &transport_ref,
                        &imap_ref,
                        &sub_id,
                        trigger,
                        Utc::now(),
                    ) {
                        if res.enqueued_jobs > 0 {
                            let mut s = sum_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *s = s.saturating_add(res.enqueued_jobs);
                        }
                        if res.run.ingested_count > 0 {
                            let mut ing = ingested_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *ing = ing.saturating_add(res.run.ingested_count);
                        }
                    }
                }
            });
        }
    });

    total_enqueued = total_enqueued.saturating_add(
        *enqueued_sum
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    if total_enqueued > 0 {
        wakeup.notify_work();
    }
    let total_ingested = *ingested_sum
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if total_ingested > 0 {
        let hook = library_mutated_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(callback) = hook {
            callback();
        }
    }

    let mut guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.active_syncs = 0;
    guard.snapshot.active_syncs = 0;
}
