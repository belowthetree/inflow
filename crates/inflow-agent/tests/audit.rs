//! Behavioural tests for `AgentAuditStore` against a real `agent_audit` table.
//!
//! Every test opens a fresh database under [`inflow_testkit::TempDataDir`] and uses
//! the real schema; nothing about the storage path is faked. Covered contract
//! points (review-round-14 §2.2 / T1): one row per invocation attempt
//! (ok/error/denied/needs_confirmation), scope/risk/confirmed/error-code
//! columns, argument summaries with secret masking and whitelists, error
//! details sanitisation, session filtering, limit clamping and stable ordering,
//! JSON-safe decoding of corrupt columns, survival across a reopen, and the
//! best-effort write semantics that never change a tool outcome.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::Duration;
use inflow_agent::{
    AgentAuditStore, AgentPolicy, AuditEntry, AuditOutcome, Risk, ToolContext, ToolRegistry,
    ToolSpec,
};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

// ----------------------------------------------------------------------
// fixture and helpers
// ----------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    db: Arc<Db>,
    store: AgentAuditStore,
}

fn fixture() -> Fixture {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    let store = AgentAuditStore::new(Arc::clone(&db));
    Fixture {
        _dir: dir,
        db,
        store,
    }
}

fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(mapping) => mapping,
        _other => panic!("expected a JSON object"),
    }
}

fn context(session_id: &str) -> ToolContext {
    ToolContext::new(session_id).expect("valid context")
}

fn spec(name: &str, risk: Risk, scopes: &[&str], parameters: Value) -> ToolSpec {
    ToolSpec::new(
        name,
        format!("the {name} tool"),
        risk,
        scopes.iter().copied(),
        object(parameters),
    )
    .expect("valid tool spec")
}

fn search_spec() -> ToolSpec {
    spec(
        "search",
        Risk::Read,
        &["info:read"],
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "limit": {"type": "integer"},
                "offset": {"type": "integer"},
                "ref": {"type": "string"},
                "api_key": {"type": "string"},
            },
        }),
    )
}

fn base_entry(arguments: &JsonMap) -> AuditEntry<'_> {
    AuditEntry::new(
        "session-1",
        "search",
        "read",
        &[],
        arguments,
        AuditOutcome::Ok,
    )
}

// ----------------------------------------------------------------------
// store round trip
// ----------------------------------------------------------------------

#[test]
fn record_and_list_round_trip_decodes_json_columns() {
    let fixture = fixture();
    let start = inflow_domain::validate::utc_now();
    let scopes = vec!["b".to_owned(), "a".to_owned()];
    let first_arguments = object(json!({"query": "one", "api_key": "sk-live"}));
    let first = AuditEntry::new(
        "session-1",
        "first_tool",
        "read",
        &scopes,
        &first_arguments,
        AuditOutcome::Ok,
    );
    fixture
        .store
        .record_at(&first, start)
        .expect("record first row");

    let denied_arguments = object(json!({"query": "two"}));
    let second = AuditEntry::new(
        "session-1",
        "second_tool",
        "high_write",
        &[],
        &denied_arguments,
        AuditOutcome::Denied,
    )
    .with_error_code("write_not_allowed")
    .with_confirmed(true)
    .with_actor("cli");
    fixture
        .store
        .record_at(&second, start + Duration::seconds(1))
        .expect("record second row");

    let rows = fixture.store.list(None, 50).expect("list rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].tool, "second_tool");
    assert_eq!(rows[0].risk, "high_write");
    assert_eq!(rows[0].outcome, AuditOutcome::Denied);
    assert_eq!(rows[0].error_code.as_deref(), Some("write_not_allowed"));
    assert!(rows[0].confirmed);
    assert_eq!(rows[0].actor, "cli");
    assert_eq!(rows[0].created_at, start + Duration::seconds(1));
    assert_eq!(rows[0].id.len(), 36);

    assert_eq!(rows[1].tool, "first_tool");
    assert_eq!(rows[1].scopes, vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(rows[1].arguments["query"], "one");
    assert!(rows[1].error_code.is_none());
    assert!(!rows[1].confirmed);

    let payload = rows[0].to_json();
    assert_eq!(payload["outcome"], "denied");
    assert_eq!(payload["error_code"], "write_not_allowed");
    assert!(payload["created_at"]
        .as_str()
        .is_some_and(|text| text.ends_with("+00:00")));
    serde_json::to_string(&payload).expect("audit record is JSON-safe");
}

#[test]
fn list_filters_by_session_and_clamps_the_page_limit() {
    let fixture = fixture();
    let start = inflow_domain::validate::utc_now();
    let arguments = object(json!({"query": "q"}));
    for (index, session) in ["session-1", "session-1", "session-1", "session-2"]
        .into_iter()
        .enumerate()
    {
        let tool = format!("tool_{index}");
        let entry = AuditEntry::new(session, &tool, "read", &[], &arguments, AuditOutcome::Ok);
        fixture
            .store
            .record_at(&entry, start + Duration::seconds(index as i64))
            .expect("record row");
    }

    let limited = fixture.store.list(Some("session-1"), 2).expect("list");
    assert_eq!(
        limited
            .iter()
            .map(|row| row.tool.as_str())
            .collect::<Vec<_>>(),
        vec!["tool_2", "tool_1"]
    );
    let trimmed = fixture.store.list(Some(" session-1 "), 2).expect("trimmed");
    assert_eq!(trimmed.len(), 2);
    assert_eq!(
        fixture.store.list(Some("session-2"), 10).expect("s2").len(),
        1
    );
    assert!(fixture
        .store
        .list(Some("missing"), 10)
        .expect("missing")
        .is_empty());
    assert_eq!(fixture.store.list(None, 500).expect("all").len(), 4);
    assert_eq!(
        fixture.store.list(None, 1_000).expect("clamped").len(),
        4,
        "limits above 200 are clamped, not rejected"
    );

    let error = fixture.store.list(None, 0).expect_err("reject limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let error = fixture
        .store
        .list(Some("  "), 10)
        .expect_err("reject blank session");
    assert_eq!(error.code(), ErrorCode::ValidationError);
}

#[test]
fn list_orders_newest_first_with_a_rowid_tiebreak() {
    let fixture = fixture();
    let now = inflow_domain::validate::utc_now();
    let arguments = object(json!({"query": "q"}));
    let first = AuditEntry::new(
        "session-1",
        "first_tool",
        "read",
        &[],
        &arguments,
        AuditOutcome::Ok,
    );
    let second = AuditEntry::new(
        "session-1",
        "second_tool",
        "read",
        &[],
        &arguments,
        AuditOutcome::Ok,
    );
    fixture.store.record_at(&first, now).expect("first");
    fixture.store.record_at(&second, now).expect("second");

    let rows = fixture.store.list(Some("session-1"), 10).expect("list");
    assert_eq!(rows[0].tool, "second_tool");
    assert_eq!(rows[1].tool, "first_tool");
}

#[test]
fn record_validates_caller_input() {
    let fixture = fixture();
    let arguments = object(json!({"query": "q"}));
    let long_tool = "t".repeat(201);
    let long_risk = "r".repeat(33);
    let long_scope = vec!["s".repeat(201)];
    let long_code = "c".repeat(201);
    let mut invalid: Vec<AuditEntry<'_>> = Vec::new();

    let mut entry = base_entry(&arguments);
    entry.session_id = "";
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.tool = "";
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.risk = " ";
    invalid.push(entry);

    let blank_scope = vec![" ".to_owned()];
    let mut entry = base_entry(&arguments);
    entry.scopes = &blank_scope;
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.tool = &long_tool;
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.risk = &long_risk;
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.scopes = &long_scope;
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.outcome = AuditOutcome::Error;
    entry.error_code = Some("");
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.outcome = AuditOutcome::Error;
    entry.error_code = Some(&long_code);
    invalid.push(entry);

    let mut entry = base_entry(&arguments);
    entry.actor = "";
    invalid.push(entry);

    for entry in &invalid {
        let error = fixture.store.record(entry).expect_err("reject row");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }
    assert!(fixture.store.list(None, 10).expect("list").is_empty());
}

// ----------------------------------------------------------------------
// storage edge cases
// ----------------------------------------------------------------------

#[test]
fn record_is_best_effort_when_the_table_is_gone() {
    let fixture = fixture();
    let db = Arc::clone(&fixture.db);
    db.write(|transaction| {
        transaction
            .execute_batch("DROP TABLE agent_audit")
            .map_err(|error| db.map_error("drop agent audit", &error))?;
        Ok(())
    })
    .expect("drop table");

    let arguments = object(json!({"query": "q"}));
    let entry = AuditEntry::new(
        "session-1",
        "search",
        "read",
        &[],
        &arguments,
        AuditOutcome::Ok,
    );
    fixture
        .store
        .record(&entry)
        .expect("audit write is best effort");
    let error = fixture
        .store
        .list(None, 10)
        .expect_err("list reports failure");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

#[test]
fn list_survives_corrupt_json_columns() {
    let fixture = fixture();
    let db = Arc::clone(&fixture.db);
    let created_at = ts_to_micros(inflow_domain::validate::utc_now());
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO agent_audit (\
                 id, session_id, tool, risk, scopes_json, arguments_json, outcome, \
                 error_code, confirmed, actor, created_at\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                (
                    "00000000-0000-0000-0000-000000000000",
                    "session-1",
                    "search",
                    "read",
                    "not-json",
                    "[]",
                    "ok",
                    None::<String>,
                    0_i64,
                    "agent",
                    created_at,
                ),
            )
            .map_err(|error| db.map_error("insert raw audit", &error))?;
        Ok(())
    })
    .expect("insert corrupt row");

    let rows = fixture.store.list(Some("session-1"), 10).expect("list");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].scopes.is_empty());
    assert!(rows[0].arguments.is_empty());
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);
    serde_json::to_string(&rows[0].to_json()).expect("json-safe fallback");
}

#[test]
fn audit_rows_survive_a_reopen() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let arguments = object(json!({"query": "persisted"}));
    let scopes = vec!["info:read".to_owned()];
    {
        let db = Arc::new(Db::open(&path).expect("open database"));
        let store = AgentAuditStore::new(Arc::clone(&db));
        let entry = AuditEntry::new(
            "session-1",
            "search",
            "read",
            &scopes,
            &arguments,
            AuditOutcome::Ok,
        );
        store.record(&entry).expect("record row");
    }

    let db = Arc::new(Db::open(&path).expect("reopen database"));
    let store = AgentAuditStore::new(db);
    let rows = store
        .list(Some("session-1"), 10)
        .expect("list after reopen");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].arguments["query"], "persisted");
}

// ----------------------------------------------------------------------
// registry integration
// ----------------------------------------------------------------------

fn policy_with_scopes(scopes: &[&str], allow_writes: bool) -> AgentPolicy {
    AgentPolicy {
        allowed_scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        allow_writes,
        ..AgentPolicy::default()
    }
}

#[test]
fn registry_audits_ok_denied_confirmation_and_missing_tool() {
    let fixture = fixture();
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"ok": true}))
        })
        .expect("register search");
    registry
        .register(
            spec(
                "remember",
                Risk::HighWrite,
                &["info:write"],
                json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register remember");
    let audit_context = context("audit-session");

    let ok = registry.invoke(
        "search",
        &object(json!({"query": "secret query", "api_key": "sk-live"})),
        &audit_context,
        &AgentPolicy::default(),
        None,
    );
    assert!(ok.ok);
    let scope_denied = registry.invoke(
        "search",
        &object(json!({"query": "q"})),
        &audit_context,
        &policy_with_scopes(&["other:scope"], false),
        None,
    );
    assert!(!scope_denied.ok);
    let confirmation = registry.invoke(
        "remember",
        &object(json!({"query": "q"})),
        &audit_context,
        &policy_with_scopes(&["info:write"], true),
        None,
    );
    assert!(!confirmation.ok);
    let missing = registry.invoke(
        "missing_tool",
        &object(json!({"query": "q"})),
        &audit_context,
        &AgentPolicy::default(),
        None,
    );
    assert!(!missing.ok);

    let rows = fixture
        .store
        .list(Some("audit-session"), 50)
        .expect("list audit rows");
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows.iter()
            .map(|row| row.outcome)
            .collect::<Vec<AuditOutcome>>(),
        vec![
            AuditOutcome::Denied,
            AuditOutcome::NeedsConfirmation,
            AuditOutcome::Denied,
            AuditOutcome::Ok,
        ]
    );
    assert_eq!(
        rows.iter()
            .map(|row| row.error_code.as_deref())
            .collect::<Vec<Option<&str>>>(),
        vec![
            Some("tool_not_found"),
            Some("confirmation_required"),
            Some("scope_not_allowed"),
            None,
        ]
    );
    assert_eq!(rows[0].tool, "missing_tool");
    assert_eq!(rows[0].risk, "unknown");
    assert!(rows[0].scopes.is_empty());
    assert_eq!(rows[1].tool, "remember");
    assert_eq!(rows[1].risk, "high_write");
    assert!(!rows[1].confirmed);
    assert_eq!(rows[2].risk, "read");
    assert_eq!(rows[3].scopes, vec!["info:read".to_owned()]);
    assert_eq!(rows[3].actor, "agent");
    // `redact_sensitive` is conservative: text containing a credential marker
    // is replaced whole rather than partially masked.
    assert_eq!(rows[3].arguments["query"], "<secret>");
    assert_eq!(rows[3].arguments["api_key"], "***");

    let serialized = rows
        .iter()
        .map(|row| row.to_json().to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(!serialized.contains("sk-live"));
    assert!(!serialized.contains("secret query"));
}

#[test]
fn audit_arguments_whitelist_limits_recorded_fields() {
    let fixture = fixture();
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    let mut whitelisted = search_spec();
    whitelisted.audit_arguments = Some(
        ["limit", "offset"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
    );
    let mut silent = spec(
        "memory_like",
        Risk::Read,
        &["memory:read"],
        json!({"type": "object", "properties": {"query": {"type": "string"}}}),
    );
    silent.audit_arguments = Some(std::collections::BTreeSet::new());
    registry
        .register(whitelisted, |_arguments, _context| Ok(json!({"ok": true})))
        .expect("register whitelisted");
    registry
        .register(silent, |_arguments, _context| Ok(json!({"ok": true})))
        .expect("register silent");
    let audit_context = context("whitelist-session");
    let policy = policy_with_scopes(&["info:read", "memory:read"], false);

    let whitelisted = registry.invoke(
        "search",
        &object(json!({
            "query": "private question text",
            "limit": 5,
            "offset": 0,
            "ref": "memory:ref:secret",
        })),
        &audit_context,
        &policy,
        None,
    );
    assert!(whitelisted.ok);
    let silent = registry.invoke(
        "memory_like",
        &object(json!({"query": "private memory query"})),
        &audit_context,
        &policy,
        None,
    );
    assert!(silent.ok);

    let rows = fixture
        .store
        .list(Some("whitelist-session"), 10)
        .expect("list");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].tool, "search");
    assert_eq!(rows[1].arguments, object(json!({"limit": 5, "offset": 0})));
    assert_eq!(rows[0].tool, "memory_like");
    assert!(rows[0].arguments.is_empty());
    let serialized = rows
        .iter()
        .map(|row| row.to_json().to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(!serialized.contains("private"));
    assert!(!serialized.contains("memory:ref:secret"));
}

#[test]
fn error_details_are_filtered_by_whitelist_and_redacted() {
    let fixture = fixture();
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    let mut whitelisted = search_spec();
    whitelisted.audit_error_details = Some(["status"].into_iter().map(ToOwned::to_owned).collect());
    let plain = spec(
        "plain_tool",
        Risk::Read,
        &["info:read"],
        json!({"type": "object", "properties": {"query": {"type": "string"}}}),
    );
    registry
        .register(whitelisted, |_arguments, _context| -> Result<Value> {
            Err(IwError::new(ErrorCode::ItemNotFound, "item missing")
                .with_detail("status", "busy")
                .with_detail("query", "private query")
                .with_detail("path", r"C:\private\scan.png")
                .with_detail("nested", json!({"key": "value"})))
        })
        .expect("register whitelisted");
    registry
        .register(plain, |_arguments, _context| -> Result<Value> {
            Err(
                IwError::new(ErrorCode::ItemNotFound, r"failure at C:\private\scan.png")
                    .with_detail("reason", r"C:\private\db.sqlite")
                    .with_detail("secret", "hunter2"),
            )
        })
        .expect("register plain");
    let policy = policy_with_scopes(&["info:read"], false);
    let audit_context = context("error-session");

    let whitelisted_outcome = registry.invoke(
        "search",
        &object(json!({"query": "q"})),
        &audit_context,
        &policy,
        None,
    );
    assert_eq!(
        whitelisted_outcome.output["error"]["details"],
        json!({"status": "busy"})
    );
    let plain_outcome = registry.invoke(
        "plain_tool",
        &object(json!({"query": "q"})),
        &audit_context,
        &policy,
        None,
    );
    assert_eq!(plain_outcome.output["error"]["message"], "<path>");
    assert_eq!(plain_outcome.output["error"]["details"]["reason"], "<path>");
    assert_eq!(plain_outcome.output["error"]["details"]["secret"], "***");
    let serialized = serde_json::to_string(&plain_outcome.output).expect("json");
    assert!(!serialized.contains("private"));
    assert!(!serialized.contains("hunter2"));

    let rows = fixture.store.list(Some("error-session"), 10).expect("list");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].error_code.as_deref(), Some("item_not_found"));
    assert_eq!(rows[0].outcome, AuditOutcome::Error);
}

#[test]
fn confirmed_attempts_record_the_flag() {
    let fixture = fixture();
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    registry
        .register(
            spec(
                "update",
                Risk::HighWrite,
                &["info:write"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register");
    let confirmed_context = ToolContext {
        session_id: "confirm-session".to_owned(),
        actor: "cli".to_owned(),
        confirmed_tools: ["update".to_owned()].into_iter().collect(),
        provider_is_remote: true,
        vision_enabled: true,
    };
    let policy = policy_with_scopes(&["info:write"], true);
    let outcome = registry.invoke("update", &JsonMap::new(), &confirmed_context, &policy, None);
    assert!(outcome.ok);

    let rows = fixture
        .store
        .list(Some("confirm-session"), 10)
        .expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);
    assert!(rows[0].confirmed);
    assert_eq!(rows[0].actor, "cli");
}

#[test]
fn per_invocation_audit_override_wins() {
    let registry_fixture = fixture();
    let override_fixture = fixture();
    let mut registry = ToolRegistry::with_audit(registry_fixture.store.clone());
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"ok": true}))
        })
        .expect("register");

    let outcome = registry.invoke(
        "search",
        &object(json!({"query": "q"})),
        &context("override-session"),
        &AgentPolicy::default(),
        Some(&override_fixture.store),
    );
    assert!(outcome.ok);
    assert!(registry_fixture
        .store
        .list(None, 10)
        .expect("registry audit")
        .is_empty());
    let rows = override_fixture
        .store
        .list(Some("override-session"), 10)
        .expect("override audit");
    assert_eq!(rows.len(), 1);
}

#[test]
fn audit_failure_never_changes_the_tool_outcome() {
    let fixture = fixture();
    let db = Arc::clone(&fixture.db);
    db.write(|transaction| {
        transaction
            .execute_batch("DROP TABLE agent_audit")
            .map_err(|error| db.map_error("drop agent audit", &error))?;
        Ok(())
    })
    .expect("drop table");

    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    let counter = Arc::clone(&calls);
    registry
        .register(search_spec(), move |_arguments, _context| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        })
        .expect("register success");
    registry
        .register(
            spec(
                "broken",
                Risk::Read,
                &["info:read"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| -> Result<Value> {
                Err(IwError::new(ErrorCode::ItemNotFound, "missing"))
            },
        )
        .expect("register broken");

    let success = registry.invoke(
        "search",
        &object(json!({"query": "q"})),
        &context("broken-audit"),
        &AgentPolicy::default(),
        None,
    );
    assert!(success.ok, "a broken audit sink must not fake a failure");
    let failure = registry.invoke(
        "broken",
        &JsonMap::new(),
        &context("broken-audit"),
        &AgentPolicy::default(),
        None,
    );
    assert!(!failure.ok, "a broken audit sink must not fake success");
    assert_eq!(
        inflow_agent::outcome_error_code(&failure),
        Some("item_not_found")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let rows = fixture
        .store
        .list(Some("broken-audit"), 10)
        .expect_err("table is gone");
    assert_eq!(rows.code(), ErrorCode::StorageError);
}

#[test]
fn audit_summary_masks_secrets_at_any_depth() {
    let fixture = fixture();
    let parameters = json!({
        "type": "object",
        "properties": {
            "nested": {"type": "object", "properties": {"token": {"type": "string"}}},
            "api_key": {"type": "string"},
        },
    });
    let mut registry = ToolRegistry::with_audit(fixture.store.clone());
    registry
        .register(
            spec("search", Risk::Read, &["info:read"], parameters),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register");
    let outcome = registry.invoke(
        "search",
        &object(json!({"nested": {"token": "abc"}, "api_key": "sk-live"})),
        &context("secret-session"),
        &AgentPolicy::default(),
        None,
    );
    assert!(outcome.ok);
    let rows = fixture
        .store
        .list(Some("secret-session"), 10)
        .expect("list");
    assert_eq!(rows[0].arguments["nested"]["token"], "***");
    assert_eq!(rows[0].arguments["api_key"], "***");
    let serialized = rows
        .iter()
        .map(|row| row.to_json().to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(!serialized.contains("abc"));
    assert!(!serialized.contains("sk-live"));
}
