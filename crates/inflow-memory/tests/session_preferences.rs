//! T5.3b session-end candidate preferences over a real temporary database.
//!
//! The whole feature is opt-in: proposals write nothing while the setting is
//! off, need at least two persisted turns and two cited entries per label, and
//! only ever create deterministic, evidence-backed `candidate` preferences that
//! stay out of context until the user confirms them.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::params;
use serde_json::{json, Map, Value};

use inflow_domain::enums::ActorKind;
use inflow_domain::{ErrorCode, IwError};
use inflow_memory::{
    EntryCreate, EntryService, MemoryFindQuery, MemoryKind, MemoryService, MemoryStatus,
    MemoryUpsertRequest, SessionLabel, SessionPreferenceRequest, SUPPRESSION_KEY_FILENAME,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

const SESSION: &str = "agent-session-preferences";
const QUERY_SENTINEL: &str = "SENTINEL raw user query text";

struct Harness {
    dir: TempDataDir,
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
        Self { dir, db, service }
    }

    fn enable(&self) {
        self.service
            .update_settings(&json!({"session_preference_candidates": true}), "user")
            .expect("enable the candidate derivation");
    }

    fn count(&self, table: &str) -> i64 {
        self.db
            .read(|conn| {
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .map_err(|error| IwError::storage(error.to_string()))
            })
            .expect("count rows")
    }

    /// Persist user messages so `session_id` has at least `turns` of them.
    ///
    /// Sequences grow monotonically (a second call appends rather than
    /// replaying), which is what the proposal's latest-user-message lookup sees.
    fn seed_user_turns(&self, session_id: &str, turns: u32) {
        let stamp = ts_to_micros(now());
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT OR IGNORE INTO agent_sessions(session_id, title, created_at, updated_at) \
                     VALUES (?1, 'chat', ?2, ?2)",
                    params![session_id, stamp],
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
                let current: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(sequence), 0) FROM agent_messages \
                         WHERE session_id = ?1",
                        [session_id],
                        |row| row.get(0),
                    )
                    .map_err(|error| IwError::storage(error.to_string()))?;
                for sequence in (current + 1)..=i64::from(turns) {
                    tx.execute(
                        "INSERT INTO agent_messages(id, session_id, sequence, role, content, \
                         created_at) VALUES (?1, ?2, ?3, 'user', ?4, ?5)",
                        params![
                            format!("{session_id}-m{sequence}"),
                            session_id,
                            sequence,
                            QUERY_SENTINEL,
                            stamp
                        ],
                    )
                    .map_err(|error| IwError::storage(error.to_string()))?;
                }
                Ok(())
            })
            .expect("seed the persisted session");
    }

    fn evidence_for(&self, entry_id: &str) -> i64 {
        self.db
            .read(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM memory_evidence WHERE entry_id = ?1",
                    [entry_id],
                    |row| row.get(0),
                )
                .map_err(|error| IwError::storage(error.to_string()))
            })
            .expect("count entry evidence")
    }

    fn entry(&self, entry_id: &str) -> Value {
        let page = self
            .service
            .find(&MemoryFindQuery {
                limit: 100,
                ..MemoryFindQuery::default()
            })
            .expect("find entries");
        page["entries"]
            .as_array()
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry["entry_id"] == entry_id)
                    .cloned()
            })
            .expect("the entry still exists")
    }

    fn forget(&self, entry_id: &str, revision: u32) {
        let issued = self
            .service
            .request_confirmation("memory_forget", Some(entry_id), Some(revision), "local")
            .expect("issue a forget token");
        let token = issued["confirmation_token"]
            .as_str()
            .expect("token")
            .to_owned();
        self.service
            .forget(entry_id, revision, &token, "user", "local")
            .expect("forget the entry");
    }

    fn propose(
        &self,
        request: &SessionPreferenceRequest,
    ) -> inflow_memory::SessionPreferenceOutcome {
        self.service
            .propose_session_preferences(request)
            .expect("propose session preferences")
    }

    fn find(&self, query: &str) -> Vec<Value> {
        let page = self
            .service
            .find(&MemoryFindQuery {
                query: Some(query.to_owned()),
                ..MemoryFindQuery::default()
            })
            .expect("find entries");
        page["entries"].as_array().cloned().unwrap_or_default()
    }

    fn audit_details(&self, operation: &str) -> Vec<Value> {
        let page = self
            .service
            .audit(50, Some(operation))
            .expect("read the audit page");
        page["entries"]
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| entry["details"].clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn label(subject_type: &str, value: &str, item_ids: &[&str]) -> SessionLabel {
    SessionLabel {
        subject_type: subject_type.to_owned(),
        value: value.to_owned(),
        item_ids: item_ids
            .iter()
            .map(|item_id| (*item_id).to_owned())
            .collect(),
    }
}

fn request(turns: u32, labels: Vec<SessionLabel>) -> SessionPreferenceRequest {
    SessionPreferenceRequest {
        session_id: SESSION.to_owned(),
        turns,
        labels,
        max_candidates: 3,
    }
}

fn budget_label() -> SessionLabel {
    label("category", "预算", &["item-a", "item-b"])
}

// ---------------------------------------------------------------------------
// Settings gate
// ---------------------------------------------------------------------------

#[test]
fn candidate_setting_is_off_by_default_and_round_trips_through_status() {
    let harness = Harness::new();
    let settings = harness.service.settings().expect("settings");
    assert_eq!(settings["session_preference_candidates"], json!(false));
    assert_eq!(settings["version"], json!(1));
    assert_eq!(
        harness.service.status().expect("status")["settings"]["session_preference_candidates"],
        json!(false)
    );

    let enabled = harness
        .service
        .update_settings(&json!({"session_preference_candidates": true}), "user")
        .expect("enable");
    assert_eq!(enabled["session_preference_candidates"], json!(true));
    assert_eq!(
        enabled["version"],
        json!(1),
        "the settings version is frozen"
    );
    assert_eq!(
        harness.service.status().expect("status")["settings"]["session_preference_candidates"],
        json!(true)
    );

    let operations: Vec<String> = harness.service.audit(50, None).expect("audit")["entries"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|entry| entry["operation"].as_str().map(str::to_owned))
        .collect();
    assert!(operations.contains(&"session_preference_candidates_enabled".to_owned()));

    let disabled = harness
        .service
        .update_settings(&json!({"session_preference_candidates": false}), "user")
        .expect("disable");
    assert_eq!(disabled["session_preference_candidates"], json!(false));
    let operations: Vec<String> = harness.service.audit(50, None).expect("audit")["entries"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|entry| entry["operation"].as_str().map(str::to_owned))
        .collect();
    assert!(operations.contains(&"session_preference_candidates_disabled".to_owned()));
}

#[test]
fn a_disabled_setting_writes_nothing_at_all() {
    let harness = Harness::new();
    harness.seed_user_turns(SESSION, 2);
    let outcome = harness.propose(&request(2, vec![budget_label()]));
    assert!(outcome.created.is_empty());
    assert!(outcome.refreshed.is_empty());
    assert_eq!(outcome.skipped_reason.as_deref(), Some("disabled"));
    assert_eq!(harness.count("memory_entries"), 0);
    assert_eq!(harness.count("memory_evidence"), 0);
    assert_eq!(harness.count("memory_audit"), 0);
    assert_eq!(harness.count("memory_outbox"), 0);
    assert!(
        !harness.dir.join(SUPPRESSION_KEY_FILENAME).exists(),
        "a disabled proposal must not create the suppression signing key"
    );
}

#[test]
fn a_single_turn_session_is_skipped_without_writes() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 1);
    let audits_before = harness.count("memory_audit");
    let outbox_before = harness.count("memory_outbox");
    let outcome = harness.propose(&request(1, vec![budget_label()]));
    assert!(outcome.created.is_empty());
    assert!(outcome.refreshed.is_empty());
    assert_eq!(
        outcome.skipped_reason.as_deref(),
        Some("insufficient_turns")
    );
    assert_eq!(harness.count("memory_entries"), 0);
    assert_eq!(harness.count("memory_evidence"), 0);
    assert_eq!(harness.count("memory_audit"), audits_before);
    assert_eq!(harness.count("memory_outbox"), outbox_before);
}

// ---------------------------------------------------------------------------
// Bounded label selection
// ---------------------------------------------------------------------------

#[test]
fn labels_need_two_cited_entries_and_are_capped_and_ordered() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let outcome = harness.propose(&request(
        2,
        vec![
            label("category", "单个条目", &["only-one"]),
            label("tag", "两个条目-tag", &["item-a", "item-b"]),
            label("category", "三个条目", &["item-a", "item-b", "item-c"]),
            label("tag", "四个条目-tag", &["a", "b", "c", "d"]),
            label("category", "两个条目", &["item-a", "item-b"]),
            label("narrative", "不支持的标签", &["item-a", "item-b"]),
        ],
    ));
    // Four labels qualify, order is item count DESC then subject type/value ASC,
    // and the hard cap of three wins over the caller's larger request.
    assert_eq!(outcome.created.len(), 3);
    assert!(outcome.refreshed.is_empty());
    assert_eq!(outcome.skipped_reason, None);
    let titles: Vec<String> = outcome
        .created
        .iter()
        .map(|entry_id| {
            let entry = harness
                .service
                .find(&MemoryFindQuery {
                    query: Some("会话偏好候选".to_owned()),
                    ..MemoryFindQuery::default()
                })
                .expect("find candidates")["entries"]
                .as_array()
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|entry| entry["entry_id"] == entry_id.as_str())
                        .cloned()
                })
                .expect("candidate entry");
            entry["title"].as_str().expect("title").to_owned()
        })
        .collect();
    assert_eq!(
        titles,
        vec![
            "会话偏好候选：tag=四个条目-tag",
            "会话偏好候选：category=三个条目",
            "会话偏好候选：category=两个条目",
        ]
    );
    assert_eq!(harness.count("memory_entries"), 3);
    assert_eq!(harness.count("memory_evidence"), 3);
}

#[test]
fn a_caller_cap_below_the_labels_is_honoured() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let mut capped = request(
        2,
        vec![
            budget_label(),
            label("tag", "标签二", &["item-a", "item-b"]),
        ],
    );
    capped.max_candidates = 1;
    let outcome = harness.propose(&capped);
    assert_eq!(outcome.created.len(), 1);
    assert_eq!(harness.count("memory_entries"), 1);
}

// ---------------------------------------------------------------------------
// Deterministic templates, idempotency and refreshes
// ---------------------------------------------------------------------------

#[test]
fn the_candidate_template_never_contains_query_text() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let outcome = harness.propose(&request(
        2,
        vec![label("category", "预算", &["item-a", "item-b"])],
    ));
    assert_eq!(outcome.created.len(), 1);
    let entry = &harness.find("会话偏好候选")[0];
    assert_eq!(entry["title"], "会话偏好候选：category=预算");
    assert_eq!(
        entry["content"],
        "该会话中 2 次提问的答案集中在 category=预算（2 条条目）。"
    );
    let serialized = serde_json::to_string(entry).expect("entry json");
    assert!(!serialized.contains(QUERY_SENTINEL), "{serialized}");
}

#[test]
fn the_candidate_is_a_rule_derived_local_only_candidate() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let outcome = harness.propose(&request(
        2,
        vec![label("tag", "工作", &["item-a", "item-b"])],
    ));
    let entry = &harness.find("会话偏好候选")[0];
    assert_eq!(entry["entry_id"], outcome.created[0].as_str());
    assert_eq!(entry["kind"], "preference");
    assert_eq!(entry["status"], "candidate");
    assert_eq!(entry["origin"], "rule");
    assert_eq!(entry["is_derived"], true);
    assert_eq!(entry["intent"], Value::Null);
    assert_eq!(entry["subject"], json!([{"type": "tag", "value": "工作"}]));
    assert_eq!(entry["cloud_policy"], "local_only");
    // The linked `message` evidence source is private, so the evidence refresh
    // tightens the entry policy (tighten-only, never the other way around).
    assert_eq!(entry["security_level"], "private");
    assert_eq!(entry["evidence_state"], "supported");
}

#[test]
fn a_repeated_proposal_creates_one_entry_and_one_evidence_row() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let first = harness.propose(&request(2, vec![budget_label()]));
    let second = harness.propose(&request(2, vec![budget_label()]));
    assert_eq!(first.created.len(), 1);
    assert!(first.refreshed.is_empty());
    assert!(second.created.is_empty());
    assert_eq!(second.refreshed, first.created);
    assert_eq!(harness.count("memory_entries"), 1);
    assert_eq!(harness.count("memory_evidence"), 1);
    // One candidate audit row for the create; the refresh writes no new one.
    assert_eq!(
        harness.audit_details("session_preference_candidate").len(),
        1
    );
}

#[test]
fn an_existing_candidate_is_refreshed_by_label_only() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    // A pre-existing rule candidate for the same label but with the counts of an
    // older template: matching is by subject_json, so it must be refreshed, not
    // duplicated, and its generated text must stay untouched.
    let mut filter = Map::new();
    filter.insert("type".to_owned(), json!("category"));
    filter.insert("value".to_owned(), json!("预算"));
    let subject = vec![filter];
    let entries = EntryService::new(harness.dir.path());
    let mut create = EntryCreate::new(MemoryKind::Preference, "旧模板标题", "旧模板正文");
    create.status = MemoryStatus::Candidate;
    create.origin = ActorKind::Rule;
    create.actor = "rule";
    create.subject = subject.as_slice();
    let created = harness
        .db
        .write(|tx| entries.create(tx, &create, now()))
        .expect("create an older rule candidate");
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    let outcome = harness.propose(&request(2, vec![budget_label()]));
    assert!(outcome.created.is_empty());
    assert_eq!(outcome.refreshed, vec![entry_id.clone()]);
    assert_eq!(harness.count("memory_entries"), 1);
    assert_eq!(harness.evidence_for(&entry_id), 1);
    let entry = harness.entry(&entry_id);
    assert_eq!(entry["title"], "旧模板标题");
    assert_eq!(entry["content"], "旧模板正文");
    assert!(harness
        .audit_details("session_preference_candidate")
        .is_empty());
}

#[test]
fn a_label_seen_in_a_second_session_only_refreshes() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let first = harness.propose(&request(2, vec![budget_label()]));
    let entry_id = first.created[0].clone();
    // Confirm first: a later refresh must neither re-create the entry nor clear
    // the confirmation / change the generated text.
    let revision = harness.entry(&entry_id)["revision"]
        .as_u64()
        .expect("revision") as u32;
    harness
        .service
        .feedback(&entry_id, "confirm", revision, "user")
        .expect("confirm the candidate");
    let before = harness.entry(&entry_id);
    let confirmed_revision = before["confirmed_revision"].as_u64().expect("confirmed");
    let content_before = before["content"].clone();
    assert_eq!(before["status"], "active");
    assert_eq!(harness.evidence_for(&entry_id), 1);

    // A different session with a different turn count and item count must only
    // add the second evidence link: one entry keeps the first template text.
    harness.seed_user_turns("agent-session-two", 3);
    let second = harness.propose(&SessionPreferenceRequest {
        session_id: "agent-session-two".to_owned(),
        turns: 3,
        labels: vec![label("category", "预算", &["item-a", "item-b", "item-c"])],
        max_candidates: 3,
    });
    assert!(second.created.is_empty());
    assert_eq!(second.refreshed, vec![entry_id.clone()]);
    assert_eq!(harness.count("memory_entries"), 1);
    assert_eq!(harness.evidence_for(&entry_id), 2);
    let after = harness.entry(&entry_id);
    assert_eq!(after["content"], content_before);
    assert_eq!(after["status"], "active");
    assert_eq!(
        after["confirmed_revision"].as_u64(),
        Some(confirmed_revision)
    );
    assert_eq!(after["revision"].as_u64(), Some(confirmed_revision));
}

#[test]
fn user_and_agent_entries_with_the_same_subject_are_never_touched() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let mut filter = Map::new();
    filter.insert("type".to_owned(), json!("category"));
    filter.insert("value".to_owned(), json!("预算"));
    let subject = vec![filter];
    let user_created = harness
        .service
        .upsert(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "用户自己的偏好".to_owned(),
            content: "用户自己写的内容".to_owned(),
            subject: Some(subject.clone()),
            ..MemoryUpsertRequest::default()
        })
        .expect("create a user preference");
    let agent_created = harness
        .service
        .upsert_agent(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "agent 偏好".to_owned(),
            content: "agent 写的内容".to_owned(),
            subject: Some(subject),
            ..MemoryUpsertRequest::default()
        })
        .expect("create an agent preference");
    let user_id = user_created["entry_id"]
        .as_str()
        .expect("user id")
        .to_owned();
    let agent_id = agent_created["entry_id"]
        .as_str()
        .expect("agent id")
        .to_owned();

    let outcome = harness.propose(&request(2, vec![budget_label()]));
    assert_eq!(
        outcome.created.len(),
        1,
        "a separate rule candidate is created"
    );
    assert!(outcome.refreshed.is_empty());
    assert_eq!(harness.count("memory_entries"), 3);
    assert_eq!(harness.evidence_for(&user_id), 0, "user entry untouched");
    assert_eq!(harness.evidence_for(&agent_id), 0, "agent entry untouched");
    assert_eq!(harness.evidence_for(&outcome.created[0]), 1);
    assert_eq!(harness.entry(&user_id)["origin"], "user");
    assert_eq!(harness.entry(&agent_id)["origin"], "agent");
}

#[test]
fn a_rejected_candidate_is_only_refreshed() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let first = harness.propose(&request(2, vec![budget_label()]));
    let entry_id = first.created[0].clone();
    let revision = harness.entry(&entry_id)["revision"]
        .as_u64()
        .expect("revision") as u32;
    harness
        .service
        .feedback(&entry_id, "reject", revision, "user")
        .expect("reject the candidate");
    assert_eq!(harness.entry(&entry_id)["status"], "rejected");

    harness.seed_user_turns(SESSION, 3);
    let second = harness.propose(&request(
        3,
        vec![label("category", "预算", &["item-a", "item-b", "item-c"])],
    ));
    assert!(second.created.is_empty());
    assert_eq!(second.refreshed, vec![entry_id.clone()]);
    assert_eq!(harness.count("memory_entries"), 1);
    assert_eq!(harness.evidence_for(&entry_id), 2);
    assert_eq!(harness.entry(&entry_id)["status"], "rejected");
}

#[test]
fn a_forgotten_candidate_label_is_skipped_even_when_the_counts_change() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let first = harness.propose(&request(2, vec![budget_label()]));
    let entry_id = first.created[0].clone();
    let revision = harness.entry(&entry_id)["revision"]
        .as_u64()
        .expect("revision") as u32;
    harness.forget(&entry_id, revision);
    assert_eq!(harness.count("memory_entries"), 0);
    // The ordinary title/content row plus the label-level row.
    assert_eq!(harness.count("memory_suppressions"), 2);

    harness.seed_user_turns(SESSION, 3);
    let second = harness.propose(&request(
        3,
        vec![label("category", "预算", &["item-a", "item-b", "item-c"])],
    ));
    assert!(second.created.is_empty());
    assert!(second.refreshed.is_empty());
    assert_eq!(second.skipped_reason, None);
    assert_eq!(harness.count("memory_entries"), 0, "never resurrected");
    assert_eq!(harness.count("memory_evidence"), 0);
}

#[test]
fn a_session_without_user_messages_is_skipped() {
    let harness = Harness::new();
    harness.enable();
    let audits_before = harness.count("memory_audit");
    let outbox_before = harness.count("memory_outbox");
    let outcome = harness.propose(&request(2, vec![budget_label()]));
    assert!(outcome.created.is_empty());
    assert!(outcome.refreshed.is_empty());
    assert_eq!(
        outcome.skipped_reason.as_deref(),
        Some("no_session_message")
    );
    assert_eq!(harness.count("memory_entries"), 0);
    assert_eq!(harness.count("memory_evidence"), 0);
    assert_eq!(harness.count("memory_audit"), audits_before);
    assert_eq!(harness.count("memory_outbox"), outbox_before);
}

#[test]
fn the_evidence_link_is_capped_per_candidate() {
    let harness = Harness::new();
    harness.enable();
    // 20 persisted user turns so 20 distinct message evidence sources exist.
    harness.seed_user_turns(SESSION, 20);
    let first = harness.propose(&request(20, vec![budget_label()]));
    let entry_id = first.created[0].clone();
    assert_eq!(harness.evidence_for(&entry_id), 1);

    let entries = EntryService::new(harness.dir.path());
    harness
        .db
        .write(|tx| {
            for sequence in 1..=19_i64 {
                let mut evidence = inflow_memory::EvidenceRequest::new("message");
                evidence.message_session_id = Some(SESSION);
                evidence.message_sequence = Some(sequence);
                entries.link_evidence(tx, &entry_id, &evidence, now())?;
            }
            Ok(())
        })
        .expect("link evidence up to the cap");
    assert_eq!(harness.evidence_for(&entry_id), 20);

    // A newer user message would normally become the 21st link; the cap keeps
    // the chain bounded and still reports the refresh.
    harness.seed_user_turns(SESSION, 21);
    let second = harness.propose(&request(
        3,
        vec![label("category", "预算", &["item-a", "item-b", "item-c"])],
    ));
    assert!(second.created.is_empty());
    assert_eq!(second.refreshed, vec![entry_id.clone()]);
    assert_eq!(harness.evidence_for(&entry_id), 20);
}

// ---------------------------------------------------------------------------
// Context gating and audit redaction
// ---------------------------------------------------------------------------

#[test]
fn a_candidate_is_invisible_to_context_until_the_user_confirms_it() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    let outcome = harness.propose(&request(2, vec![budget_label()]));
    let entry_id = outcome.created[0].clone();
    let entry = &harness.find("会话偏好候选")[0];
    let revision = entry["revision"].as_u64().expect("revision") as u32;

    let before = harness
        .service
        .context(None, None, &[], "local", None, None)
        .expect("context before the confirmation");
    assert!(before["entries"].as_array().is_some_and(Vec::is_empty));

    let confirmed = harness
        .service
        .feedback(&entry_id, "confirm", revision, "user")
        .expect("confirm the candidate");
    assert_eq!(confirmed["status"], "active");
    let after = harness
        .service
        .context(None, None, &[], "local", None, None)
        .expect("context after the confirmation");
    let entries = after["entries"].as_array().expect("context entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry_id"], entry_id.as_str());
    assert_eq!(entries[0]["title"], "会话偏好候选：category=预算");
}

#[test]
fn the_candidate_audit_holds_counts_only() {
    let harness = Harness::new();
    harness.enable();
    harness.seed_user_turns(SESSION, 2);
    harness.propose(&request(
        2,
        vec![label("category", "预算", &["a", "b", "c"])],
    ));
    let details = harness.audit_details("session_preference_candidate");
    assert_eq!(details.len(), 1);
    let details = &details[0];
    assert_eq!(details["subject_type"], "category");
    assert_eq!(details["subject_value"], "预算");
    assert_eq!(details["turns"], 2);
    assert_eq!(details["item_count"], 3);
    let keys: Vec<&str> = details
        .as_object()
        .expect("details object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        vec!["item_count", "subject_type", "subject_value", "turns"]
    );
    let serialized = serde_json::to_string(details).expect("details json");
    assert!(!serialized.contains("会话偏好候选"), "{serialized}");
    assert!(!serialized.contains("该会话中"), "{serialized}");
}

// ---------------------------------------------------------------------------
// The restricted rule branch of the entry service
// ---------------------------------------------------------------------------

#[test]
fn rule_origin_is_limited_to_candidate_preferences() {
    let dir = TempDataDir::new();
    let db = Db::open(dir.join("infoworld.db")).expect("open a fresh database");
    let service = EntryService::new(dir.path());

    let mut note = EntryCreate::new(MemoryKind::Note, "rule note", "body");
    note.origin = ActorKind::Rule;
    note.status = MemoryStatus::Active;
    let error = db
        .write(|tx| service.create(tx, &note, now()))
        .expect_err("a rule cannot create a note");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "kind");

    let mut active = EntryCreate::new(MemoryKind::Preference, "rule preference", "body");
    active.origin = ActorKind::Rule;
    active.status = MemoryStatus::Active;
    let error = db
        .write(|tx| service.create(tx, &active, now()))
        .expect_err("a rule preference must start as a candidate");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "kind");

    let mut rejected_origin = EntryCreate::new(MemoryKind::Preference, "parser preference", "body");
    rejected_origin.origin = inflow_domain::enums::ActorKind::Parser;
    let error = db
        .write(|tx| service.create(tx, &rejected_origin, now()))
        .expect_err("a parser cannot use the entry service");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "origin");

    let mut candidate = EntryCreate::new(MemoryKind::Preference, "rule preference", "body");
    candidate.origin = ActorKind::Rule;
    candidate.status = MemoryStatus::Candidate;
    let created = db
        .write(|tx| service.create(tx, &candidate, now()))
        .expect("a candidate preference is allowed");
    assert_eq!(created["origin"], "rule");
    assert_eq!(created["status"], "candidate");
    assert_eq!(created["is_derived"], true);
    assert_eq!(created["security_level"], "normal");
    assert_eq!(created["cloud_policy"], "local_only");
}
