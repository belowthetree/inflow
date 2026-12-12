//! Thread-safe registry of in-flight and recently finished streaming runs.
//!
//! The streaming Agent contract is short polling: starting a run returns its id
//! immediately, `agent_events` copies whatever has been produced so far, and
//! `agent_cancel` flips a flag the worker polls. This module owns that state and
//! nothing else -- it never calls a model, a provider or the database, which
//! keeps it cheap to unit test with an injected clock and real worker threads.
//!
//! ## Concurrency rules
//!
//! * every mutation and snapshot happens under one mutex;
//! * [`AgentRunRegistry::read`] never waits for the model: it only copies events
//!   and the terminal result that have already been recorded;
//! * finished runs stay readable for the retention window and are then dropped
//!   by [`AgentRunRegistry::cleanup`] (also run opportunistically on start,
//!   read and cancel);
//! * at most `max_runs` runs exist: the oldest finished run is evicted first,
//!   and an active run only when every retained run is still running. An
//!   evicted active run observes `cancel_requested == true` on its next poll,
//!   so its orphaned worker stops instead of running unobserved;
//! * events, accumulated text and the terminal result are bounded, so a runaway
//!   stream cannot exhaust memory (the same truncation/drop order as Python).
//!
//! ## Worker ownership
//!
//! Core may either let the registry spawn the worker
//! ([`AgentRunRegistry::start_worker`]) or own the thread itself and attach the
//! handle with [`AgentRunRegistry::attach_thread`]. Both paths record the thread
//! so [`AgentRunRegistry::close`] can cancel it and wait for it briefly. A
//! cancellation is cooperative: [`AgentRunRegistry::cancel_requested`] is the
//! flag the engine/worker polls between stream reads and tool calls. Reading
//! never waits for the worker, and closing removes every record first, so a
//! late event append or completion is a silent no-op instead of a race.
//!
//! ## Result bounds
//!
//! The terminal payload is typed by [`AgentRunResult`]; the 512 KiB limit is
//! measured on its JSON representation (UTF-8 bytes). When the payload is too
//! large the diagnostic `messages` field is dropped first; if the rest is still
//! too large the registry stores the stable `llm_unavailable` fallback, exactly
//! like the Python run table. Callers never receive a partial result.

use std::collections::HashMap;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use inflow_domain::ids::AgentRunId;
use inflow_domain::{IwError, Result};

use crate::contracts::{
    AgentCancelResult, AgentEvent, AgentRunPage, AgentRunResult, EventType, RunStatus,
    ToolCallRecord, ToolPhase, MAX_EVENTS_PER_RUN, MAX_RESULT_BYTES, MAX_RUNS,
    MAX_SESSION_ID_CHARS, MAX_TEXT_CHARS_PER_RUN, MAX_TRACE_NAME_CHARS, RUN_RETENTION_SECONDS,
};

/// How long [`AgentRunRegistry::close`] waits for the workers to observe the
/// cancellation flag (matches the Python `_CLOSE_JOIN_SECONDS`).
pub const DEFAULT_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// How often `close` re-checks an attached worker that never finishes during
/// the shutdown window. Rust has no timed `join`, so the wait is sliced.
const CLOSE_POLL_SLICE: Duration = Duration::from_millis(5);

/// Generate the contract-shaped opaque run id (`run-<uuid>`).
#[must_use]
pub fn new_run_id() -> AgentRunId {
    AgentRunId::new_v7()
}

/// Limits of one [`AgentRunRegistry`].
///
/// The defaults are the frozen streaming contract (32 runs, five minutes of
/// retention, 2 000 events, 100 000 text characters, 512 KiB of result JSON);
/// tests and future callers may inject smaller values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunRegistryConfig {
    /// Maximum number of retained runs (at least 1).
    pub max_runs: usize,
    /// How long finished runs stay readable.
    pub retention: Duration,
    /// Maximum number of recorded events per run (at least 1).
    pub max_events: usize,
    /// Maximum accumulated text characters per run.
    pub max_text_chars: usize,
    /// Maximum UTF-8 bytes of the JSON result payload per run.
    pub max_result_bytes: usize,
}

impl Default for AgentRunRegistryConfig {
    fn default() -> Self {
        Self {
            max_runs: MAX_RUNS,
            retention: Duration::from_secs(RUN_RETENTION_SECONDS),
            max_events: MAX_EVENTS_PER_RUN,
            max_text_chars: MAX_TEXT_CHARS_PER_RUN,
            max_result_bytes: MAX_RESULT_BYTES,
        }
    }
}

impl AgentRunRegistryConfig {
    /// Reject limits that could never hold a run or an event.
    ///
    /// # Errors
    ///
    /// `validation_error` with `field = max_runs` / `max_events` when the value
    /// is zero.
    pub fn validate(&self) -> Result<()> {
        if self.max_runs < 1 {
            return Err(IwError::validation(
                "max_runs",
                "max_runs must be a positive integer",
            ));
        }
        if self.max_events < 1 {
            return Err(IwError::validation(
                "max_events",
                "max_events must be a positive integer",
            ));
        }
        Ok(())
    }
}

/// Monotonic clock used for retention decisions.
///
/// Production code uses the default time source of [`AgentRunRegistry::new`];
/// tests inject a fake clock so expiry/eviction assertions never sleep.
pub trait RunClock: Send + Sync {
    /// Monotonic time in microseconds since an arbitrary fixed origin.
    fn now_micros(&self) -> u64;
}

/// Default monotonic clock built from [`Instant`].
struct SystemRunClock {
    origin: Instant,
}

impl SystemRunClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl RunClock for SystemRunClock {
    fn now_micros(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

/// Mutable run table; every access goes through [`Shared::state`].
#[derive(Default)]
struct State {
    runs: HashMap<AgentRunId, Run>,
    /// Insertion order, used to evict the oldest run deterministically.
    order: Vec<AgentRunId>,
    /// Once closed, no new work may be registered; late worker records are no-ops.
    closed: bool,
}

/// One retained run.
struct Run {
    session_id: String,
    cancelled: bool,
    events: Vec<AgentEvent>,
    text_chars: usize,
    done: bool,
    result: Option<AgentRunResult>,
    finished_at: Option<u64>,
    thread: Option<JoinHandle<()>>,
}

/// State shared with spawned workers (so a panicking worker can record the
/// stable fallback result without holding a reference to the registry itself).
struct Shared {
    config: AgentRunRegistryConfig,
    clock: Arc<dyn RunClock>,
    state: Mutex<State>,
    finished: Condvar,
}

/// Thread-safe run table: create, append, read, finish, cancel, close.
///
/// The registry is safe to share across threads (`Send + Sync`). Clone the
/// surrounding [`Arc`] when a worker closure needs to publish events or finish
/// its own run.
pub struct AgentRunRegistry {
    shared: Arc<Shared>,
}

impl fmt::Debug for AgentRunRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let runs = self
            .shared
            .state
            .try_lock()
            .map_or(0, |state| state.runs.len());
        formatter
            .debug_struct("AgentRunRegistry")
            .field("runs", &runs)
            .field("config", &self.shared.config)
            .finish()
    }
}

impl Default for AgentRunRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRunRegistry {
    /// Build a registry with the frozen contract limits and the system clock.
    #[must_use]
    pub fn new() -> Self {
        Self::from_shared(Arc::new(Shared {
            config: AgentRunRegistryConfig::default(),
            clock: Arc::new(SystemRunClock::new()),
            state: Mutex::new(State::default()),
            finished: Condvar::new(),
        }))
    }

    /// Build a registry with explicit limits and the system clock.
    ///
    /// # Errors
    ///
    /// `validation_error` when the limits are unusable (see
    /// [`AgentRunRegistryConfig::validate`]).
    pub fn with_config(config: AgentRunRegistryConfig) -> Result<Self> {
        Self::with_clock(config, Arc::new(SystemRunClock::new()))
    }

    /// Build a registry with explicit limits and an injected clock.
    ///
    /// # Errors
    ///
    /// `validation_error` when the limits are unusable.
    pub fn with_clock(config: AgentRunRegistryConfig, clock: Arc<dyn RunClock>) -> Result<Self> {
        config.validate()?;
        Ok(Self::from_shared(Arc::new(Shared {
            config,
            clock,
            state: Mutex::new(State::default()),
            finished: Condvar::new(),
        })))
    }

    fn from_shared(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    // ------------------------------------------------------------------
    // Lifecycle
    // ------------------------------------------------------------------

    /// Register one run without starting a worker thread.
    ///
    /// Use this when the caller owns the worker and will attach it with
    /// [`AgentRunRegistry::attach_thread`]. The session id is trimmed and must
    /// be non-empty and at most [`MAX_SESSION_ID_CHARS`] characters, exactly
    /// like the frozen [`crate::ToolContext`] contract. Expired runs are
    /// cleaned up and the oldest run is evicted first when the table is full.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid session id or a duplicate run id.
    pub fn start(&self, run_id: AgentRunId, session_id: &str) -> Result<()> {
        let session_id = normalized_session_id(session_id)?;
        let mut state = self.shared.lock_state();
        if state.closed {
            drop(state);
            return Err(IwError::service_closed());
        }
        let mut removed = cleanup_locked(&self.shared, &mut state);
        if state.runs.contains_key(&run_id) {
            drop(state);
            if removed > 0 {
                self.shared.finished.notify_all();
            }
            return Err(duplicate_run_error());
        }
        removed += make_room_locked(&self.shared, &mut state);
        state.runs.insert(
            run_id,
            Run {
                session_id,
                cancelled: false,
                events: Vec::new(),
                text_chars: 0,
                done: false,
                result: None,
                finished_at: None,
                thread: None,
            },
        );
        state.order.push(run_id);
        drop(state);
        if removed > 0 {
            self.shared.finished.notify_all();
        }
        Ok(())
    }

    /// Register a run and execute `worker` on a fresh background thread.
    ///
    /// The worker receives the run id and is expected to publish events with
    /// [`AgentRunRegistry::append_events`], poll
    /// [`AgentRunRegistry::cancel_requested`] and finally call
    /// [`AgentRunRegistry::finish`]. A panic anywhere in the worker is caught
    /// and recorded as the stable `llm_unavailable` fallback, so a client is
    /// never left polling forever and exception text never enters the result.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid session id or duplicate run id;
    /// `internal_error` when the operating system refuses to spawn the thread.
    pub fn start_worker<F>(&self, run_id: AgentRunId, session_id: &str, worker: F) -> Result<()>
    where
        F: FnOnce(AgentRunId) + Send + 'static,
    {
        let session_id = normalized_session_id(session_id)?;
        let mut state = self.shared.lock_state();
        if state.closed {
            drop(state);
            return Err(IwError::service_closed());
        }
        let mut removed = cleanup_locked(&self.shared, &mut state);
        if state.runs.contains_key(&run_id) {
            drop(state);
            if removed > 0 {
                self.shared.finished.notify_all();
            }
            return Err(duplicate_run_error());
        }
        removed += make_room_locked(&self.shared, &mut state);
        let shared = Arc::clone(&self.shared);
        let panic_session = session_id.clone();
        // Spawn inside the lock so a concurrent close cannot miss the worker:
        // the new thread blocks on its first registry call until the record is
        // committed and the lock is released.
        let handle = match thread::Builder::new()
            .name(worker_thread_name(run_id))
            .spawn(move || {
                let outcome = catch_unwind(AssertUnwindSafe(move || worker(run_id)));
                if outcome.is_err() {
                    finish_shared(&shared, run_id, fallback_result(&panic_session));
                }
            }) {
            Ok(handle) => handle,
            Err(_) => {
                drop(state);
                if removed > 0 {
                    self.shared.finished.notify_all();
                }
                return Err(IwError::internal("failed to start the agent run worker"));
            }
        };
        state.runs.insert(
            run_id,
            Run {
                session_id,
                cancelled: false,
                events: Vec::new(),
                text_chars: 0,
                done: false,
                result: None,
                finished_at: None,
                thread: Some(handle),
            },
        );
        state.order.push(run_id);
        drop(state);
        if removed > 0 {
            self.shared.finished.notify_all();
        }
        Ok(())
    }

    /// Whether this registry has been closed and refuses new work.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.lock_state().closed
    }

    /// Attach an externally spawned worker thread to a registered run.
    ///
    /// [`AgentRunRegistry::close`] then cancels and briefly waits for that
    /// thread like a registry-spawned worker.
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` for an unknown/expired run; `validation_error`
    /// when a thread is already attached.
    pub fn attach_thread(&self, run_id: AgentRunId, handle: JoinHandle<()>) -> Result<()> {
        let mut state = self.shared.lock_state();
        let Some(run) = state.runs.get_mut(&run_id) else {
            drop(state);
            return Err(IwError::agent_run_not_found(run_id));
        };
        if run.thread.is_some() {
            drop(state);
            return Err(IwError::validation(
                "run_id",
                "agent run already has an attached worker thread",
            ));
        }
        run.thread = Some(handle);
        Ok(())
    }

    /// Cancel every run, drop all records and briefly wait for the workers.
    ///
    /// Runs are removed before the wait, so an event append or completion that
    /// races with shutdown is a no-op: no new event or result can appear after
    /// this method returns. A worker that ignores the flag is detached once the
    /// timeout expires instead of blocking shutdown forever.
    pub fn close(&self) {
        self.close_with_timeout(DEFAULT_CLOSE_TIMEOUT);
    }

    /// [`AgentRunRegistry::close`] with an explicit wait budget.
    pub fn close_with_timeout(&self, timeout: Duration) {
        let current = thread::current().id();
        let mut threads = Vec::new();
        {
            let mut state = self.shared.lock_state();
            state.closed = true;
            let order = state.order.clone();
            for run_id in &order {
                if let Some(run) = state.runs.get_mut(run_id) {
                    if run.done {
                        continue;
                    }
                    run.cancelled = true;
                    if let Some(handle) = run.thread.take() {
                        if handle.thread().id() != current {
                            threads.push(handle);
                        }
                    }
                }
            }
            state.runs.clear();
            state.order.clear();
        }
        self.shared.finished.notify_all();
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(Instant::now);
        for handle in threads {
            while !handle.is_finished() {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                let slice = remaining.min(CLOSE_POLL_SLICE);
                let guard = self.shared.lock_state();
                let _ = self.shared.finished.wait_timeout(guard, slice);
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }

    // ------------------------------------------------------------------
    // Events
    // ------------------------------------------------------------------

    /// Append progress events; return how many were stored.
    ///
    /// Events are normalised (text events keep only non-empty text, tool events
    /// only `phase`/`name`/`ok`, names trimmed to 200 characters) and bounded
    /// by the event-count and accumulated-text limits. Invalid events are
    /// dropped. An unknown (expired/evicted), finished or closed run silently
    /// ignores the input and returns 0: a completion race must never panic
    /// inside the worker's event observer.
    pub fn append_events(&self, run_id: AgentRunId, events: &[AgentEvent]) -> usize {
        if events.is_empty() {
            return 0;
        }
        let mut state = self.shared.lock_state();
        let Some(run) = state.runs.get_mut(&run_id) else {
            return 0;
        };
        if run.done {
            return 0;
        }
        let max_events = self.shared.config.max_events;
        let max_text_chars = self.shared.config.max_text_chars;
        let mut appended = 0;
        for event in events {
            if run.events.len() >= max_events {
                break;
            }
            let remaining = max_text_chars.saturating_sub(run.text_chars);
            let Some(normalised) = normalise_event(event, remaining) else {
                continue;
            };
            if let Some(text) = normalised.text.as_deref() {
                run.text_chars += text.chars().count();
            }
            run.events.push(normalised);
            appended += 1;
        }
        appended
    }

    /// Copy events after `cursor` plus the terminal result when done.
    ///
    /// Never waits for the model. `cursor` is the number of events the caller
    /// has already consumed; a cursor beyond the current end is clamped to it,
    /// exactly like the Python run table (so a caller that skips polling for a
    /// while simply receives everything at once).
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` when the run is unknown, expired, evicted or was
    /// closed.
    pub fn read(&self, run_id: AgentRunId, cursor: u64) -> Result<AgentRunPage> {
        let (outcome, removed) = {
            let mut state = self.shared.lock_state();
            let removed = cleanup_locked(&self.shared, &mut state);
            let outcome = match state.runs.get(&run_id) {
                None => Err(IwError::agent_run_not_found(run_id)),
                Some(run) => {
                    let total = run.events.len();
                    let start = usize::try_from(cursor).unwrap_or(usize::MAX).min(total);
                    Ok(AgentRunPage {
                        run_id,
                        cursor: u64::try_from(total).unwrap_or(u64::MAX),
                        events: run.events[start..].to_vec(),
                        done: run.done,
                        result: if run.done { run.result.clone() } else { None },
                    })
                }
            };
            (outcome, removed)
        };
        if removed > 0 {
            self.shared.finished.notify_all();
        }
        outcome
    }

    // ------------------------------------------------------------------
    // Completion, cancellation and notifications
    // ------------------------------------------------------------------

    /// Record the terminal payload once; return whether it was stored.
    ///
    /// A second completion (or one for an unknown/closed run) is ignored so a
    /// late result can never overwrite the first. On success waiters blocked in
    /// [`AgentRunRegistry::wait_done`] are notified.
    pub fn finish(&self, run_id: AgentRunId, result: AgentRunResult) -> bool {
        let stored = {
            let mut state = self.shared.lock_state();
            let now = self.shared.clock.now_micros();
            finish_locked(&self.shared, &mut state, run_id, result, now)
        };
        if stored {
            self.shared.finished.notify_all();
        }
        stored
    }

    /// Ask a running worker to stop.
    ///
    /// Returns `cancelled = true` while the run is active (a repeated cancel is
    /// still `true`) and `false` once it already finished. An unknown, expired
    /// or closed run is an `agent_run_not_found` error, matching the RPC
    /// contract; workers that need the orphan-safe flag use
    /// [`AgentRunRegistry::cancel_requested`].
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` for an unknown/expired run.
    pub fn cancel(&self, run_id: AgentRunId) -> Result<AgentCancelResult> {
        let (outcome, removed) = {
            let mut state = self.shared.lock_state();
            let removed = cleanup_locked(&self.shared, &mut state);
            let outcome = match state.runs.get_mut(&run_id) {
                None => Err(IwError::agent_run_not_found(run_id)),
                Some(run) if run.done => Ok(AgentCancelResult { cancelled: false }),
                Some(run) => {
                    run.cancelled = true;
                    Ok(AgentCancelResult { cancelled: true })
                }
            };
            (outcome, removed)
        };
        if removed > 0 {
            self.shared.finished.notify_all();
        }
        outcome
    }

    /// Poll the cancellation flag for one run.
    ///
    /// An unknown run (expired, evicted, closed, or never registered) reports
    /// `true`, so an orphaned worker stops promptly instead of continuing
    /// unobserved. This is the flag the engine polls between provider reads and
    /// tool calls.
    #[must_use]
    pub fn cancel_requested(&self, run_id: AgentRunId) -> bool {
        let state = self.shared.lock_state();
        state.runs.get(&run_id).is_none_or(|run| run.cancelled)
    }

    /// Block until the run finishes or `timeout` expires.
    ///
    /// This is the completion-notification seam for core: it is driven by a
    /// condition variable (never by polling) and returns:
    ///
    /// * `Ok(Some(result))` once the terminal payload is recorded;
    /// * `Ok(None)` when the timeout expires while the run is still active;
    /// * `agent_run_not_found` when the run is unknown, expired or was closed
    ///   while waiting.
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` for an unknown/expired/closed run.
    pub fn wait_done(
        &self,
        run_id: AgentRunId,
        timeout: Duration,
    ) -> Result<Option<AgentRunResult>> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(Instant::now);
        let mut state = self.shared.lock_state();
        loop {
            let _removed = cleanup_locked(&self.shared, &mut state);
            match state.runs.get(&run_id) {
                None => {
                    drop(state);
                    self.shared.finished.notify_all();
                    return Err(IwError::agent_run_not_found(run_id));
                }
                Some(run) if run.done => return Ok(run.result.clone()),
                Some(_) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining = deadline.saturating_duration_since(now);
            let (guard, _timed_out) = self
                .shared
                .finished
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
            state = guard;
        }
    }

    // ------------------------------------------------------------------
    // Retention and inspection
    // ------------------------------------------------------------------

    /// Drop finished runs past their retention window; return how many.
    pub fn cleanup(&self) -> usize {
        let removed = {
            let mut state = self.shared.lock_state();
            cleanup_locked(&self.shared, &mut state)
        };
        if removed > 0 {
            self.shared.finished.notify_all();
        }
        removed
    }

    /// Number of runs that have not finished yet.
    #[must_use]
    pub fn active_count(&self) -> usize {
        let state = self.shared.lock_state();
        state.runs.values().filter(|run| !run.done).count()
    }

    /// Number of retained runs (active plus finished within the retention).
    #[must_use]
    pub fn len(&self) -> usize {
        self.shared.lock_state().runs.len()
    }

    /// Whether the registry currently retains no runs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ----------------------------------------------------------------------
// Internal helpers
// ----------------------------------------------------------------------

impl Shared {
    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn duplicate_run_error() -> IwError {
    IwError::validation("run_id", "agent run id is already registered")
}

fn normalized_session_id(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "session_id",
            "session_id must not be empty",
        ));
    }
    if cleaned.chars().count() > MAX_SESSION_ID_CHARS {
        return Err(IwError::validation(
            "session_id",
            format!("session_id must be at most {MAX_SESSION_ID_CHARS} characters"),
        )
        .with_detail("max_length", MAX_SESSION_ID_CHARS));
    }
    Ok(cleaned.to_owned())
}

fn worker_thread_name(run_id: AgentRunId) -> String {
    let rendered = run_id.to_string();
    let tail: String = rendered
        .chars()
        .skip(rendered.chars().count().saturating_sub(12))
        .collect();
    format!("agent-run-{tail}")
}

/// Drop expired finished runs. The caller must hold the state lock.
fn cleanup_locked(shared: &Shared, state: &mut State) -> usize {
    let now = shared.clock.now_micros();
    let retention = u64::try_from(shared.config.retention.as_micros()).unwrap_or(u64::MAX);
    let expired: Vec<AgentRunId> = state
        .order
        .iter()
        .copied()
        .filter(|run_id| {
            state.runs.get(run_id).is_some_and(|run| {
                run.done
                    && run
                        .finished_at
                        .is_some_and(|finished| now.saturating_sub(finished) > retention)
            })
        })
        .collect();
    for run_id in &expired {
        remove_locked(state, *run_id);
    }
    expired.len()
}

/// Evict the oldest finished run first, then the oldest run, until there is
/// room for one more; return how many runs were removed. The caller must hold
/// the state lock.
fn make_room_locked(shared: &Shared, state: &mut State) -> usize {
    let mut removed = 0;
    while state.runs.len() >= shared.config.max_runs {
        let finished = state
            .order
            .iter()
            .copied()
            .find(|run_id| state.runs.get(run_id).is_some_and(|run| run.done));
        let Some(victim) = finished.or_else(|| state.order.first().copied()) else {
            break;
        };
        remove_locked(state, victim);
        removed += 1;
    }
    removed
}

fn remove_locked(state: &mut State, run_id: AgentRunId) {
    state.runs.remove(&run_id);
    if let Some(position) = state
        .order
        .iter()
        .position(|candidate| *candidate == run_id)
    {
        state.order.remove(position);
    }
}

/// Record the terminal payload; the caller must hold the state lock.
fn finish_locked(
    shared: &Shared,
    state: &mut State,
    run_id: AgentRunId,
    result: AgentRunResult,
    now: u64,
) -> bool {
    let Some(run) = state.runs.get_mut(&run_id) else {
        return false;
    };
    if run.done {
        return false;
    }
    run.result = Some(normalized_result(
        result,
        &run.session_id,
        shared.config.max_result_bytes,
    ));
    run.done = true;
    run.finished_at = Some(now);
    true
}

/// Finish from a spawned worker without access to the registry handle.
fn finish_shared(shared: &Shared, run_id: AgentRunId, result: AgentRunResult) -> bool {
    let stored = {
        let mut state = shared.lock_state();
        let now = shared.clock.now_micros();
        finish_locked(shared, &mut state, run_id, result, now)
    };
    if stored {
        shared.finished.notify_all();
    }
    stored
}

/// Return a JSON-safe event or `None` when it must be dropped.
fn normalise_event(event: &AgentEvent, remaining: usize) -> Option<AgentEvent> {
    match event.event_type {
        EventType::Text => {
            let text = event.text.as_deref()?;
            if text.is_empty() || remaining == 0 {
                return None;
            }
            let clipped: String = text.chars().take(remaining).collect();
            Some(AgentEvent {
                event_type: EventType::Text,
                text: Some(clipped),
                phase: None,
                name: None,
                ok: None,
                presentation: None,
            })
        }
        EventType::Tool => {
            let name = event.name.as_deref()?.trim();
            if name.is_empty() {
                return None;
            }
            let phase = event.phase?;
            let clipped: String = name.chars().take(MAX_TRACE_NAME_CHARS).collect();
            Some(AgentEvent {
                event_type: EventType::Tool,
                text: None,
                phase: Some(phase),
                name: Some(clipped),
                ok: match phase {
                    ToolPhase::Start => None,
                    ToolPhase::End => Some(event.ok.unwrap_or(false)),
                },
                presentation: None,
            })
        }
        EventType::Presentation => {
            let payload = event.presentation.as_ref()?;
            if !payload.is_object() {
                return None;
            }
            Some(AgentEvent::presentation(payload.clone()))
        }
    }
}

fn fallback_result(session_id: &str) -> AgentRunResult {
    AgentRunResult {
        status: RunStatus::LlmUnavailable,
        answer: None,
        steps: 0,
        tool_trace: Vec::new(),
        session_id: session_id.to_owned(),
        messages: Vec::new(),
    }
}

/// Bound the terminal payload to `max_bytes` of JSON.
///
/// The diagnostic `messages` field is dropped first (it duplicates the trace);
/// if the remainder is still too large the stable fallback is stored, so a
/// caller always sees a complete contract result rather than a truncated one.
fn normalized_result(result: AgentRunResult, session_id: &str, max_bytes: usize) -> AgentRunResult {
    if result_bytes(&result) <= max_bytes {
        return result;
    }
    let mut trimmed = result;
    trimmed.messages.clear();
    if result_bytes(&trimmed) <= max_bytes {
        return trimmed;
    }
    fallback_result(session_id)
}

fn result_bytes(result: &AgentRunResult) -> usize {
    serde_json::to_vec(&result_value(result)).map_or(usize::MAX, |bytes| bytes.len())
}

fn result_value(result: &AgentRunResult) -> serde_json::Value {
    serde_json::json!({
        "status": result.status.as_str(),
        "answer": result.answer,
        "steps": result.steps,
        "tool_trace": result
            .tool_trace
            .iter()
            .map(trace_value)
            .collect::<Vec<_>>(),
        "session_id": result.session_id,
        "messages": result
            .messages
            .iter()
            .cloned()
            .map(serde_json::Value::Object)
            .collect::<Vec<_>>(),
    })
}

fn trace_value(record: &ToolCallRecord) -> serde_json::Value {
    serde_json::json!({
        "name": record.name,
        "ok": record.ok,
        "error_code": record.error_code,
        "confirmed": record.confirmed,
        "arguments": serde_json::Value::Object(record.arguments.clone()),
        "risk": record.risk.as_str(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_matches_the_frozen_contract() {
        let config = AgentRunRegistryConfig::default();
        assert_eq!(config.max_runs, 32);
        assert_eq!(config.retention, Duration::from_secs(300));
        assert_eq!(config.max_events, 2_000);
        assert_eq!(config.max_text_chars, 100_000);
        assert_eq!(config.max_result_bytes, 512 * 1024);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn zero_limits_are_rejected() {
        let no_runs = AgentRunRegistryConfig {
            max_runs: 0,
            ..AgentRunRegistryConfig::default()
        };
        let error = no_runs.validate().expect_err("reject");
        assert_eq!(
            error
                .details()
                .get("field")
                .and_then(|value| value.as_str()),
            Some("max_runs")
        );
        let no_events = AgentRunRegistryConfig {
            max_events: 0,
            ..AgentRunRegistryConfig::default()
        };
        let error = no_events.validate().expect_err("reject");
        assert_eq!(
            error
                .details()
                .get("field")
                .and_then(|value| value.as_str()),
            Some("max_events")
        );
    }

    #[test]
    fn session_ids_are_trimmed_and_bounded() {
        assert_eq!(
            normalized_session_id("  session-1  ").expect("trim"),
            "session-1"
        );
        assert!(normalized_session_id("   ").is_err());
        assert!(normalized_session_id(&"s".repeat(MAX_SESSION_ID_CHARS + 1)).is_err());
    }

    #[test]
    fn events_are_normalised_to_their_canonical_shape() {
        let text = normalise_event(&AgentEvent::text("hello"), 3).expect("text");
        assert_eq!(text.text.as_deref(), Some("hel"));
        assert!(normalise_event(&AgentEvent::text("hello"), 0).is_none());
        assert!(normalise_event(&AgentEvent::text(""), 5).is_none());
        let end = AgentEvent::tool(ToolPhase::End, " info_search ", Some(true));
        let normalised = normalise_event(&end, 20).expect("tool");
        assert_eq!(normalised.name.as_deref(), Some("info_search"));
        assert_eq!(normalised.ok, Some(true));
        let start = AgentEvent::tool(ToolPhase::Start, "info_search", Some(true));
        assert_eq!(normalise_event(&start, 20).expect("tool").ok, None);
    }

    #[test]
    fn oversized_results_drop_messages_then_fall_back() {
        let mut messages = Vec::new();
        let mut message = inflow_domain::models::JsonMap::new();
        message.insert(
            "content".to_owned(),
            serde_json::Value::String("x".repeat(2_000)),
        );
        messages.push(message);
        let result = AgentRunResult {
            status: RunStatus::Answered,
            answer: Some("done".to_owned()),
            steps: 1,
            tool_trace: Vec::new(),
            session_id: "session-1".to_owned(),
            messages,
        };
        let trimmed = normalized_result(result, "session-1", 512);
        assert!(trimmed.messages.is_empty());
        assert_eq!(trimmed.answer.as_deref(), Some("done"));

        let huge = AgentRunResult {
            status: RunStatus::Answered,
            answer: Some("y".repeat(2_000)),
            steps: 1,
            tool_trace: Vec::new(),
            session_id: "session-1".to_owned(),
            messages: Vec::new(),
        };
        let fallback = normalized_result(huge, "session-1", 512);
        assert_eq!(fallback.status, RunStatus::LlmUnavailable);
        assert!(fallback.answer.is_none());
        assert!(fallback.messages.is_empty());
        assert_eq!(fallback.session_id, "session-1");
    }
}
