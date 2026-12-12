//! T5.1 "clear behaviour history": the irreversible control that must exist
//! before behaviour collection becomes the default.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`]
//! and drives the public [`MemoryService`]: the one-time `memory_scope` token,
//! the event + derived-demand deletion, the preservation of user-authored
//! entries, the snapshot/cursor/checkpoint invalidation, the redacted audit row
//! and the fact that no suppression blocks a later re-derivation.

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError};
use inflow_memory::{
    subject_filter, EventRequest, MemoryFindQuery, MemoryRebuildRequest, MemoryService,
    MemoryUpsertRequest,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    now() + TimeDelta::seconds(seconds)
}

struct Harness {
    _dir: TempDataDir,
    db: Arc<Db>,
    service: MemoryService,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open a fresh database"));
        let service = MemoryService::new(Arc::clone(&db), dir.path())
            .expect("build the memory service")
            .with_clock(Arc::new(now));
        Self {
            _dir: dir,
            db,
            service,
        }
    }

    /// The same database with a later fixed clock (token expiry tests).
    fn service_at(&self, instant: DateTime<Utc>) -> MemoryService {
        MemoryService::new(Arc::clone(&self.db), self._dir.path())
            .expect("build the memory service")
            .with_clock(Arc::new(move || instant))
    }

    fn read<T>(&self, body: impl FnOnce(&rusqlite::Connection) -> Result<T, IwError>) -> T {
        self.db.read(body).expect("read transaction")
    }

    fn count(&self, table: &str) -> i64 {
        self.read(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    fn count_where(&self, table: &str, column: &str, value: &str) -> i64 {
        self.read(|conn| {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
                [value],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    /// `(kind, status, is_derived)` for one still-existing entry.
    fn entry_state(&self, entry_id: &str) -> Option<(String, String, bool)> {
        self.read(|conn| {
            conn.query_row(
                "SELECT kind, status, is_derived FROM memory_entries WHERE id = ?1",
                [entry_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    fn enable_collection(&self) {
        self.service
            .update_settings(
                &json!({
                    "demand_collection_enabled": true,
                    "high_frequency": {
                        "min_count": 1,
                        "min_active_days": 1,
                        "min_distinct_sessions": 1,
                    },
                }),
                "user",
            )
            .expect("enable collection with reachable thresholds");
    }

    fn record(&self, action_id: &str) {
        let mut request = EventRequest::new(action_id, "search");
        request.filters = vec![subject_filter("tag", "work")];
        request.session_id = Some(format!("session-{action_id}"));
        // Inside the right-open 7/30/90-day windows ending at `now`.
        request.occurred_at = Some(now() - TimeDelta::hours(1));
        self.service
            .record_event(&request)
            .expect("record one behaviour event")
            .expect("collection is enabled, so the event is written");
    }

    fn rebuild(&self) {
        self.service
            .rebuild(&MemoryRebuildRequest {
                mode: "bootstrap".to_owned(),
                ..MemoryRebuildRequest::default()
            })
            .expect("rebuild the demand projection");
    }

    fn create(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        intent: Option<&str>,
        subject: Vec<JsonMap>,
    ) -> Value {
        self.service
            .upsert(&MemoryUpsertRequest {
                kind: kind.to_owned(),
                title: title.to_owned(),
                content: content.to_owned(),
                intent: intent.map(str::to_owned),
                subject: Some(subject),
                ..MemoryUpsertRequest::default()
            })
            .expect("create a user-authored entry")
    }

    fn note(&self, title: &str) -> Value {
        self.create("note", title, &format!("{title} body"), None, Vec::new())
    }

    fn token(&self) -> String {
        let issued = self
            .service
            .request_confirmation("memory_clear_behavior_history", None, None, "local")
            .expect("issue a clear token");
        issued["confirmation_token"]
            .as_str()
            .expect("token")
            .to_owned()
    }

    fn clear(&self, token: &str) -> Result<Value, IwError> {
        self.service.clear_behavior_history(token)
    }

    fn demands(&self) -> Value {
        self.service
            .demands(&[7, 30, 90], 50, "local", None)
            .expect("list the demand projection")
    }

    fn demand_ids(&self) -> Vec<String> {
        self.demands()["demands"]
            .as_array()
            .expect("demands")
            .iter()
            .filter_map(|item| item["entry_id"].as_str().map(str::to_owned))
            .collect()
    }

    fn derive_one_demand(&self) {
        self.record("action-one");
        self.rebuild();
        assert_eq!(self.count("memory_events"), 1);
        let demands = self.demands();
        assert_eq!(demands["count"], 1, "the fixture must derive one demand");
        assert_eq!(demands["demands"][0]["is_derived"], true);
    }
}

// ---------------------------------------------------------------------------
// Token gating
// ---------------------------------------------------------------------------

#[test]
fn clear_rejects_missing_unknown_expired_and_replayed_tokens() {
    let harness = Harness::new();
    harness.enable_collection();
    harness.derive_one_demand();
    let derived_id = harness.demand_ids()[0].clone();
    let user_note = harness.note("User note");
    let user_note_id = user_note["entry_id"].as_str().expect("note id").to_owned();

    // No token: a field-scoped validation error, never a deletion.
    let missing = harness.clear("").expect_err("empty token");
    assert_eq!(missing.code(), ErrorCode::ValidationError);
    assert_eq!(missing.details()["field"], "confirmation_token");

    // Wrong token: the existing confirmation error, nothing deleted.
    let wrong_token = "f".repeat(64);
    let unknown = harness.clear(&wrong_token).expect_err("unknown token");
    assert_eq!(unknown.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(unknown.details()["reason"], "unknown_token");
    let rendered = serde_json::to_string(&unknown).expect("error json");
    assert!(!rendered.contains(&wrong_token), "the token must not echo");
    assert_eq!(harness.count("memory_events"), 1);
    assert!(harness.entry_state(&derived_id).is_some());
    assert!(harness.entry_state(&user_note_id).is_some());

    // Expired token: issued now, presented past its lifetime.
    let expired = harness.token();
    let later = harness.service_at(at(301));
    let error = later
        .clear_behavior_history(&expired)
        .expect_err("expired token");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(error.details()["reason"], "expired");
    assert_eq!(harness.count("memory_events"), 1);
    assert!(harness.entry_state(&derived_id).is_some());

    // Consumed token: the first clear succeeds, a replay fails without
    // touching whatever history exists at that moment.
    let token = harness.token();
    let cleared = harness.clear(&token).expect("clear with a valid token");
    assert_eq!(cleared["cleared"]["events"], 1);
    assert_eq!(cleared["cleared"]["derived_demands"], 1);
    harness.record("action-after-clear");
    assert_eq!(harness.count("memory_events"), 1);
    let replay = harness.clear(&token).expect_err("replayed token");
    assert_eq!(replay.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(replay.details()["reason"], "consumed");
    assert_eq!(harness.count("memory_events"), 1);
    assert_eq!(
        harness.demand_ids(),
        Vec::<String>::new(),
        "a replay must not delete anything (the projection was not rebuilt yet)"
    );
}

// ---------------------------------------------------------------------------
// Successful clear
// ---------------------------------------------------------------------------

#[test]
fn clear_deletes_events_and_derived_demands_but_keeps_user_entries() {
    let harness = Harness::new();
    harness.enable_collection();
    harness.derive_one_demand();
    let derived_id = harness.demand_ids()[0].clone();
    let derived_revisions = harness.count_where("memory_entry_revisions", "entry_id", &derived_id);
    assert!(derived_revisions >= 1);

    // User-authored entries of every kind, including a non-derived demand with
    // a different identity than the derived one.
    let note = harness.note("Handwritten note");
    let preference = harness.create(
        "preference",
        "Short answers",
        "Prefer bullet points",
        Some("summarize"),
        Vec::new(),
    );
    let demand = harness.create(
        "demand",
        "Personal weekly review",
        "I review my personal notes every week",
        Some("retrieve"),
        vec![subject_filter("tag", "personal")],
    );
    let note_id = note["entry_id"].as_str().expect("note id").to_owned();
    let preference_id = preference["entry_id"]
        .as_str()
        .expect("preference id")
        .to_owned();
    let demand_id = demand["entry_id"].as_str().expect("demand id").to_owned();

    let token = harness.token();
    let cleared = harness.clear(&token).expect("clear the behaviour history");
    assert_eq!(cleared["cleared"]["events"], 1);
    assert_eq!(cleared["cleared"]["derived_demands"], 1);
    assert_eq!(cleared["kept_entries"], 3);
    let occurred_at = cleared["occurred_at"].as_str().expect("occurred_at");
    DateTime::parse_from_rfc3339(occurred_at).expect("occurred_at is RFC3339");

    // Events and the derived demand (with its cascaded rows) are gone.
    assert_eq!(harness.count("memory_events"), 0);
    assert_eq!(harness.count("memory_demands"), 0);
    assert!(harness.entry_state(&derived_id).is_none());
    assert_eq!(
        harness.count_where("memory_entry_revisions", "entry_id", &derived_id),
        0
    );
    assert_eq!(
        harness.count_where("memory_evidence", "entry_id", &derived_id),
        0
    );
    // No suppression was written: a later event may derive a fresh demand.
    assert_eq!(harness.count("memory_suppressions"), 0);

    // User-authored entries survive untouched.
    for (entry_id, kind) in [
        (&note_id, "note"),
        (&preference_id, "preference"),
        (&demand_id, "demand"),
    ] {
        let (stored_kind, _, is_derived) = harness.entry_state(entry_id).expect("user entry kept");
        assert_eq!(stored_kind, kind);
        assert!(!is_derived);
    }

    // The audit row exists and carries counts only.
    let audit = harness
        .service
        .audit(50, Some("clear_behavior_history"))
        .expect("read the audit row");
    assert_eq!(audit["count"], 1);
    let details = audit["entries"][0]["details"]
        .as_object()
        .expect("audit details");
    assert_eq!(details["events"], json!(1));
    assert_eq!(details["derived_demands"], json!(1));
    assert_eq!(details["kept_entries"], json!(3));
    assert!(
        details.values().all(Value::is_number),
        "audit details must be counts only: {details:?}"
    );
    let rendered = serde_json::to_string(&audit).expect("audit json");
    for marker in [
        "Handwritten note",
        "Short answers",
        "Personal weekly review",
    ] {
        assert!(
            !rendered.contains(marker),
            "audit must not contain entry content: {marker}"
        );
    }
}

// ---------------------------------------------------------------------------
// Invalidated snapshots, cursors and aggregates
// ---------------------------------------------------------------------------

#[test]
fn clear_invalidates_snapshots_and_cursors_and_drops_stale_aggregates() {
    let harness = Harness::new();
    harness.enable_collection();
    let hidden = "STALE-AGGREGATE-MARKER";
    // A user-written demand is refreshed by the rebuild, which persists its
    // rolling window counters from the event history.
    let demand = harness.create(
        "demand",
        hidden,
        "I keep opening my work notes",
        Some("retrieve"),
        vec![subject_filter("tag", "work")],
    );
    let demand_id = demand["entry_id"].as_str().expect("demand id").to_owned();
    harness.record("action-one");
    harness.rebuild();
    assert_eq!(
        harness.count_where("memory_demands", "entry_id", &demand_id),
        3,
        "the fixture must persist the 7/30/90-day rows"
    );

    // A published overview snapshot exists before the clear.
    let ready = harness
        .service
        .overview("snapshot", "local", None)
        .expect("overview before clear");
    assert_eq!(ready["state"], "ready");
    assert_eq!(harness.count_where("memory_snapshots", "state", "ready"), 1);

    // Two notes and a paged find leave a live cursor behind.
    harness.note("Alpha first");
    harness.note("Alpha second");
    let page = harness
        .service
        .find(&MemoryFindQuery {
            query: Some("Alpha".to_owned()),
            limit: 1,
            ..MemoryFindQuery::default()
        })
        .expect("first find page");
    let cursor = page["cursor"].as_str().expect("cursor").to_owned();
    assert_eq!(harness.count("memory_cursors"), 1);

    let token = harness.token();
    let cleared = harness.clear(&token).expect("clear the behaviour history");
    assert_eq!(cleared["cleared"]["derived_demands"], 0);
    assert_eq!(cleared["kept_entries"], 3);
    let rendered = serde_json::to_string(&cleared).expect("clear json");
    assert!(
        !rendered.contains(hidden),
        "the clear result must contain counts only"
    );

    // Snapshots are stale: the snapshot read is an explicit bootstrap marker,
    // never the old aggregate payload.
    assert_eq!(harness.count_where("memory_snapshots", "state", "ready"), 0);
    let after = harness
        .service
        .overview("snapshot", "local", None)
        .expect("overview after clear");
    assert_eq!(after["state"], "bootstrap");
    assert_eq!(after["demands"], Value::Null);

    // The kept user demand reads empty history (zero counters), not the old
    // projection; the entry itself survives.
    let demands = harness.demands();
    assert_eq!(demands["count"], 1);
    let item = &demands["demands"][0];
    assert_eq!(item["entry_id"], demand_id.as_str());
    assert_eq!(item["is_derived"], false);
    for window in item["windows"].as_array().expect("windows") {
        assert_eq!(window["qualified_count"], 0);
        assert_eq!(window["raw_event_count"], 0);
        assert_eq!(window["retained_window_last"], Value::Null);
    }

    // Every paging cursor is invalidated.
    assert_eq!(harness.count("memory_cursors"), 0);
    let stale = harness
        .service
        .find(&MemoryFindQuery {
            query: Some("Alpha".to_owned()),
            limit: 1,
            cursor: Some(cursor),
            ..MemoryFindQuery::default()
        })
        .expect_err("the cursor was invalidated");
    assert_eq!(stale.code(), ErrorCode::MemoryCursorExpired);

    // The demand checkpoint no longer lags behind the outbox head.
    let status = harness.service.status().expect("status");
    assert_eq!(
        status["outbox"]["checkpoints"]["demands"],
        status["outbox"]["head_sequence"]
    );
}

// ---------------------------------------------------------------------------
// Re-derivation after a clear
// ---------------------------------------------------------------------------

#[test]
fn cleared_history_can_derive_a_new_demand() {
    let harness = Harness::new();
    harness.enable_collection();
    harness.derive_one_demand();
    let first = harness.demand_ids()[0].clone();
    let token = harness.token();
    harness.clear(&token).expect("clear the behaviour history");
    assert!(harness.entry_state(&first).is_none());

    // New behaviour derives a brand-new demand: clearing never suppresses the
    // identity the way `forget` does.
    harness.record("action-two");
    harness.rebuild();
    let demands = harness.demands();
    assert_eq!(demands["count"], 1);
    let entry_id = demands["demands"][0]["entry_id"]
        .as_str()
        .expect("derived entry id");
    assert_ne!(entry_id, first.as_str());
    assert_eq!(demands["demands"][0]["is_derived"], true);
    assert_eq!(demands["demands"][0]["status"], "active");
    assert_eq!(harness.count("memory_suppressions"), 0);
}

// ---------------------------------------------------------------------------
// Observation watermark
// ---------------------------------------------------------------------------

#[test]
fn clear_drops_the_observation_watermark_until_new_behaviour_is_recorded() {
    let harness = Harness::new();
    harness.enable_collection();
    harness.derive_one_demand();
    let watermark = |harness: &Harness| -> Option<String> {
        harness.read(|conn| {
            conn.query_row(
                "SELECT value FROM app_metadata WHERE key = 'memory_observation_started_at'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| IwError::storage(error.to_string()))
        })
    };
    assert!(
        watermark(&harness).is_some(),
        "recording behaviour marks the observation start"
    );

    let token = harness.token();
    harness.clear(&token).expect("clear the behaviour history");
    assert!(
        watermark(&harness).is_none(),
        "after a clear the erased period must not be reported as observed"
    );

    harness.record("action-after-clear");
    assert!(
        watermark(&harness).is_some(),
        "the next recorded event starts a fresh observation window"
    );
}

// ---------------------------------------------------------------------------
// Empty history
// ---------------------------------------------------------------------------

#[test]
fn clear_on_an_empty_history_returns_zeros_and_still_consumes_the_token() {
    let harness = Harness::new();
    let token = harness.token();
    let cleared = harness.clear(&token).expect("clear an empty history");
    assert_eq!(
        cleared["cleared"],
        json!({"events": 0, "derived_demands": 0})
    );
    assert_eq!(cleared["kept_entries"], 0);
    DateTime::parse_from_rfc3339(cleared["occurred_at"].as_str().expect("occurred_at"))
        .expect("occurred_at is RFC3339");
    let audit = harness
        .service
        .audit(10, Some("clear_behavior_history"))
        .expect("audit");
    assert_eq!(audit["count"], 1);
    // The token was consumed even though nothing was deleted.
    let replay = harness.clear(&token).expect_err("consumed token");
    assert_eq!(replay.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(replay.details()["reason"], "consumed");
}
