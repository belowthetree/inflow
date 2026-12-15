//! Event-driven external file & folder watch runtime, power/idle scheduler,
//! rate-limited reconciliation and `WorkerPool` EcoQoS/interactive-yield hook.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use sha2::{Digest, Sha256};

use inflow_domain::enums::{ActorKind, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode};
use inflow_domain::ids::{AssetId, ItemId, RevisionId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Item, JsonMap, Revision};
use inflow_domain::validate::utc_now;
use inflow_domain::{IwError, Result};
use inflow_jobs::models::{Job, JobListQuery};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository as job_repo;
use inflow_jobs::worker::{JobExecutionHook, WorkerWakeup};
use inflow_storage::db::Db;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_storage::watch::{
    self as watch_store, WatchDriveKind, WatchStatePatch, WatchStatus, WatchTargetKind,
    WatchTargetWithStorage,
};

use super::debounce::{DebounceScheduler, ThrottleDecision};
use super::filter::{normalize_path_key, should_ignore_event_path};
use super::platform::{
    detect_drive_kind, is_file_write_locked, stat_file_meta, EcoQosGuard, FileStatOutcome,
    PowerEvent, PowerListenerHandle, PowerMonitor, PowerProfile, PowerState,
};
use super::router::{OsWatchRoot, WatchRouter};
use super::settings::{load_watch_settings, WatchSettings};

const HASH_READ_CHUNK: usize = 1024 * 1024;
const WAKE_RECONCILE_DELAY: Duration = Duration::from_secs(10);
const QUIESCENCE_PROBE_DELAY: Duration = Duration::from_millis(1_500);
const WRITE_LOCK_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_WRITE_LOCK_RETRIES: u8 = 3;

/// Live runtime telemetry reported to the desktop UI (`get_watch_status`).
#[derive(Debug, Clone, Default)]
pub struct WatchRuntimeSnapshot {
    pub running: bool,
    pub enabled: bool,
    pub power_profile: Option<PowerProfile>,
    pub on_ac: bool,
    pub battery_percent: Option<u8>,
    pub energy_saver: bool,
    pub os_handle_count: u32,
    pub active_targets: u32,
    pub deferred_targets: u32,
    pub throttled_targets: u32,
    pub missing_targets: u32,
    pub cloud_placeholder_targets: u32,
    pub truncated_targets: u32,
    pub last_reconcile_at: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
}

/// Summary returned by an explicit or scheduled reconciliation pass.
#[derive(Debug, Clone, Default)]
pub struct WatchReconcileStats {
    pub checked_targets: u32,
    pub enqueued_files: u32,
    pub enqueued_folders: u32,
    pub unchanged_skipped: u32,
    pub missing_detected: u32,
    pub cloud_placeholders_skipped: u32,
    pub deferred_by_power: u32,
}

enum WatchCommand {
    FsEvents { paths: Vec<PathBuf>, rescan: bool },
    Power(PowerEvent),
    RefreshTargets,
    ApplySettings(WatchSettings),
    ItemJobSettled(ItemId),
    ReconcileNow(mpsc::Sender<Result<WatchReconcileStats>>),
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncOutcome {
    EnqueuedFile,
    EnqueuedFolder,
    Unchanged,
    AlreadyQueued,
    MarkedDirty,
    Missing,
    CloudPlaceholder,
    DeferredPower,
    DeferredWriteQuiescence,
    Failed,
}

/// Epoch-millisecond helper for lock-free foreground interactive timestamps.
#[must_use]
pub fn now_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Execution hook attached to [`inflow_jobs::WorkerPool`]:
/// - yields low-priority watch refreshes while the user is actively searching;
/// - applies Windows EcoQoS + below-normal thread priority around watch jobs;
/// - notifies [`WatchService`] on job settlement to drain `dirty_while_running`.
pub struct WatchJobHook {
    last_interactive_ms: Arc<AtomicU64>,
    watch_tx: Mutex<Option<mpsc::Sender<WatchCommand>>>,
}

impl WatchJobHook {
    #[must_use]
    pub fn new(last_interactive_ms: Arc<AtomicU64>) -> Self {
        Self {
            last_interactive_ms,
            watch_tx: Mutex::new(None),
        }
    }

    fn attach_watch_sender(&self, tx: Option<mpsc::Sender<WatchCommand>>) {
        *self
            .watch_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tx;
    }

    /// Detach any previously attached `WatchService` sender.
    pub fn detach_watch_sender(&self) {
        self.attach_watch_sender(None);
    }
}

impl JobExecutionHook for WatchJobHook {
    fn defer_before_claim(&self, next_priority: i32) -> Option<Duration> {
        if next_priority > limits::WATCH_JOB_PRIORITY {
            return None;
        }
        let last = self.last_interactive_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let elapsed = now_epoch_millis().saturating_sub(last);
        if elapsed < limits::WATCH_INTERACTIVE_YIELD_MILLIS {
            Some(Duration::from_millis(400))
        } else {
            None
        }
    }

    fn before_job(&self, job: &Job) -> Option<Box<dyn Send>> {
        if job.priority() <= limits::WATCH_JOB_PRIORITY {
            Some(Box::new(EcoQosGuard::enter()))
        } else {
            None
        }
    }

    fn after_job(&self, job: &Job, _succeeded: bool) {
        if !matches!(
            job.job_type(),
            JobType::ParseDocument | JobType::AnalyzeFolder
        ) {
            return;
        }
        let Some(item_id) = job.item_id() else {
            return;
        };
        let tx = self
            .watch_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(sender) = tx {
            let _ = sender.send(WatchCommand::ItemJobSettled(item_id));
        }
    }
}

/// Long-running external file & folder watch service bound to `IwCore`'s
/// `WorkerPool` lifecycle.
pub struct WatchService {
    tx: mpsc::Sender<WatchCommand>,
    snapshot: Arc<Mutex<WatchRuntimeSnapshot>>,
    _power_handle: Option<PowerListenerHandle>,
    thread: Option<JoinHandle<()>>,
}

impl WatchService {
    /// Start the event-driven watch scheduler, OS filesystem watcher, and
    /// power broadcast listener.
    pub fn start(
        db: Arc<Db>,
        objects: ObjectStore,
        data_dir: PathBuf,
        wakeup: WorkerWakeup,
        power_monitor: Arc<dyn PowerMonitor>,
        job_hook: Option<Arc<WatchJobHook>>,
    ) -> Result<Self> {
        let initial_settings = load_watch_settings(&db)?;
        let initial_power = power_monitor.current_state();
        let initial_profile = initial_power.effective_profile(&initial_settings);
        let snapshot = Arc::new(Mutex::new(WatchRuntimeSnapshot {
            running: true,
            enabled: initial_settings.enabled,
            power_profile: Some(initial_profile),
            on_ac: initial_power.on_ac,
            battery_percent: initial_power.battery_percent,
            energy_saver: initial_power.energy_saver,
            ..WatchRuntimeSnapshot::default()
        }));

        let (tx, rx) = mpsc::channel::<WatchCommand>();
        if let Some(ref hook) = job_hook {
            hook.attach_watch_sender(Some(tx.clone()));
        }

        // Forward OS power broadcasts directly into the scheduler's command channel.
        let (pwr_tx, pwr_rx) = mpsc::channel::<PowerEvent>();
        let power_handle = power_monitor.subscribe(pwr_tx);
        let forward_tx = tx.clone();
        let _power_forwarder = power_handle.as_ref().map(|_| {
            thread::Builder::new()
                .name("iw-watch-power-fwd".to_owned())
                .spawn(move || {
                    let _eco = EcoQosGuard::enter();
                    while let Ok(ev) = pwr_rx.recv() {
                        if forward_tx.send(WatchCommand::Power(ev)).is_err() {
                            break;
                        }
                    }
                })
        });

        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
        let sched_tx = tx.clone();
        let sched_snapshot = Arc::clone(&snapshot);
        let handle = thread::Builder::new()
            .name("iw-watch-scheduler".to_owned())
            .spawn(move || {
                let mut runner = SchedulerLoop::new(
                    db,
                    objects,
                    data_dir,
                    wakeup,
                    initial_settings,
                    initial_power,
                    sched_tx,
                    sched_snapshot,
                );
                runner.run(rx, ready_tx);
            })
            .map_err(|error| {
                IwError::internal(format!("failed to spawn watch scheduler thread: {error}"))
            })?;

        let _ = ready_rx.recv_timeout(Duration::from_secs(5));

        Ok(Self {
            tx,
            snapshot,
            _power_handle: power_handle,
            thread: Some(handle),
        })
    }

    /// Notify the watcher that the target set changed (capture, relocate, soft-delete, mode toggle).
    pub fn refresh_targets(&self) {
        let _ = self.tx.send(WatchCommand::RefreshTargets);
    }

    /// Hot-reload validated settings without restarting the desktop app.
    pub fn apply_settings(&self, settings: WatchSettings) {
        let _ = self.tx.send(WatchCommand::ApplySettings(settings));
    }

    /// Send an immediate reconciliation request and return a channel for the
    /// result so callers do not need to hold a mutex while waiting.
    pub fn request_reconcile_now(&self) -> Result<mpsc::Receiver<Result<WatchReconcileStats>>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WatchCommand::ReconcileNow(reply_tx))
            .map_err(|_| IwError::internal("watch service is not running"))?;
        Ok(reply_rx)
    }

    /// Run an explicit immediate reconciliation pass across all eligible targets.
    pub fn reconcile_now(&self) -> Result<WatchReconcileStats> {
        let reply_rx = self.request_reconcile_now()?;
        reply_rx
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| IwError::internal("watch reconciliation timed out"))?
    }

    /// Snapshot live telemetry without blocking on filesystem I/O.
    #[must_use]
    pub fn snapshot(&self) -> WatchRuntimeSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Gracefully stop the watcher and join its thread.
    pub fn stop(&mut self) {
        let _ = self.tx.send(WatchCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let mut snap = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.running = false;
        snap.os_handle_count = 0;
    }
}

impl Drop for WatchService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct SchedulerLoop {
    db: Arc<Db>,
    objects: ObjectStore,
    data_dir_key: String,
    wakeup: WorkerWakeup,
    settings: WatchSettings,
    power_state: PowerState,
    suspended: bool,
    self_tx: mpsc::Sender<WatchCommand>,
    snapshot: Arc<Mutex<WatchRuntimeSnapshot>>,
    watcher: Option<RecommendedWatcher>,
    registered_roots: HashMap<String, OsWatchRoot>,
    router: WatchRouter,
    targets_by_id: HashMap<ItemId, WatchTargetWithStorage>,
    debouncer: DebounceScheduler,
    /// Write-quiescence state per heavy file: `(size_bytes, mtime_us, lock_retries)`.
    quiescence_probes: HashMap<ItemId, (u64, i64, u8)>,
    /// Targets whose sync was deferred by EcoSaver / battery_heavy.
    deferred_items: HashSet<ItemId>,
    pending_wake_reconcile_at: Option<Instant>,
    last_reconcile_at: Option<DateTime<Utc>>,
    last_sync_at: Option<DateTime<Utc>>,
}

impl SchedulerLoop {
    #[allow(clippy::too_many_arguments)]
    fn new(
        db: Arc<Db>,
        objects: ObjectStore,
        data_dir: PathBuf,
        wakeup: WorkerWakeup,
        settings: WatchSettings,
        power_state: PowerState,
        self_tx: mpsc::Sender<WatchCommand>,
        snapshot: Arc<Mutex<WatchRuntimeSnapshot>>,
    ) -> Self {
        let canonical_data_dir =
            std::fs::canonicalize(&data_dir).unwrap_or_else(|_| data_dir.clone());
        let data_dir_key = normalize_path_key(&canonical_data_dir);
        Self {
            db,
            objects,
            data_dir_key,
            wakeup,
            settings,
            power_state,
            suspended: false,
            self_tx,
            snapshot,
            watcher: None,
            registered_roots: HashMap::new(),
            router: WatchRouter::default(),
            targets_by_id: HashMap::new(),
            debouncer: DebounceScheduler::new(),
            quiescence_probes: HashMap::new(),
            deferred_items: HashSet::new(),
            pending_wake_reconcile_at: None,
            last_reconcile_at: None,
            last_sync_at: None,
        }
    }

    fn effective_profile(&self) -> PowerProfile {
        self.power_state.effective_profile(&self.settings)
    }

    fn run(&mut self, rx: mpsc::Receiver<WatchCommand>, ready_tx: mpsc::SyncSender<()>) {
        self.init_os_watcher();
        self.reload_targets_and_roots();
        self.publish_snapshot();
        let _ = ready_tx.send(());

        let _eco = EcoQosGuard::enter();
        // Run one lightweight rate-limited startup reconciliation if not in EcoSaver.
        if self.settings.enabled && self.effective_profile() != PowerProfile::EcoSaver {
            let _ = self.reconcile_all(false, true);
            self.publish_snapshot();
        }

        loop {
            let next_deadline = self.next_wakeup_deadline();
            let cmd = match next_deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if deadline <= now {
                        self.process_due_work(now);
                        continue;
                    }
                    match rx.recv_timeout(deadline - now) {
                        Ok(cmd) => Some(cmd),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                // Zero pending work -> block cleanly in kernel wait (0% CPU, 0 wakeups/min).
                None => match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break,
                },
            };

            if let Some(cmd) = cmd {
                match cmd {
                    WatchCommand::Shutdown => break,
                    WatchCommand::FsEvents { paths, rescan } => {
                        self.handle_fs_events(paths, rescan);
                    }
                    WatchCommand::Power(ev) => {
                        self.handle_power_event(ev);
                    }
                    WatchCommand::RefreshTargets => {
                        self.reload_targets_and_roots();
                    }
                    WatchCommand::ApplySettings(new_settings) => {
                        let prev_profile = self.effective_profile();
                        self.settings = new_settings;
                        self.reload_targets_and_roots();
                        let next_profile = self.effective_profile();
                        if prev_profile == PowerProfile::EcoSaver
                            && next_profile != PowerProfile::EcoSaver
                        {
                            self.flush_deferred_items();
                        }
                    }
                    WatchCommand::ItemJobSettled(item_id) => {
                        self.handle_item_job_settled(item_id);
                    }
                    WatchCommand::ReconcileNow(reply) => {
                        self.reload_targets_and_roots();
                        let result = self.reconcile_all(true, false);
                        let _ = reply.send(result);
                    }
                }
            }

            self.process_due_work(Instant::now());
            self.publish_snapshot();
        }

        // Release OS handles explicitly before thread exit.
        self.watcher = None;
        self.registered_roots.clear();
    }

    fn init_os_watcher(&mut self) {
        let tx = self.self_tx.clone();
        let data_key = self.data_dir_key.clone();
        let watcher = RecommendedWatcher::new(
            move |res: std::result::Result<Event, notify::Error>| {
                let Ok(event) = res else {
                    return;
                };
                if event.need_rescan() {
                    let _ = tx.send(WatchCommand::FsEvents {
                        paths: event.paths,
                        rescan: true,
                    });
                    return;
                }
                // Ignore pure access/metadata-read noise where possible.
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                // Fast pre-filter: drop inflow's own data_dir before sending across channel.
                let paths: Vec<PathBuf> = event
                    .paths
                    .into_iter()
                    .filter(|p| {
                        let key = normalize_path_key(p);
                        !(key.is_empty()
                            || key == data_key
                            || key
                                .strip_prefix(&data_key)
                                .is_some_and(|rest| rest.starts_with('/')))
                    })
                    .collect();
                if !paths.is_empty() {
                    let _ = tx.send(WatchCommand::FsEvents {
                        paths,
                        rescan: false,
                    });
                }
            },
            Config::default(),
        );
        if let Ok(w) = watcher {
            self.watcher = Some(w);
        }
    }

    fn reload_targets_and_roots(&mut self) {
        let Ok(mut targets) = self.db.read(watch_store::list_active_watch_targets) else {
            return;
        };
        let now = utc_now();

        // Refresh drive kind lazily for newly registered/migrated targets.
        for target in &mut targets {
            let detected = detect_drive_kind(Path::new(&target.record.canonical_path));
            if detected != target.record.drive_kind {
                target.record.drive_kind = detected;
                let item_id = target.record.item_id;
                let mut patch = WatchStatePatch::status_only(
                    if detected == WatchDriveKind::Network && !self.settings.watch_network_drives {
                        WatchStatus::UnsupportedDrive
                    } else {
                        target.record.status
                    },
                    now,
                );
                patch.drive_kind = Some(detected);
                let _ = self
                    .db
                    .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
            }
        }

        self.router = WatchRouter::build(&targets, &self.settings);
        self.targets_by_id = targets.into_iter().map(|t| (t.record.item_id, t)).collect();

        // Diff OS watch roots so unchanged handles stay open without churn.
        let desired: HashMap<String, OsWatchRoot> = self
            .router
            .os_roots()
            .iter()
            .map(|r| (r.key.clone(), r.clone()))
            .collect();

        let to_remove: Vec<String> = self
            .registered_roots
            .keys()
            .filter(|k| match desired.get(*k) {
                Some(new_root) => new_root.recursive != self.registered_roots[*k].recursive,
                None => true,
            })
            .cloned()
            .collect();

        if let Some(ref mut watcher) = self.watcher {
            for key in to_remove {
                if let Some(old) = self.registered_roots.remove(&key) {
                    let _ = watcher.unwatch(&old.path);
                }
            }
            for (key, root) in desired {
                if self.registered_roots.contains_key(&key) {
                    continue;
                }
                if !root.path.exists() {
                    continue;
                }
                let mode = if root.recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                if watcher.watch(&root.path, mode).is_ok() {
                    self.registered_roots.insert(key, root);
                }
            }
        }
    }

    fn handle_fs_events(&mut self, paths: Vec<PathBuf>, rescan: bool) {
        if !self.settings.enabled || self.suspended {
            return;
        }
        let now = Instant::now();
        let profile = self.effective_profile();

        if rescan {
            let affected = self
                .router
                .dispatch_rescan(paths.first().map(PathBuf::as_path));
            for item_id in affected {
                if let Some(target) = self.targets_by_id.get(&item_id) {
                    if profile == PowerProfile::EcoSaver {
                        self.mark_deferred_power(item_id, "power_saver");
                    } else {
                        self.debouncer.record_event(
                            item_id,
                            target.record.target_kind,
                            is_heavy_target(target),
                            now,
                            profile,
                            &self.settings,
                        );
                    }
                }
            }
            return;
        }

        for path in paths {
            // L1 microsecond noise filter (0 disk I/O).
            if should_ignore_event_path(
                &path,
                &self.data_dir_key,
                &self.settings.extra_ignore_patterns,
            ) {
                continue;
            }
            let matched = self.router.dispatch(&path);
            for item_id in matched {
                let Some(target) = self.targets_by_id.get(&item_id) else {
                    continue;
                };
                if profile == PowerProfile::EcoSaver {
                    self.mark_deferred_power(item_id, "power_saver");
                    continue;
                }
                self.debouncer.record_event(
                    item_id,
                    target.record.target_kind,
                    is_heavy_target(target),
                    now,
                    profile,
                    &self.settings,
                );
            }
        }
    }

    fn handle_power_event(&mut self, event: PowerEvent) {
        match event {
            PowerEvent::StatusChanged(next_state) => {
                let prev_profile = self.effective_profile();
                self.power_state = next_state;
                let next_profile = self.effective_profile();
                if prev_profile != next_profile && next_profile != PowerProfile::EcoSaver {
                    self.flush_deferred_items();
                }
            }
            PowerEvent::Suspend => {
                self.suspended = true;
            }
            PowerEvent::Resume => {
                self.suspended = false;
                self.pending_wake_reconcile_at = Some(Instant::now() + WAKE_RECONCILE_DELAY);
            }
        }
    }

    fn handle_item_job_settled(&mut self, item_id: ItemId) {
        let now_utc = utc_now();
        let was_dirty = self
            .db
            .write(|tx| watch_store::take_dirty_while_running(tx, item_id, now_utc))
            .unwrap_or(false);
        if !was_dirty {
            return;
        }
        let profile = self.effective_profile();
        if profile == PowerProfile::EcoSaver {
            self.mark_deferred_power(item_id, "power_saver");
            return;
        }
        if let Some(target) = self.targets_by_id.get(&item_id) {
            self.debouncer.record_event(
                item_id,
                target.record.target_kind,
                is_heavy_target(target),
                Instant::now(),
                profile,
                &self.settings,
            );
        }
    }

    fn flush_deferred_items(&mut self) {
        let profile = self.effective_profile();
        let now = Instant::now();
        let items: Vec<ItemId> = self.deferred_items.drain().collect();
        for item_id in items {
            if let Some(target) = self.targets_by_id.get(&item_id) {
                self.debouncer.reschedule(
                    item_id,
                    target.record.target_kind,
                    is_heavy_target(target),
                    now,
                    Duration::from_secs(1),
                );
            }
        }
        if profile == PowerProfile::Ac {
            // Also re-check DB rows that were deferred in an earlier run.
            for (item_id, target) in &self.targets_by_id {
                if target.record.status == WatchStatus::PausedPower {
                    self.debouncer.reschedule(
                        *item_id,
                        target.record.target_kind,
                        is_heavy_target(target),
                        now,
                        Duration::from_secs(2),
                    );
                }
            }
        }
    }

    fn mark_deferred_power(&mut self, item_id: ItemId, reason: &str) {
        self.deferred_items.insert(item_id);
        let now = utc_now();
        let mut patch = WatchStatePatch::status_only(WatchStatus::PausedPower, now);
        patch.last_event_at = Some(now);
        patch.deferred_reason = Some(Some(reason.to_owned()));
        let _ = self
            .db
            .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
    }

    fn next_wakeup_deadline(&self) -> Option<Instant> {
        let debounce_due = if self.suspended || self.effective_profile() == PowerProfile::EcoSaver {
            None
        } else {
            self.debouncer.next_deadline()
        };
        match (debounce_due, self.pending_wake_reconcile_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn process_due_work(&mut self, now: Instant) {
        if self.suspended || !self.settings.enabled {
            return;
        }
        if let Some(wake_at) = self.pending_wake_reconcile_at {
            if wake_at <= now {
                self.pending_wake_reconcile_at = None;
                self.reload_targets_and_roots();
                if self.effective_profile() != PowerProfile::EcoSaver {
                    let _ = self.reconcile_all(false, true);
                }
            }
        }

        let profile = self.effective_profile();
        if profile == PowerProfile::EcoSaver {
            return;
        }
        let due = self.debouncer.drain_due(now);
        if due.is_empty() {
            return;
        }

        for pending in due {
            let item_id = pending.item_id;
            match self.debouncer.check_and_record_sync(item_id, now) {
                ThrottleDecision::Allow => {}
                ThrottleDecision::Cooldown {
                    until,
                    consecutive_triggers,
                } => {
                    let remaining = until.saturating_duration_since(now);
                    self.debouncer.reschedule(
                        item_id,
                        pending.target_kind,
                        pending.is_heavy,
                        now,
                        remaining,
                    );
                    let now_utc = utc_now();
                    let cooldown_utc =
                        now_utc + chrono::Duration::seconds(remaining.as_secs().max(1) as i64);
                    let mut patch = WatchStatePatch::status_only(WatchStatus::Throttled, now_utc);
                    patch.consecutive_triggers = Some(consecutive_triggers);
                    patch.cooldown_until = Some(Some(cooldown_utc));
                    patch.deferred_reason = Some(Some("cooldown".to_owned()));
                    let _ = self
                        .db
                        .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
                    continue;
                }
            }

            let Some(target) = self.targets_by_id.get(&item_id).cloned() else {
                continue;
            };
            let outcome = self.sync_one_target(&target, false, profile);
            match outcome {
                SyncOutcome::EnqueuedFile | SyncOutcome::EnqueuedFolder => {
                    self.last_sync_at = Some(utc_now());
                    self.quiescence_probes.remove(&item_id);
                }
                SyncOutcome::DeferredWriteQuiescence => {
                    let delay = if is_file_write_locked(Path::new(&target.record.canonical_path)) {
                        WRITE_LOCK_RETRY_DELAY
                    } else {
                        QUIESCENCE_PROBE_DELAY
                    };
                    self.debouncer.reschedule(
                        item_id,
                        target.record.target_kind,
                        true,
                        Instant::now(),
                        delay,
                    );
                }
                SyncOutcome::DeferredPower => {
                    self.deferred_items.insert(item_id);
                }
                _ => {
                    self.quiescence_probes.remove(&item_id);
                }
            }
        }
    }

    fn reconcile_all(&mut self, force_now: bool, rate_limit: bool) -> Result<WatchReconcileStats> {
        let profile = self.effective_profile();
        let targets: Vec<WatchTargetWithStorage> = self
            .targets_by_id
            .values()
            .filter(|t| self.settings.is_target_enabled(t))
            .filter(|t| {
                self.settings.watch_network_drives || t.record.drive_kind != WatchDriveKind::Network
            })
            .cloned()
            .collect();

        let mut stats = WatchReconcileStats::default();
        let min_step = Duration::from_millis(
            (1_000 / u64::from(limits::WATCH_RECONCILE_STAT_PER_SECOND.max(1))).max(1),
        );

        for target in &targets {
            if rate_limit {
                thread::sleep(min_step);
            }
            stats.checked_targets = stats.checked_targets.saturating_add(1);
            let outcome = self.sync_one_target(target, force_now, profile);
            match outcome {
                SyncOutcome::EnqueuedFile => {
                    stats.enqueued_files = stats.enqueued_files.saturating_add(1);
                    self.last_sync_at = Some(utc_now());
                }
                SyncOutcome::EnqueuedFolder => {
                    stats.enqueued_folders = stats.enqueued_folders.saturating_add(1);
                    self.last_sync_at = Some(utc_now());
                }
                SyncOutcome::Unchanged | SyncOutcome::AlreadyQueued | SyncOutcome::MarkedDirty => {
                    stats.unchanged_skipped = stats.unchanged_skipped.saturating_add(1);
                }
                SyncOutcome::Missing => {
                    stats.missing_detected = stats.missing_detected.saturating_add(1);
                }
                SyncOutcome::CloudPlaceholder => {
                    stats.cloud_placeholders_skipped =
                        stats.cloud_placeholders_skipped.saturating_add(1);
                }
                SyncOutcome::DeferredPower => {
                    stats.deferred_by_power = stats.deferred_by_power.saturating_add(1);
                    self.deferred_items.insert(target.record.item_id);
                }
                SyncOutcome::DeferredWriteQuiescence | SyncOutcome::Failed => {}
            }
        }
        self.last_reconcile_at = Some(utc_now());
        Ok(stats)
    }

    fn sync_one_target(
        &mut self,
        target: &WatchTargetWithStorage,
        force_now: bool,
        profile: PowerProfile,
    ) -> SyncOutcome {
        if !force_now && profile == PowerProfile::EcoSaver {
            self.mark_deferred_power(target.record.item_id, "power_saver");
            return SyncOutcome::DeferredPower;
        }
        match target.record.target_kind {
            WatchTargetKind::File => self.sync_changed_file(target, force_now, profile),
            WatchTargetKind::Folder => sync_changed_folder(&self.db, &self.wakeup, target),
        }
    }

    fn sync_changed_file(
        &mut self,
        target: &WatchTargetWithStorage,
        force_now: bool,
        profile: PowerProfile,
    ) -> SyncOutcome {
        let item_id = target.record.item_id;
        let path = Path::new(&target.record.canonical_path);
        let now = utc_now();

        let (size_bytes, mtime_us) = match stat_file_meta(path) {
            FileStatOutcome::Ready {
                size_bytes,
                mtime_us,
            } => (size_bytes, mtime_us),
            FileStatOutcome::CloudPlaceholder => {
                let mut patch = WatchStatePatch::status_only(WatchStatus::CloudPlaceholder, now);
                patch.deferred_reason = Some(None);
                let _ = self
                    .db
                    .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
                return SyncOutcome::CloudPlaceholder;
            }
            FileStatOutcome::Missing => {
                // Never delete the library item or managed copy; only mark missing.
                let mut patch = WatchStatePatch::status_only(WatchStatus::Missing, now);
                patch.deferred_reason = Some(None);
                let _ = self
                    .db
                    .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
                return SyncOutcome::Missing;
            }
            FileStatOutcome::Inaccessible => {
                let mut patch = WatchStatePatch::status_only(WatchStatus::Error, now);
                patch.last_error_code = Some(Some("filesystem_error".to_owned()));
                let _ = self
                    .db
                    .write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
                return SyncOutcome::Failed;
            }
        };

        // L3 Short-Circuit 1: unchanged (size, mtime) -> 0 file bytes read, 0 DB writes.
        if !force_now
            && target.record.last_size_bytes == Some(size_bytes)
            && target.record.last_mtime_us == Some(mtime_us)
        {
            return SyncOutcome::Unchanged;
        }

        // Write-quiescence check for heavy files (skip on explicit user reconcile).
        let is_heavy = size_bytes >= limits::WATCH_HEAVY_FILE_BYTES || is_heavy_extension(path);
        if !force_now && is_heavy {
            if is_file_write_locked(path) {
                let retries = self
                    .quiescence_probes
                    .get(&item_id)
                    .map_or(0, |&(_, _, r)| r);
                if retries < MAX_WRITE_LOCK_RETRIES {
                    self.quiescence_probes
                        .insert(item_id, (size_bytes, mtime_us, retries + 1));
                    return SyncOutcome::DeferredWriteQuiescence;
                }
            }
            match self.quiescence_probes.get(&item_id).copied() {
                Some((prev_size, prev_mtime, _))
                    if prev_size == size_bytes && prev_mtime == mtime_us =>
                {
                    // Stable across two consecutive probes -> safe to hash & sync.
                }
                _ => {
                    self.quiescence_probes
                        .insert(item_id, (size_bytes, mtime_us, 0));
                    return SyncOutcome::DeferredWriteQuiescence;
                }
            }
        }

        // Battery heavy deferral.
        if !force_now
            && profile == PowerProfile::Battery
            && self.settings.defer_heavy_on_battery
            && (size_bytes >= limits::WATCH_BATTERY_HEAVY_BYTES || is_heavy_extension(path))
        {
            self.mark_deferred_power(item_id, "battery_heavy");
            return SyncOutcome::DeferredPower;
        }

        sync_changed_file_bytes(
            &self.db,
            &self.objects,
            &self.wakeup,
            target,
            size_bytes,
            mtime_us,
        )
    }

    fn publish_snapshot(&self) {
        let mut active = 0u32;
        let mut deferred = 0u32;
        let mut throttled = 0u32;
        let mut missing = 0u32;
        let mut cloud_placeholder = 0u32;

        if let Ok(rows) = self.db.read(watch_store::list_active_watch_targets) {
            for row in rows {
                if !self.settings.is_target_enabled(&row) {
                    continue;
                }
                match row.record.status {
                    WatchStatus::Active | WatchStatus::Idle => active = active.saturating_add(1),
                    WatchStatus::PausedPower => deferred = deferred.saturating_add(1),
                    WatchStatus::Throttled => throttled = throttled.saturating_add(1),
                    WatchStatus::Missing => missing = missing.saturating_add(1),
                    WatchStatus::CloudPlaceholder => {
                        cloud_placeholder = cloud_placeholder.saturating_add(1)
                    }
                    WatchStatus::UnsupportedDrive | WatchStatus::Error => {}
                }
            }
        }

        let mut snap = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.running = true;
        snap.enabled = self.settings.enabled;
        snap.power_profile = Some(self.effective_profile());
        snap.on_ac = self.power_state.on_ac;
        snap.battery_percent = self.power_state.battery_percent;
        snap.energy_saver = self.power_state.energy_saver;
        snap.os_handle_count = self.registered_roots.len() as u32;
        snap.active_targets = active;
        snap.deferred_targets = deferred;
        snap.throttled_targets = throttled;
        snap.missing_targets = missing;
        snap.cloud_placeholder_targets = cloud_placeholder;
        snap.truncated_targets = self.router.truncated_targets() as u32;
        snap.last_reconcile_at = self.last_reconcile_at;
        snap.last_sync_at = self.last_sync_at;
    }
}

/// Standalone synchronous reconciliation pass (used when `WatchService` is not
/// running, e.g. CLI or deterministic integration tests).
pub fn reconcile_targets_once(
    db: &Db,
    objects: &ObjectStore,
    wakeup: &WorkerWakeup,
    settings: &WatchSettings,
    profile: PowerProfile,
    force_now: bool,
) -> Result<WatchReconcileStats> {
    let targets = db.read(watch_store::list_active_watch_targets)?;
    let mut stats = WatchReconcileStats::default();
    for target in &targets {
        if !settings.is_target_enabled(target) {
            continue;
        }
        if !settings.watch_network_drives && target.record.drive_kind == WatchDriveKind::Network {
            continue;
        }
        stats.checked_targets = stats.checked_targets.saturating_add(1);
        if !force_now && profile == PowerProfile::EcoSaver {
            let now = utc_now();
            let mut patch = WatchStatePatch::status_only(WatchStatus::PausedPower, now);
            patch.deferred_reason = Some(Some("power_saver".to_owned()));
            let _ =
                db.write(|tx| watch_store::update_watch_state(tx, target.record.item_id, &patch));
            stats.deferred_by_power = stats.deferred_by_power.saturating_add(1);
            continue;
        }
        let outcome = match target.record.target_kind {
            WatchTargetKind::File => {
                let path = Path::new(&target.record.canonical_path);
                let now = utc_now();
                match stat_file_meta(path) {
                    FileStatOutcome::Ready {
                        size_bytes,
                        mtime_us,
                    } => {
                        if !force_now
                            && target.record.last_size_bytes == Some(size_bytes)
                            && target.record.last_mtime_us == Some(mtime_us)
                        {
                            SyncOutcome::Unchanged
                        } else if !force_now
                            && profile == PowerProfile::Battery
                            && settings.defer_heavy_on_battery
                            && (size_bytes >= limits::WATCH_BATTERY_HEAVY_BYTES
                                || is_heavy_extension(path))
                        {
                            let mut patch =
                                WatchStatePatch::status_only(WatchStatus::PausedPower, now);
                            patch.deferred_reason = Some(Some("battery_heavy".to_owned()));
                            let _ = db.write(|tx| {
                                watch_store::update_watch_state(tx, target.record.item_id, &patch)
                            });
                            SyncOutcome::DeferredPower
                        } else {
                            sync_changed_file_bytes(
                                db, objects, wakeup, target, size_bytes, mtime_us,
                            )
                        }
                    }
                    FileStatOutcome::CloudPlaceholder => {
                        let patch =
                            WatchStatePatch::status_only(WatchStatus::CloudPlaceholder, now);
                        let _ = db.write(|tx| {
                            watch_store::update_watch_state(tx, target.record.item_id, &patch)
                        });
                        SyncOutcome::CloudPlaceholder
                    }
                    FileStatOutcome::Missing => {
                        let patch = WatchStatePatch::status_only(WatchStatus::Missing, now);
                        let _ = db.write(|tx| {
                            watch_store::update_watch_state(tx, target.record.item_id, &patch)
                        });
                        SyncOutcome::Missing
                    }
                    FileStatOutcome::Inaccessible => SyncOutcome::Failed,
                }
            }
            WatchTargetKind::Folder => sync_changed_folder(db, wakeup, target),
        };
        match outcome {
            SyncOutcome::EnqueuedFile => stats.enqueued_files += 1,
            SyncOutcome::EnqueuedFolder => stats.enqueued_folders += 1,
            SyncOutcome::Unchanged | SyncOutcome::AlreadyQueued | SyncOutcome::MarkedDirty => {
                stats.unchanged_skipped += 1;
            }
            SyncOutcome::Missing => stats.missing_detected += 1,
            SyncOutcome::CloudPlaceholder => stats.cloud_placeholders_skipped += 1,
            SyncOutcome::DeferredPower => stats.deferred_by_power += 1,
            SyncOutcome::DeferredWriteQuiescence | SyncOutcome::Failed => {}
        }
    }
    Ok(stats)
}

fn sync_changed_file_bytes(
    db: &Db,
    objects: &ObjectStore,
    wakeup: &WorkerWakeup,
    target: &WatchTargetWithStorage,
    size_bytes: u64,
    mtime_us: i64,
) -> SyncOutcome {
    let item_id = target.record.item_id;
    let path = Path::new(&target.record.canonical_path);
    let now = utc_now();

    // Enforce parser input budget BEFORE hashing or copying bytes.
    let byte_limit = input_budget_for_path(path);
    if size_bytes > byte_limit as u64 {
        let mut patch = WatchStatePatch::status_only(WatchStatus::Error, now);
        patch.last_error_code = Some(Some("input_too_large".to_owned()));
        let _ = db.write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
        return SyncOutcome::Failed;
    }

    // L3 Short-Circuit 2: streaming SHA-256 comparison against latest stored asset.
    let Ok((sha256, actual_size)) = hash_file_streaming(path, byte_limit) else {
        return SyncOutcome::Failed;
    };

    let latest_asset = db
        .snapshot(|conn| {
            let assets = repositories::assets_for_item(conn, item_id)?;
            Ok(assets
                .into_iter()
                .rev()
                .find(|a| a.storage_mode() != StorageMode::Inline))
        })
        .ok()
        .flatten();
    let Some(prev_asset) = latest_asset else {
        return SyncOutcome::Failed;
    };

    if prev_asset.sha256() == sha256 {
        // File bytes are identical (e.g. `touch` or no-op save): update metadata only.
        let mut patch = WatchStatePatch::status_only(WatchStatus::Active, now);
        patch.last_size_bytes = Some(Some(actual_size));
        patch.last_mtime_us = Some(Some(mtime_us));
        patch.last_sha256 = Some(Some(sha256));
        patch.last_synced_at = Some(now);
        patch.deferred_reason = Some(None);
        patch.last_error_code = Some(None);
        let _ = db.write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
        return SyncOutcome::Unchanged;
    }

    // Check active ParseDocument job state before touching ObjectStore.
    if let Ok(active_state) = active_job_state(db, item_id, JobType::ParseDocument) {
        match active_state {
            Some(JobStatus::Running) => {
                let _ = db.write(|tx| watch_store::mark_dirty_while_running(tx, item_id, now));
                return SyncOutcome::MarkedDirty;
            }
            Some(JobStatus::Queued | JobStatus::RetryWait) => {
                return SyncOutcome::AlreadyQueued;
            }
            _ => {}
        }
    }

    // For `managed` items, write bytes to ObjectStore FIRST (bytes-before-DB invariant).
    let object_key = match prev_asset.storage_mode() {
        StorageMode::Managed => match objects.put_file(path) {
            Ok(stored) => Some(stored.key().to_owned()),
            Err(_) => return SyncOutcome::Failed,
        },
        StorageMode::Reference => None,
        StorageMode::Inline => return SyncOutcome::Failed,
    };

    let committed = db.write(|tx| {
        let Some(current_item) = repositories::get_item(tx, item_id, false)? else {
            return Ok(SyncOutcome::Failed);
        };
        if current_item.security_level() == SecurityLevel::Secret {
            return Ok(SyncOutcome::Failed);
        }
        // Re-check active parse job inside the write transaction.
        if let Some(status) = active_job_state_in(tx, item_id, JobType::ParseDocument)? {
            return match status {
                JobStatus::Running => {
                    watch_store::mark_dirty_while_running(tx, item_id, now)?;
                    Ok(SyncOutcome::MarkedDirty)
                }
                _ => Ok(SyncOutcome::AlreadyQueued),
            };
        }

        let next_revision = current_item
            .current_revision()
            .checked_add(1)
            .ok_or_else(|| IwError::internal("item revision overflow"))?;

        let new_asset = Asset::from_parts(
            AssetId::new_v7(),
            item_id,
            prev_asset.storage_mode(),
            prev_asset.original_name(),
            prev_asset.mime_type(),
            actual_size,
            &sha256,
            now,
            object_key.as_deref(),
        )?;
        repositories::add_asset(tx, &new_asset)?;

        let updated_item = Item::from_parts(
            current_item.id(),
            current_item.title(),
            current_item.primary_type(),
            current_item.security_level(),
            current_item.cloud_policy(),
            next_revision,
            current_item.created_at(),
            now,
            current_item.summary(),
            current_item.deleted_at(),
            current_item.category(),
            current_item.tags(),
            current_item.format().map(|f| f.as_str()),
        )?;
        repositories::update_item(tx, &updated_item)?;

        let mut details = JsonMap::new();
        details.insert("sha256".to_owned(), Value::String(sha256.clone()));
        details.insert("size_bytes".to_owned(), Value::from(actual_size));
        let mut patch_map = JsonMap::new();
        patch_map.insert(
            "operation".to_owned(),
            Value::String("external_file_sync".to_owned()),
        );
        patch_map.insert("details".to_owned(), Value::Object(details));
        let rev = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            next_revision,
            patch_map,
            ActorKind::System,
            now,
        )?;
        repositories::add_revision(tx, &rev)?;

        let mut state_patch = WatchStatePatch::status_only(WatchStatus::Active, now);
        state_patch.last_size_bytes = Some(Some(actual_size));
        state_patch.last_mtime_us = Some(Some(mtime_us));
        state_patch.last_sha256 = Some(Some(sha256));
        state_patch.last_event_at = Some(now);
        state_patch.last_synced_at = Some(now);
        state_patch.dirty_while_running = Some(false);
        state_patch.deferred_reason = Some(None);
        state_patch.last_error_code = Some(None);
        watch_store::update_watch_state(tx, item_id, &state_patch)?;

        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::ParseDocument,
            limits::WATCH_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        Ok(SyncOutcome::EnqueuedFile)
    });

    match committed {
        Ok(SyncOutcome::EnqueuedFile) => {
            wakeup.notify_work();
            SyncOutcome::EnqueuedFile
        }
        Ok(other) => other,
        Err(_) => SyncOutcome::Failed,
    }
}

fn sync_changed_folder(
    db: &Db,
    wakeup: &WorkerWakeup,
    target: &WatchTargetWithStorage,
) -> SyncOutcome {
    let item_id = target.record.item_id;
    let path = Path::new(&target.record.canonical_path);
    let now = utc_now();

    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) | Err(_) => {
            let mut patch = WatchStatePatch::status_only(WatchStatus::Missing, now);
            patch.deferred_reason = Some(None);
            let _ = db.write(|tx| watch_store::update_watch_state(tx, item_id, &patch));
            return SyncOutcome::Missing;
        }
    }

    let committed = db.write(|tx| {
        let Some(item) = repositories::get_item(tx, item_id, false)? else {
            return Ok(SyncOutcome::Failed);
        };
        let sources = repositories::sources_for_item(tx, item_id)?;
        if !sources.iter().any(|s| s.kind() == SourceKind::Folder) {
            return Ok(SyncOutcome::Failed);
        }
        if let Some(status) = active_job_state_in(tx, item_id, JobType::AnalyzeFolder)? {
            return match status {
                JobStatus::Running => {
                    watch_store::mark_dirty_while_running(tx, item_id, now)?;
                    Ok(SyncOutcome::MarkedDirty)
                }
                _ => Ok(SyncOutcome::AlreadyQueued),
            };
        }

        let key = format!(
            "analyze_folder:watch:{item_id}:r{}:{}",
            item.current_revision(),
            uuid::Uuid::now_v7()
        );
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::AnalyzeFolder,
            limits::WATCH_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&key),
            now,
        )?;

        let mut state_patch = WatchStatePatch::status_only(WatchStatus::Active, now);
        state_patch.last_event_at = Some(now);
        state_patch.dirty_while_running = Some(false);
        state_patch.deferred_reason = Some(None);
        state_patch.last_error_code = Some(None);
        watch_store::update_watch_state(tx, item_id, &state_patch)?;
        Ok(SyncOutcome::EnqueuedFolder)
    });

    match committed {
        Ok(SyncOutcome::EnqueuedFolder) => {
            wakeup.notify_work();
            SyncOutcome::EnqueuedFolder
        }
        Ok(other) => other,
        Err(_) => SyncOutcome::Failed,
    }
}

fn active_job_state(db: &Db, item_id: ItemId, job_type: JobType) -> Result<Option<JobStatus>> {
    db.read(|conn| active_job_state_in(conn, item_id, job_type))
}

fn active_job_state_in(
    conn: &inflow_storage::db::Connection,
    item_id: ItemId,
    job_type: JobType,
) -> Result<Option<JobStatus>> {
    let jobs = job_repo::list(
        conn,
        &JobListQuery {
            status: None,
            item_id: Some(item_id),
            job_type: Some(job_type),
            subject_type: None,
            limit: 10,
            offset: 0,
        },
    )?;
    let mut found_queued = false;
    for job in jobs {
        match job.status() {
            JobStatus::Running => return Ok(Some(JobStatus::Running)),
            JobStatus::Queued | JobStatus::RetryWait => found_queued = true,
            _ => {}
        }
    }
    if found_queued {
        Ok(Some(JobStatus::Queued))
    } else {
        Ok(None)
    }
}

fn hash_file_streaming(path: &Path, max_bytes: usize) -> std::io::Result<(String, u64)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_READ_CHUNK];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "file exceeds watch input limit",
            ));
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((hex, total))
}

fn is_heavy_target(target: &WatchTargetWithStorage) -> bool {
    if target.record.target_kind == WatchTargetKind::Folder {
        return false;
    }
    if target
        .record
        .last_size_bytes
        .is_some_and(|s| s >= limits::WATCH_HEAVY_FILE_BYTES)
    {
        return true;
    }
    is_heavy_extension(Path::new(&target.record.canonical_path))
}

fn is_heavy_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "fbx"
                | "glb"
                | "gltf"
                | "obj"
                | "stl"
                | "3mf"
                | "pdf"
                | "mp3"
                | "wav"
                | "m4a"
                | "flac"
                | "ogg"
                | "mp4"
                | "mkv"
                | "mov"
                | "webm"
                | "avi"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "bmp"
                | "tiff"
                | "tif"
        )
    )
}

fn input_budget_for_path(path: &Path) -> usize {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("fbx" | "glb" | "gltf" | "obj" | "stl" | "3mf") => limits::MAX_MODEL_INPUT_BYTES,
        Some("mp3" | "wav" | "m4a" | "flac" | "ogg" | "mp4" | "mkv" | "mov" | "webm" | "avi") => {
            limits::MAX_MEDIA_INPUT_BYTES
        }
        _ => limits::MAX_INPUT_BYTES,
    }
}
