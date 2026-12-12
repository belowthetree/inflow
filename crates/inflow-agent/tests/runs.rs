//! Behavioural tests for the streaming run table (`AgentRunRegistry`).
//!
//! The registry is pure in-memory state, so these tests drive it with real
//! worker threads and an injected [`RunClock`]: expiry and eviction advance the
//! fake clock instead of sleeping, and completion is observed through
//! `wait_done` (a condition variable), never through a polling race.
//!
//! Covered contract points (review-round-14 §2.3 / T4): run-id shape, cursor
//! semantics, idempotent completion, worker panic containment, unknown/invalid
//! lookups, retention of finished runs, eviction order (finished first, then
//! active), cancellation and repeated cancellation, duplicate ids, event/text
//! caps, event normalisation, result bounding and fallback, concurrent
//! append/read, worker-thread attachment, close semantics and the stable
//! not-found errors.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use inflow_agent::{
    new_run_id, AgentCancelResult, AgentEvent, AgentRunRegistry, AgentRunRegistryConfig,
    AgentRunResult, RunClock, RunStatus, ToolCallRecord, ToolPhase,
};
use inflow_domain::ids::AgentRunId;
use inflow_domain::ErrorCode;
use serde_json::Value;
use uuid::Uuid;

// ----------------------------------------------------------------------
// fixture and helpers
// ----------------------------------------------------------------------

struct FakeClock {
    micros: AtomicU64,
}

impl FakeClock {
    fn new(micros: u64) -> Arc<Self> {
        Arc::new(Self {
            micros: AtomicU64::new(micros),
        })
    }

    fn advance(&self, micros: u64) {
        self.micros.fetch_add(micros, Ordering::SeqCst);
    }
}

impl RunClock for FakeClock {
    fn now_micros(&self) -> u64 {
        self.micros.load(Ordering::SeqCst)
    }
}

fn run_id(seed: u128) -> AgentRunId {
    AgentRunId::from_uuid(Uuid::from_u128(seed))
}

fn registry_with(config: AgentRunRegistryConfig) -> (AgentRunRegistry, Arc<FakeClock>) {
    let clock = FakeClock::new(1_000_000);
    let registry = AgentRunRegistry::with_clock(config, Arc::clone(&clock) as Arc<dyn RunClock>)
        .expect("registry");
    (registry, clock)
}

fn default_registry() -> AgentRunRegistry {
    AgentRunRegistry::new()
}

fn text(value: &str) -> AgentEvent {
    AgentEvent::text(value.to_owned())
}

fn tool_start(name: &str) -> AgentEvent {
    AgentEvent::tool(ToolPhase::Start, name.to_owned(), None)
}

fn answered_result(session_id: &str) -> AgentRunResult {
    AgentRunResult {
        status: RunStatus::Answered,
        answer: Some("done".to_owned()),
        steps: 1,
        tool_trace: Vec::new(),
        session_id: session_id.to_owned(),
        messages: Vec::new(),
    }
}

fn cancelled_result(session_id: &str, partial: &str) -> AgentRunResult {
    AgentRunResult {
        status: RunStatus::Cancelled,
        answer: Some(partial.to_owned()),
        steps: 1,
        tool_trace: Vec::new(),
        session_id: session_id.to_owned(),
        messages: Vec::new(),
    }
}

fn message(content: &str) -> inflow_domain::models::JsonMap {
    let mut object = inflow_domain::models::JsonMap::new();
    object.insert("role".to_owned(), Value::String("assistant".to_owned()));
    object.insert("content".to_owned(), Value::String(content.to_owned()));
    object
}

fn error_code(error: &inflow_domain::IwError) -> ErrorCode {
    error.code()
}

// ----------------------------------------------------------------------
// run id and cursor semantics
// ----------------------------------------------------------------------

#[test]
fn new_run_id_has_the_contract_shape() {
    let id = new_run_id();
    let rendered = id.to_string();
    assert!(rendered.starts_with("run-"));
    assert_eq!(rendered.len(), "run-".len() + 36);
    assert_eq!(
        AgentRunId::parse(&rendered, "run_id").expect("round trip"),
        id
    );
    for invalid in ["", "run-1", "run-123e4567-e89b-42d3-a456-42661417400G"] {
        let error = AgentRunId::parse(invalid, "run_id").expect_err(invalid);
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some("run_id")
        );
    }
}

#[test]
fn append_and_read_cursor_never_duplicates() {
    let registry = default_registry();
    let id = run_id(1);
    registry.start(id, "session-1").expect("start");

    assert_eq!(registry.append_events(id, &[text("a")]), 1);
    let page = registry.read(id, 0).expect("read");
    assert_eq!(page.run_id, id);
    assert_eq!(page.cursor, 1);
    assert_eq!(page.events, vec![text("a")]);
    assert!(!page.done);
    assert!(page.result.is_none());

    assert_eq!(registry.append_events(id, &[tool_start("info_search")]), 1);
    let page = registry.read(id, page.cursor).expect("read next");
    assert_eq!(page.cursor, 2);
    assert_eq!(page.events, vec![tool_start("info_search")]);
    // An older cursor returns the same slice again (no duplicate compaction),
    // and an oversized cursor is clamped to the end instead of failing.
    assert_eq!(
        registry.read(id, 1).expect("older cursor").events,
        page.events
    );
    let clamped = registry.read(id, 99).expect("clamped cursor");
    assert_eq!(clamped.cursor, 2);
    assert!(clamped.events.is_empty());

    registry.close();
}

// ----------------------------------------------------------------------
// lifecycle
// ----------------------------------------------------------------------

#[test]
fn finish_records_result_and_is_idempotent() {
    let registry = default_registry();
    let id = run_id(2);
    registry.start(id, "session-1").expect("start");
    registry.append_events(id, &[text("done")]);

    assert!(registry.finish(id, answered_result("session-1")));
    let page = registry.read(id, 0).expect("read");
    assert!(page.done);
    assert_eq!(page.result, Some(answered_result("session-1")));
    assert_eq!(page.events, vec![text("done")]);

    // A late second completion never replaces the recorded result.
    assert!(!registry.finish(id, cancelled_result("session-1", "late")));
    assert_eq!(
        registry.read(id, 0).expect("read").result,
        Some(answered_result("session-1"))
    );
    // Events after completion are silently dropped.
    assert_eq!(registry.append_events(id, &[text("late")]), 0);
    assert_eq!(registry.active_count(), 0);
    registry.close();
}

#[test]
fn worker_finishes_run_from_its_thread() {
    let registry = Arc::new(default_registry());
    let id = run_id(3);
    let worker = Arc::clone(&registry);
    registry
        .start_worker(id, "session-1", move |started| {
            worker.append_events(started, &[text("chunk")]);
            assert!(worker.finish(started, answered_result("session-1")));
        })
        .expect("start worker");

    let result = registry
        .wait_done(id, Duration::from_secs(5))
        .expect("wait")
        .expect("finished");
    assert_eq!(result.status, RunStatus::Answered);
    assert_eq!(result.session_id, "session-1");
    assert_eq!(registry.active_count(), 0);
    let page = registry.read(id, 0).expect("read");
    assert!(page.done);
    assert_eq!(page.events, vec![text("chunk")]);
    registry.close();
}

#[test]
fn worker_panic_records_a_stable_failure_and_keeps_events() {
    let registry = Arc::new(default_registry());
    let id = run_id(4);
    let worker = Arc::clone(&registry);
    registry
        .start_worker(id, "session-1", move |started| {
            worker.append_events(started, &[text("before")]);
            panic!("boom at C:\\secret");
        })
        .expect("start worker");

    let result = registry
        .wait_done(id, Duration::from_secs(5))
        .expect("wait")
        .expect("finished");
    assert_eq!(result.status, RunStatus::LlmUnavailable);
    assert!(result.answer.is_none());
    assert_eq!(result.steps, 0);
    assert_eq!(result.session_id, "session-1");
    assert!(result.messages.is_empty());
    // The panic text/path never reaches the client-visible result.
    let rendered = format!("{result:?}");
    assert!(!rendered.contains("boom"));
    assert!(!rendered.contains("secret"));
    // Events recorded before the panic stay readable.
    let page = registry.read(id, 0).expect("read");
    assert_eq!(page.events, vec![text("before")]);
    registry.close();
}

#[test]
fn panicking_observer_does_not_change_recorded_state() {
    let registry = Arc::new(default_registry());
    let id = run_id(5);
    let worker = Arc::clone(&registry);
    registry
        .start_worker(id, "session-1", move |started| {
            worker.append_events(started, &[text("first")]);
            // Stand-in for the engine's best-effort `on_event` observer: the
            // panic is caught by the caller and the run keeps going.
            let observer_registry = Arc::clone(&worker);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observer_registry.append_events(started, &[text("second")]);
                panic!("observer broke");
            }));
            assert!(outcome.is_err());
            worker.append_events(started, &[text("third")]);
            assert!(worker.finish(started, answered_result("session-1")));
        })
        .expect("start worker");

    assert!(registry
        .wait_done(id, Duration::from_secs(5))
        .expect("wait")
        .is_some());
    let page = registry.read(id, 0).expect("read");
    assert_eq!(
        page.events,
        vec![text("first"), text("second"), text("third")]
    );
    assert!(page.done);
    registry.close();
}

#[test]
fn unknown_and_invalid_lookups_have_stable_errors() {
    let registry = default_registry();
    let missing = run_id(6);
    let error = registry.read(missing, 0).expect_err("unknown read");
    assert_eq!(error_code(&error), ErrorCode::AgentRunNotFound);
    assert_eq!(
        error.details().get("run_id").and_then(Value::as_str),
        Some(missing.to_string().as_str())
    );
    assert!(!registry.finish(missing, answered_result("session-1")));
    let error = registry.cancel(missing).expect_err("unknown cancel");
    assert_eq!(error_code(&error), ErrorCode::AgentRunNotFound);
    assert!(registry.cancel_requested(missing));
    assert_eq!(registry.append_events(missing, &[text("x")]), 0);
    let error = registry
        .wait_done(missing, Duration::ZERO)
        .expect_err("unknown wait");
    assert_eq!(error_code(&error), ErrorCode::AgentRunNotFound);

    let error = registry.start(run_id(7), "").expect_err("empty session");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("session_id")
    );
    let long_session = "s".repeat(201);
    let error = registry
        .start(run_id(8), &long_session)
        .expect_err("long session");
    assert_eq!(error.code(), ErrorCode::ValidationError);

    let id = run_id(9);
    registry.start(id, "  session-1  ").expect("trimmed start");
    let error = registry.start(id, "session-1").expect_err("duplicate");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("run_id")
    );
    assert_eq!(registry.len(), 1);
    registry.close();
}

// ----------------------------------------------------------------------
// retention and eviction
// ----------------------------------------------------------------------

#[test]
fn retention_expires_finished_runs() {
    let config = AgentRunRegistryConfig {
        retention: Duration::from_secs(10),
        ..AgentRunRegistryConfig::default()
    };
    let (registry, clock) = registry_with(config);
    let id = run_id(10);
    registry.start(id, "session-1").expect("start");
    assert!(registry.finish(id, answered_result("session-1")));
    assert_eq!(registry.cleanup(), 0);
    assert!(registry.read(id, 0).is_ok());

    clock.advance(11_000_000);
    assert_eq!(registry.cleanup(), 1);
    assert_eq!(registry.len(), 0);
    let error = registry.read(id, 0).expect_err("expired");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);
    registry.close();
}

#[test]
fn retention_does_not_drop_running_runs() {
    let config = AgentRunRegistryConfig {
        retention: Duration::from_secs(10),
        ..AgentRunRegistryConfig::default()
    };
    let (registry, clock) = registry_with(config);
    let id = run_id(11);
    registry.start(id, "session-1").expect("start");

    clock.advance(60_000_000);
    assert_eq!(registry.cleanup(), 0);
    let page = registry.read(id, 0).expect("still active");
    assert!(!page.done);
    registry.close();
}

#[test]
fn eviction_prefers_finished_runs() {
    let config = AgentRunRegistryConfig {
        max_runs: 2,
        ..AgentRunRegistryConfig::default()
    };
    let (registry, _clock) = registry_with(config);
    let finished = run_id(12);
    registry.start(finished, "session-old").expect("start");
    assert!(registry.finish(finished, answered_result("session-old")));
    let active_one = run_id(13);
    let active_two = run_id(14);
    registry.start(active_one, "session-a").expect("start a");
    registry.start(active_two, "session-b").expect("start b");

    assert_eq!(registry.len(), 2);
    let error = registry.read(finished, 0).expect_err("evicted");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);
    assert!(!registry.read(active_one, 0).expect("active a").done);
    assert!(!registry.read(active_two, 0).expect("active b").done);
    registry.close();
}

#[test]
fn over_limit_active_run_is_evicted_and_stops() {
    let config = AgentRunRegistryConfig {
        max_runs: 2,
        ..AgentRunRegistryConfig::default()
    };
    let (registry, _clock) = registry_with(config);
    let first = run_id(15);
    let second = run_id(16);
    let third = run_id(17);
    registry.start(first, "session-a").expect("start a");
    registry.start(second, "session-b").expect("start b");
    registry.start(third, "session-c").expect("start c");

    assert_eq!(registry.len(), 2);
    let error = registry.read(first, 0).expect_err("evicted");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);
    // An evicted worker sees "cancel requested" on its next poll.
    assert!(registry.cancel_requested(first));
    assert!(!registry.read(third, 0).expect("newest").done);
    registry.close();
}

// ----------------------------------------------------------------------
// cancellation
// ----------------------------------------------------------------------

#[test]
fn cancel_before_and_after_completion() {
    let registry = default_registry();
    let id = run_id(18);
    registry.start(id, "session-1").expect("start");
    assert!(!registry.cancel_requested(id));
    assert_eq!(
        registry.cancel(id).expect("cancel"),
        AgentCancelResult { cancelled: true }
    );
    // Repeated cancellation while active still reports true.
    assert_eq!(
        registry.cancel(id).expect("cancel again"),
        AgentCancelResult { cancelled: true }
    );
    assert!(registry.cancel_requested(id));
    registry.append_events(id, &[text("partial answer")]);
    assert!(registry.finish(id, cancelled_result("session-1", "partial answer")));

    assert_eq!(
        registry.cancel(id).expect("cancel finished"),
        AgentCancelResult { cancelled: false }
    );
    let page = registry.read(id, 0).expect("read");
    assert!(page.done);
    assert_eq!(page.events, vec![text("partial answer")]);
    assert_eq!(
        page.result.map(|result| (result.status, result.answer)),
        Some((RunStatus::Cancelled, Some("partial answer".to_owned())))
    );
    registry.close();
}

// ----------------------------------------------------------------------
// bounds and normalisation
// ----------------------------------------------------------------------

#[test]
fn event_and_text_caps_bound_a_runaway_stream() {
    let config = AgentRunRegistryConfig {
        max_events: 3,
        max_text_chars: 5,
        ..AgentRunRegistryConfig::default()
    };
    let (registry, _clock) = registry_with(config);
    let id = run_id(19);
    registry.start(id, "session-1").expect("start");

    let appended = registry.append_events(id, &[text("abc"), text("def"), text("ghi")]);
    assert_eq!(appended, 2);
    assert_eq!(registry.append_events(id, &[tool_start("info_search")]), 1);
    assert_eq!(registry.append_events(id, &[text("more")]), 0);
    let page = registry.read(id, 0).expect("read");
    assert_eq!(page.cursor, 3);
    assert_eq!(
        page.events,
        vec![text("abc"), text("de"), tool_start("info_search")]
    );
    registry.close();
}

#[test]
fn invalid_events_are_dropped_or_normalised() {
    use inflow_agent::EventType;

    let registry = default_registry();
    let id = run_id(20);
    registry.start(id, "session-1").expect("start");
    let raw = vec![
        AgentEvent {
            event_type: EventType::Text,
            text: None,
            phase: None,
            name: None,
            ok: None,
            presentation: None,
        },
        text(""),
        AgentEvent {
            event_type: EventType::Tool,
            text: Some("ignored".to_owned()),
            phase: None,
            name: Some("info_search".to_owned()),
            ok: None,
            presentation: None,
        },
        AgentEvent::tool(ToolPhase::Start, "   ", None),
        AgentEvent::tool(ToolPhase::End, "info_search", None),
        AgentEvent::tool(ToolPhase::End, " info_ask ", Some(true)),
        AgentEvent {
            event_type: EventType::Text,
            text: Some("hi".to_owned()),
            phase: Some(ToolPhase::Start),
            name: Some("ignored".to_owned()),
            ok: Some(true),
            presentation: None,
        },
        AgentEvent::presentation(serde_json::json!({ "schemaVersion": 1, "blocks": [] })),
    ];
    assert_eq!(registry.append_events(id, &raw), 4);
    let page = registry.read(id, 0).expect("read");
    assert_eq!(
        page.events,
        vec![
            AgentEvent {
                event_type: EventType::Tool,
                text: None,
                phase: Some(ToolPhase::End),
                name: Some("info_search".to_owned()),
                ok: Some(false),
                presentation: None,
            },
            AgentEvent {
                event_type: EventType::Tool,
                text: None,
                phase: Some(ToolPhase::End),
                name: Some("info_ask".to_owned()),
                ok: Some(true),
                presentation: None,
            },
            text("hi"),
            AgentEvent::presentation(serde_json::json!({ "schemaVersion": 1, "blocks": [] })),
        ]
    );
    registry.close();
}

#[test]
fn oversized_result_drops_messages_but_keeps_contract_fields() {
    let config = AgentRunRegistryConfig {
        max_result_bytes: 512,
        ..AgentRunRegistryConfig::default()
    };
    let (registry, _clock) = registry_with(config);
    let id = run_id(21);
    registry.start(id, "session-1").expect("start");
    let mut result = answered_result("session-1");
    result.messages.push(message(&"x".repeat(5_000)));
    assert!(registry.finish(id, result));

    let page = registry.read(id, 0).expect("read");
    let stored = page.result.expect("result");
    assert!(stored.messages.is_empty());
    assert_eq!(stored.status, RunStatus::Answered);
    assert_eq!(stored.answer.as_deref(), Some("done"));
    assert_eq!(stored.session_id, "session-1");
    // The stored copy is independent of the caller's object.
    let mut mutated = stored;
    mutated.answer = Some("mutated".to_owned());
    assert_eq!(
        registry
            .read(id, 0)
            .expect("read")
            .result
            .and_then(|result| result.answer),
        Some("done".to_owned())
    );
    registry.close();
}

#[test]
fn oversized_non_message_result_falls_back_to_stable_status() {
    let config = AgentRunRegistryConfig {
        max_result_bytes: 512,
        ..AgentRunRegistryConfig::default()
    };
    let (registry, _clock) = registry_with(config);
    let id = run_id(22);
    registry.start(id, "session-1").expect("start");
    let mut result = answered_result("session-1");
    result.answer = Some("y".repeat(5_000));
    assert!(registry.finish(id, result));

    let stored = registry.read(id, 0).expect("read").result.expect("result");
    assert_eq!(stored.status, RunStatus::LlmUnavailable);
    assert!(stored.answer.is_none());
    assert_eq!(stored.steps, 0);
    assert!(stored.tool_trace.is_empty());
    assert!(stored.messages.is_empty());
    assert_eq!(stored.session_id, "session-1");
    registry.close();
}

// ----------------------------------------------------------------------
// concurrency and shutdown
// ----------------------------------------------------------------------

#[test]
fn concurrent_append_and_read_never_duplicate() {
    const TOTAL: usize = 400;
    let registry = Arc::new(default_registry());
    let id = run_id(23);
    registry
        .start(id, "session-concurrent")
        .expect("start session");

    let writer = {
        let registry = Arc::clone(&registry);
        thread::spawn(move || {
            for index in 0..TOTAL {
                let event = text(&format!("t{index},"));
                assert_eq!(registry.append_events(id, &[event]), 1);
            }
            assert!(registry.finish(id, answered_result("session-concurrent")));
        })
    };
    let expected_length: usize = (0..TOTAL).map(|index| format!("t{index},").len()).sum();
    let reader = {
        let registry = Arc::clone(&registry);
        thread::spawn(move || {
            let mut cursor = 0_u64;
            let mut seen = String::new();
            while seen.len() < expected_length {
                let page = registry.read(id, cursor).expect("concurrent read");
                assert!(page.cursor >= cursor);
                cursor = page.cursor;
                for event in page.events {
                    seen.push_str(event.text.as_deref().expect("text event"));
                }
                if seen.len() < expected_length {
                    thread::yield_now();
                }
            }
            seen
        })
    };
    writer.join().expect("writer");
    let seen = reader.join().expect("reader");
    let expected: String = (0..TOTAL).map(|index| format!("t{index},")).collect();
    assert_eq!(seen, expected);

    let page = registry.read(id, 0).expect("final read");
    assert!(page.done);
    assert_eq!(page.cursor, TOTAL as u64);
    let joined: String = page
        .events
        .iter()
        .filter_map(|event| event.text.as_deref())
        .collect();
    assert_eq!(joined, expected);
    registry.close();
}

#[test]
fn close_cancels_workers_and_late_records_are_noops() {
    let registry = Arc::new(default_registry());
    let id = run_id(24);
    let stopped = Arc::new(AtomicBool::new(false));
    let late = Arc::new(AtomicU64::new(0));
    let worker_registry = Arc::clone(&registry);
    let worker_stopped = Arc::clone(&stopped);
    let worker_late = Arc::clone(&late);
    registry
        .start_worker(id, "session-close", move |started| {
            while !worker_registry.cancel_requested(started) {
                thread::yield_now();
            }
            let appended = worker_registry.append_events(started, &[text("late")]);
            let stored = worker_registry.finish(started, answered_result("session-close"));
            let flags = (u64::try_from(appended).expect("appended count") << 1) | u64::from(stored);
            worker_late.store(flags, Ordering::SeqCst);
            worker_stopped.store(true, Ordering::SeqCst);
        })
        .expect("start worker");

    registry.close_with_timeout(Duration::from_secs(2));
    assert!(stopped.load(Ordering::SeqCst));
    assert_eq!(late.load(Ordering::SeqCst), 0);
    assert_eq!(registry.len(), 0);
    let error = registry.read(id, 0).expect_err("closed");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);
    assert_eq!(registry.append_events(id, &[text("later")]), 0);
    assert!(!registry.finish(id, answered_result("session-close")));
    assert!(registry.cancel_requested(id));
    assert!(registry.is_closed());
    let error = registry
        .start(run_id(240), "after-close")
        .expect_err("closed registry must reject new runs");
    assert_eq!(error.code(), ErrorCode::ServiceClosed);
    assert_eq!(registry.len(), 0);
    registry.close();
}

#[test]
fn attached_thread_is_cancelled_and_joined_on_close() {
    let registry = Arc::new(default_registry());
    let id = run_id(25);
    registry.start(id, "session-attached").expect("start");
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_registry = Arc::clone(&registry);
    let worker_stopped = Arc::clone(&stopped);
    let handle = thread::Builder::new()
        .name("attached-agent-worker".to_owned())
        .spawn(move || {
            while !worker_registry.cancel_requested(id) {
                thread::yield_now();
            }
            worker_stopped.store(true, Ordering::SeqCst);
        })
        .expect("spawn attached worker");
    registry.attach_thread(id, handle).expect("attach");

    registry.close_with_timeout(Duration::from_secs(2));
    assert!(stopped.load(Ordering::SeqCst));
    assert_eq!(registry.len(), 0);
}

#[test]
fn attach_thread_rejects_unknown_and_duplicate_attachments() {
    let registry = default_registry();
    let missing = run_id(26);
    let handle = thread::spawn(|| {});
    handle.join().expect("dummy thread");
    let handle = thread::spawn(|| {});
    let error = registry
        .attach_thread(missing, handle)
        .expect_err("unknown attach");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);

    let id = run_id(27);
    registry.start(id, "session-1").expect("start");
    registry
        .attach_thread(id, thread::spawn(|| {}))
        .expect("attach");
    let error = registry
        .attach_thread(id, thread::spawn(|| {}))
        .expect_err("duplicate attach");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    registry.close();
}

#[test]
fn wait_done_observes_completion_from_another_thread() {
    let registry = Arc::new(default_registry());
    let id = run_id(28);
    let (release, wait_release) = mpsc::channel::<()>();
    let worker_registry = Arc::clone(&registry);
    registry
        .start_worker(id, "session-1", move |started| {
            let _ = wait_release.recv();
            assert!(worker_registry.finish(started, answered_result("session-1")));
        })
        .expect("start worker");
    let waiter = {
        let registry = Arc::clone(&registry);
        thread::spawn(move || registry.wait_done(id, Duration::from_secs(5)))
    };
    release.send(()).expect("release worker");
    let result = waiter
        .join()
        .expect("waiter")
        .expect("wait")
        .expect("finished");
    assert_eq!(result.status, RunStatus::Answered);
    registry.close();
}

#[test]
fn wait_done_times_out_for_an_active_run() {
    let registry = default_registry();
    let id = run_id(29);
    registry.start(id, "session-1").expect("start");
    assert_eq!(
        registry
            .wait_done(id, Duration::ZERO)
            .expect("wait")
            .map(|result| result.status),
        None
    );
    registry.close();
}

#[test]
fn registry_config_is_validated() {
    let config = AgentRunRegistryConfig {
        max_runs: 0,
        ..AgentRunRegistryConfig::default()
    };
    let error = AgentRunRegistry::with_config(config).expect_err("zero runs");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("max_runs")
    );

    let config = AgentRunRegistryConfig {
        max_events: 0,
        ..AgentRunRegistryConfig::default()
    };
    let error = AgentRunRegistry::with_config(config).expect_err("zero events");
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("max_events")
    );
}

#[test]
fn recorded_tool_trace_arguments_are_preserved_in_the_result() {
    let registry = default_registry();
    let id = run_id(30);
    registry.start(id, "session-1").expect("start");
    let mut arguments = inflow_domain::models::JsonMap::new();
    arguments.insert("query".to_owned(), Value::String("budget".to_owned()));
    let mut result = answered_result("session-1");
    result.tool_trace.push(ToolCallRecord {
        name: "info_search".to_owned(),
        ok: true,
        error_code: None,
        confirmed: false,
        arguments,
        risk: inflow_agent::Risk::Read,
    });
    assert!(registry.finish(id, result.clone()));
    assert_eq!(registry.read(id, 0).expect("read").result, Some(result));
    registry.close();
}
