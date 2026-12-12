//! M6 T4 forgetting tests: strict evidence policy and staleness, derived-entry
//! archiving, the all-or-nothing forget cascade, one-time token replay, durable
//! HMAC suppressions, targeted release, key corruption, and redacted audit rows.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! authoritative tables are populated by hand so "forget never deletes them" can
//! be asserted directly.

use std::collections::BTreeSet;
use std::path::PathBuf;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Transaction};
use serde_json::{json, Value};
use uuid::Uuid;

use inflow_domain::enums::ActorKind;
use inflow_domain::{ErrorCode, IwError, Result as IwResult};
use inflow_memory::{
    demand_suppression_signature, subject_filter, subject_hash, subject_json, DemandIdentity,
    DemandProjector, EntryCreate, EntryService, EntrySnapshot, EntryStore, EvidenceRequest,
    FindQuery, ForgetRequest, MemoryAudience, MemoryEvidenceState, MemoryIntent, MemoryKind,
    MemorySettings, MemoryStatus, NewEntry, ReleaseSuppression, RequestConfirmation,
    SuppressionIdentity, SuppressionStore, AUDIT_DETAIL_KEYS, ENTRY_ALGORITHM_VERSION,
    SUPPRESSION_KEY_FILENAME,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    now() + chrono::TimeDelta::seconds(seconds)
}

fn settings() -> MemorySettings {
    MemorySettings::default()
}

struct Harness {
    _dir: TempDataDir,
    data_dir: PathBuf,
    db: Db,
    service: EntryService,
    store: EntryStore,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let data_dir = dir.path().to_path_buf();
        let db = Db::open(data_dir.join("infoworld.db")).expect("open a fresh database");
        Self {
            _dir: dir,
            data_dir: data_dir.clone(),
            db,
            service: EntryService::new(&data_dir),
            store: EntryStore,
        }
    }

    fn write<T>(&self, body: impl FnOnce(&Transaction<'_>) -> IwResult<T>) -> T {
        self.db.write(body).expect("write transaction")
    }

    fn read_conn<T>(&self, body: impl FnOnce(&Connection) -> IwResult<T>) -> T {
        self.db.read(body).expect("read transaction")
    }

    fn create(&self, request: EntryCreate<'_>, moment: DateTime<Utc>) -> Value {
        self.write(|tx| self.service.create(tx, &request, moment))
    }

    fn note(&self, title: &str, content: &str, moment: DateTime<Utc>) -> Value {
        let mut request = EntryCreate::new(MemoryKind::Note, title, content);
        request.status = MemoryStatus::Active;
        self.create(request, moment)
    }

    fn token_for(&self, entry_id: &str, revision: u32) -> String {
        let mut request = RequestConfirmation::new("memory_forget");
        request.target_id = Some(entry_id);
        request.expected_revision = Some(revision);
        let issued = self
            .db
            .write(|tx| self.service.request_confirmation(tx, &request, now()))
            .expect("issue a forget token");
        issued["confirmation_token"]
            .as_str()
            .expect("token")
            .to_owned()
    }

    fn forget(&self, entry_id: &str, revision: u32, token: &str, moment: DateTime<Utc>) -> Value {
        let request = ForgetRequest::new(entry_id, revision, token);
        self.write(|tx| self.service.forget(tx, &request, &settings(), moment))
    }

    fn link(&self, entry_id: &str, request: &EvidenceRequest<'_>, moment: DateTime<Utc>) -> Value {
        self.write(|tx| self.service.link_evidence(tx, entry_id, request, moment))
    }

    fn recompute(&self, entry_id: &str, moment: DateTime<Utc>) -> Value {
        self.write(|tx| {
            self.service
                .recompute_evidence(tx, entry_id, &settings(), moment)
        })
    }

    fn derived(
        &self,
        kind: MemoryKind,
        intent: Option<MemoryIntent>,
        subject: &[serde_json::Map<String, Value>],
    ) -> EntrySnapshot {
        let mut entry = NewEntry::new(kind, "Derived preference", "derived content");
        entry.origin = ActorKind::Rule;
        entry.is_derived = true;
        entry.intent = intent;
        entry.subject = subject.to_vec();
        entry.evidence_state = MemoryEvidenceState::Supported;
        self.write(|tx| self.store.create(tx, &entry, "rule", "promote", now()))
    }

    fn insert_item(&self, security: &str, cloud: &str, revision: i64) -> String {
        let item_id = Uuid::now_v7().to_string();
        let stamp = ts_to_micros(now());
        self.write(|tx| {
            tx.execute(
                "INSERT INTO items(id, title, primary_type, security_level, cloud_policy, \
                 current_revision, created_at, updated_at) \
                 VALUES (?1, 'alpha', 'note', ?2, ?3, ?4, ?5, ?5)",
                rusqlite::params![item_id, security, cloud, revision, stamp],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
        item_id
    }

    fn insert_document(&self, item_id: &str, revision: i64, content_hash: &str) {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO documents(id, item_id, revision, canonical_text, parser_id, \
                 parser_version, content_hash, created_at) \
                 VALUES (?1, ?2, ?3, 'canonical text', 'parser-v1', '1', ?4, ?5)",
                rusqlite::params![
                    Uuid::now_v7().to_string(),
                    item_id,
                    revision,
                    content_hash,
                    ts_to_micros(now()),
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
    }

    fn insert_agent_history(&self) {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO agent_sessions(session_id, title, created_at, updated_at) \
                 VALUES ('session-1', 'chat', ?1, ?1)",
                [ts_to_micros(now())],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            tx.execute(
                "INSERT INTO agent_messages(id, session_id, sequence, role, content, created_at) \
                 VALUES (?1, 'session-1', 0, 'user', 'remember this', ?2)",
                rusqlite::params![Uuid::now_v7().to_string(), ts_to_micros(now())],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
    }

    fn insert_ready_snapshot(&self) {
        let stamp = ts_to_micros(now());
        let settings_hash = settings().settings_hash();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO memory_snapshots(id, snapshot_kind, granularity, scope_json, \
                 scope_hash, period_start, period_end, as_of, time_zone, state, payload_json, \
                 algorithm_version, source_watermark, settings_hash, permission_epoch, audience, \
                 coverage_json, created_at, completed_at, stale_at) \
                 VALUES (?1, 'overview', 'day', '{}', ?2, ?3, ?3, ?3, 'UTC', 'ready', '{}', \
                 'memory-snapshot-v1', '{}', ?4, 0, 'local', '{}', ?3, ?3, NULL)",
                rusqlite::params![
                    Uuid::now_v7().to_string(),
                    "e".repeat(64),
                    stamp,
                    settings_hash,
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
    }

    fn count(&self, table: &str) -> i64 {
        self.read_conn(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }
}

fn value_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().expect("string field")
}

fn value_u64(value: &Value, key: &str) -> u64 {
    value[key].as_u64().expect("integer field")
}

fn entry_id(value: &Value) -> String {
    value_str(value, "entry_id").to_owned()
}

#[test]
fn evidence_requires_item_revision_and_hash() {
    let harness = Harness::new();
    let item = harness.insert_item("normal", "local_only", 1);
    let created = harness.note("Backed", "backed by item", now());
    let id = entry_id(&created);
    let mut request = EvidenceRequest::new("item");
    request.item_id = Some(&item);
    let hash_a = "a".repeat(64);
    request.source_hash = Some(hash_a.as_str());
    let error = harness
        .db
        .write(|tx| harness.service.link_evidence(tx, &id, &request, now()))
        .expect_err("item evidence requires a source revision");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("source_revision")
    );
    let mut request = EvidenceRequest::new("item");
    request.item_id = Some(&item);
    request.source_revision = Some(1);
    let error = harness
        .db
        .write(|tx| harness.service.link_evidence(tx, &id, &request, now()))
        .expect_err("item evidence requires a source hash");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
}

#[test]
fn evidence_strictest_policy_source_change_and_archive() {
    let harness = Harness::new();
    let item_normal = harness.insert_item("normal", "local_only", 1);
    let item_private = harness.insert_item("private", "cloud_allowed", 1);
    let derived = harness.derived(
        MemoryKind::Preference,
        Some(MemoryIntent::Retrieve),
        &[subject_filter("tag", "work")],
    );
    let mut request = EvidenceRequest::new("item");
    request.item_id = Some(&item_normal);
    request.source_revision = Some(1);
    let hash_a = "a".repeat(64);
    request.source_hash = Some(hash_a.as_str());
    let first = harness.link(&derived.entry_id, &request, at(1));
    assert_eq!(value_str(&first, "evidence_state"), "supported");
    assert_eq!(value_str(&first, "security_level"), "normal");
    assert_eq!(value_str(&first, "cloud_policy"), "local_only");
    let mut request = EvidenceRequest::new("item");
    request.item_id = Some(&item_private);
    request.source_revision = Some(1);
    let hash_b = "b".repeat(64);
    request.source_hash = Some(hash_b.as_str());
    let second = harness.link(&derived.entry_id, &request, at(2));
    assert_eq!(value_str(&second, "security_level"), "private");
    assert_eq!(value_str(&second, "cloud_policy"), "local_only");
    let payload =
        harness.read_conn(|conn| harness.service.evidence_payload(conn, &derived.entry_id));
    assert_eq!(value_u64(&payload, "evidence_count"), 2);
    assert_eq!(payload["by_type"]["item"], json!(2));
    assert_eq!(value_u64(&payload, "valid_count"), 2);

    let before_revision = harness.read_conn(|conn| {
        Ok(harness
            .store
            .require(conn, &derived.entry_id)?
            .current_revision)
    });
    harness.write(|tx| {
        tx.execute(
            "UPDATE items SET current_revision = 2 WHERE id = ?1",
            [item_normal.as_str()],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let changed = harness.recompute(&derived.entry_id, at(3));
    assert_eq!(value_str(&changed, "evidence_state"), "stale");
    assert!(value_u64(&changed, "source_changes") >= 1);
    assert_eq!(changed["changed"], json!(true));
    assert_eq!(
        value_u64(&changed, "entry_revision"),
        u64::from(before_revision) + 1
    );

    harness.write(|tx| {
        tx.execute(
            "DELETE FROM memory_evidence WHERE entry_id = ?1",
            [derived.entry_id.as_str()],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let missing = harness.recompute(&derived.entry_id, at(4));
    assert_eq!(value_str(&missing, "evidence_state"), "missing");
    assert_eq!(value_str(&missing, "status"), "archived");
    assert_eq!(missing["archived"], json!(true));

    let secret_derived = harness.derived(
        MemoryKind::Preference,
        Some(MemoryIntent::Retrieve),
        &[subject_filter("tag", "secret")],
    );
    let secret_item = harness.insert_item("normal", "local_only", 1);
    let mut request = EvidenceRequest::new("item");
    request.item_id = Some(&secret_item);
    request.source_revision = Some(1);
    let hash_d = "d".repeat(64);
    request.source_hash = Some(hash_d.as_str());
    harness.link(&secret_derived.entry_id, &request, at(5));
    harness.write(|tx| {
        tx.execute(
            "UPDATE items SET security_level = 'secret' WHERE id = ?1",
            [secret_item.as_str()],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let quarantined = harness.recompute(&secret_derived.entry_id, at(6));
    assert_eq!(value_str(&quarantined, "evidence_state"), "quarantined");
    assert_eq!(value_str(&quarantined, "status"), "archived");

    let note = harness.note("User note", "trusted assertion", at(7));
    let note_recompute = harness.recompute(&entry_id(&note), at(8));
    assert_eq!(value_str(&note_recompute, "evidence_state"), "missing");
    assert_eq!(value_str(&note_recompute, "status"), "active");
    assert_eq!(note_recompute["archived"], json!(false));
}

#[test]
fn recompute_skips_derived_demand_evidence() {
    let harness = Harness::new();
    let filters = vec![subject_filter("tag", "work")];
    let mut demand = NewEntry::new(MemoryKind::Demand, "Promoted demand", "repeated search");
    demand.origin = ActorKind::Rule;
    demand.is_derived = true;
    demand.intent = Some(MemoryIntent::Retrieve);
    demand.subject = filters.clone();
    demand.evidence_state = MemoryEvidenceState::Supported;
    demand.algorithm_version = Some("demand-v1".to_owned());
    demand.status = MemoryStatus::Active;
    let demand = harness.write(|tx| harness.store.create(tx, &demand, "rule", "promote", now()));
    let result = harness.recompute(&demand.entry_id, at(1));
    assert_eq!(result["skipped"], json!(true));
    assert_eq!(value_str(&result, "reason"), "derived_demand_evidence");
    assert_eq!(value_str(&result, "status"), "active");
    assert_eq!(value_str(&result, "evidence_state"), "supported");
    assert_eq!(value_u64(&result, "entry_revision"), 1);
    let stored = harness.read_conn(|conn| harness.store.require(conn, &demand.entry_id));
    assert_eq!(stored.status, MemoryStatus::Active);
    assert_eq!(stored.evidence_state, MemoryEvidenceState::Supported);
    assert_eq!(stored.current_revision, 1);
    assert_eq!(stored.evidence_epoch, 0);
    assert_eq!(harness.count("memory_evidence"), 0);

    let mut manual = EntryCreate::new(MemoryKind::Demand, "Manual demand", "manual demand");
    manual.intent = Some(MemoryIntent::Retrieve);
    manual.subject = &filters;
    let manual = harness.create(manual, at(2));
    let result = harness.recompute(&entry_id(&manual), at(3));
    assert!(result.get("skipped").is_none());
    assert_eq!(value_str(&result, "evidence_state"), "missing");
    assert_eq!(value_str(&result, "status"), "candidate");
}

#[test]
fn forget_cascades_preserves_sources_and_blocks_resurrection() {
    let harness = Harness::new();
    let item = harness.insert_item("normal", "local_only", 1);
    harness.insert_document(&item, 1, &"c".repeat(64));
    harness.insert_agent_history();
    let entry = harness.note("Forget me", "semantic to forget", now());
    let id = entry_id(&entry);
    let mut item_request = EvidenceRequest::new("item");
    item_request.item_id = Some(&item);
    item_request.source_revision = Some(1);
    let hash_c = "c".repeat(64);
    item_request.source_hash = Some(hash_c.as_str());
    harness.link(&id, &item_request, at(1));
    let mut message_request = EvidenceRequest::new("message");
    message_request.message_session_id = Some("session-1");
    message_request.message_sequence = Some(0);
    let linked = harness.link(&id, &message_request, at(2));
    let revision = value_u64(&linked, "entry_revision") as u32;
    harness.insert_ready_snapshot();
    harness.note("Other", "other memory", now());
    let page = harness.write(|tx| {
        harness.service.find(
            tx,
            &FindQuery {
                limit: 1,
                ..FindQuery::default()
            },
            &settings(),
            at(3),
        )
    });
    assert!(page["cursor"].is_string());
    let token = harness.token_for(&id, revision);
    let forgotten = harness.forget(&id, revision, &token, at(4));
    assert_eq!(value_str(&forgotten, "entry_id"), id);
    let suppression_id = value_str(&forgotten, "suppression_id").to_owned();
    assert!(!suppression_id.is_empty());
    assert_eq!(value_u64(&forgotten["deleted"], "evidence"), 2);
    assert_eq!(value_u64(&forgotten["deleted"], "events"), 0);
    assert_eq!(value_u64(&forgotten["deleted"], "demands"), 0);
    assert!(value_u64(&forgotten["deleted"], "cursors") >= 1);
    assert_eq!(value_u64(&forgotten["deleted"], "snapshots"), 1);
    assert!(value_u64(&forgotten["deleted"], "revisions") >= 1);

    let (current, revision_row) = harness.read_conn(|conn| {
        Ok((
            harness.store.get(conn, &id)?,
            harness.store.get_revision(conn, &id, 1)?,
        ))
    });
    assert!(current.is_none());
    assert!(revision_row.is_none());
    for table in [
        "memory_entry_revisions",
        "memory_evidence",
        "memory_demands",
    ] {
        let total: i64 = harness.read_conn(|conn| {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE entry_id = ?1"),
                [id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        });
        assert_eq!(total, 0, "{table} must cascade");
    }
    assert_eq!(harness.count("items"), 1);
    assert_eq!(harness.count("documents"), 1);
    assert_eq!(harness.count("agent_sessions"), 1);
    assert_eq!(harness.count("agent_messages"), 1);
    let suppression = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT id, signature, key_id FROM memory_suppressions",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(suppression.0, suppression_id);
    assert_eq!(suppression.1.len(), 64);
    assert_eq!(harness.count("memory_cursors"), 0);
    let snapshot = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT state, coverage_json FROM memory_snapshots",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(snapshot.0, "stale");
    assert!(snapshot.1.contains("entry_forgotten"));
    let outbox = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT operation FROM memory_outbox WHERE operation = 'forget'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(outbox, "forget");
    let audit = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT details_json FROM memory_audit WHERE operation = 'entry_forget'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert!(audit.contains(&suppression_id));
    assert!(!audit.contains("Forget me"));
    assert!(!audit.contains("semantic to forget"));

    let error = harness
        .db
        .write(|tx| {
            let mut request = EntryCreate::new(MemoryKind::Note, "Forget me", "semantic to forget");
            request.status = MemoryStatus::Active;
            harness.service.create(tx, &request, at(5))
        })
        .expect_err("forgotten semantics must not be recreated");
    assert_eq!(error.code(), ErrorCode::MemorySuppressed);
    assert_eq!(
        error.details()["suppression_id"].as_str(),
        Some(suppression_id.as_str())
    );
    assert_eq!(harness.count("memory_entries"), 1);

    let mut release = RequestConfirmation::new("memory_release_suppression");
    release.target_id = Some(&suppression_id);
    let issued = harness
        .db
        .write(|tx| harness.service.request_confirmation(tx, &release, at(6)))
        .expect("issue a release token");
    let release_token = value_str(&issued, "confirmation_token").to_owned();
    let request = ReleaseSuppression::new(&suppression_id, &release_token);
    let released = harness.write(|tx| harness.service.release_suppression(tx, &request, at(7)));
    assert_eq!(value_str(&released, "suppression_id"), suppression_id);
    assert_eq!(harness.count("memory_suppressions"), 0);
    let recreated = harness.note("Forget me", "semantic to forget", at(8));
    assert_eq!(value_str(&recreated, "status"), "active");
    assert_eq!(harness.count("memory_entries"), 2);
}

#[test]
fn forget_requires_consumable_token_and_rolls_back() {
    let harness = Harness::new();
    let first = harness.note("First", "first memory", now());
    let second = harness.note("Second", "second memory", at(1));
    let first_id = entry_id(&first);
    let second_id = entry_id(&second);
    let error = harness
        .db
        .write(|tx| {
            let request = ForgetRequest::new(&first_id, 1, "");
            harness.service.forget(tx, &request, &settings(), now())
        })
        .expect_err("a token is required");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    let persisted = harness.read_conn(|conn| Ok(harness.store.get(conn, &first_id)?.is_some()));
    assert!(persisted);

    let token = harness.token_for(&first_id, 1);
    let error = harness
        .db
        .write(|tx| {
            let request = ForgetRequest::new(&first_id, 2, &token);
            harness.service.forget(tx, &request, &settings(), now())
        })
        .expect_err("revision conflict");
    assert_eq!(error.code(), ErrorCode::MemoryRevisionConflict);
    let persisted = harness.read_conn(|conn| Ok(harness.store.get(conn, &first_id)?.is_some()));
    assert!(persisted);
    assert_eq!(harness.count("memory_suppressions"), 0);

    harness.forget(&first_id, 1, &token, at(2));
    let error = harness
        .db
        .write(|tx| {
            let request = ForgetRequest::new(&second_id, 1, &token);
            harness.service.forget(tx, &request, &settings(), at(3))
        })
        .expect_err("a consumed token must not authorise another forget");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    let persisted = harness.read_conn(|conn| Ok(harness.store.get(conn, &second_id)?.is_some()));
    assert!(persisted);
}

#[test]
fn forget_token_binds_evidence_epoch_and_scopes() {
    let harness = Harness::new();
    let entry = harness.note("Scoped", "scoped semantics", now());
    let id = entry_id(&entry);
    let mut request = RequestConfirmation::new("memory_forget");
    request.target_id = Some(&id);
    request.expected_revision = Some(1);
    request.binding = inflow_memory::ConfirmationBinding {
        evidence_epoch: None,
        scopes: vec!["memory:write".to_owned()],
    };
    let issued = harness
        .db
        .write(|tx| harness.service.request_confirmation(tx, &request, now()))
        .expect("issue a scoped token");
    let token = value_str(&issued, "confirmation_token").to_owned();

    let mut wrong_scopes = ForgetRequest::new(&id, 1, &token);
    wrong_scopes.binding = inflow_memory::ConfirmationBinding {
        evidence_epoch: None,
        scopes: vec!["memory:read".to_owned()],
    };
    let error = harness
        .db
        .write(|tx| {
            harness
                .service
                .forget(tx, &wrong_scopes, &settings(), at(1))
        })
        .expect_err("scope change must fail closed");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    assert!(harness.read_conn(|conn| Ok(harness.store.get(conn, &id)?.is_some())));

    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET evidence_epoch = 1 WHERE id = ?1",
            [id.as_str()],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let mut epoch_changed = ForgetRequest::new(&id, 1, &token);
    epoch_changed.binding = inflow_memory::ConfirmationBinding {
        evidence_epoch: None,
        scopes: vec!["memory:write".to_owned()],
    };
    let error = harness
        .db
        .write(|tx| {
            harness
                .service
                .forget(tx, &epoch_changed, &settings(), at(2))
        })
        .expect_err("evidence epoch change must fail closed");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET evidence_epoch = 0 WHERE id = ?1",
            [id.as_str()],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let mut correct = ForgetRequest::new(&id, 1, &token);
    correct.binding = inflow_memory::ConfirmationBinding {
        evidence_epoch: None,
        scopes: vec!["memory:write".to_owned()],
    };
    let forgotten = harness.write(|tx| harness.service.forget(tx, &correct, &settings(), at(3)));
    assert_eq!(value_str(&forgotten, "entry_id"), id);
}

#[test]
fn missing_or_corrupt_suppression_key_fails_closed() {
    let harness = Harness::new();
    let entry = harness.note("Forget me", "secret semantics", now());
    harness.forget(
        &entry_id(&entry),
        1,
        &harness.token_for(&entry_id(&entry), 1),
        at(1),
    );
    let key_file = harness.data_dir.join(SUPPRESSION_KEY_FILENAME);
    assert!(key_file.exists());
    std::fs::remove_file(&key_file).expect("remove the key");
    let error = harness
        .db
        .write(|tx| {
            let mut request =
                EntryCreate::new(MemoryKind::Note, "Unrelated", "unrelated semantics");
            request.status = MemoryStatus::Active;
            harness.service.create(tx, &request, at(2))
        })
        .expect_err("missing key must fail closed");
    assert_eq!(error.code(), ErrorCode::MemorySuppressionKeyMissing);
    assert!(
        !key_file.exists(),
        "a replacement key must never be generated"
    );
    std::fs::write(&key_file, "not-a-valid-key").expect("corrupt the key file");
    let error = harness
        .db
        .write(|tx| {
            let mut request =
                EntryCreate::new(MemoryKind::Note, "Unrelated", "unrelated semantics");
            request.status = MemoryStatus::Active;
            harness.service.create(tx, &request, at(3))
        })
        .expect_err("corrupt key must fail closed");
    assert_eq!(error.code(), ErrorCode::MemorySuppressionKeyMissing);
}

#[test]
fn repeated_forget_suppression_is_idempotent() {
    let harness = Harness::new();
    let first = harness.note("Shared memory", "same semantics", now());
    let second = harness.note("Shared memory", "same semantics", at(1));
    let first_id = entry_id(&first);
    let second_id = entry_id(&second);
    let first_forget = harness.forget(&first_id, 1, &harness.token_for(&first_id, 1), at(2));
    let second_forget = harness.forget(&second_id, 1, &harness.token_for(&second_id, 1), at(3));
    assert_eq!(
        value_str(&first_forget, "suppression_id"),
        value_str(&second_forget, "suppression_id")
    );
    assert_eq!(harness.count("memory_suppressions"), 1);
    assert_eq!(harness.count("memory_entries"), 0);
    let signature: String = harness.read_conn(|conn| {
        conn.query_row("SELECT signature FROM memory_suppressions", [], |row| {
            row.get(0)
        })
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(signature.len(), 64);
}

#[test]
fn release_is_target_bound_and_never_restores_content() {
    let harness = Harness::new();
    let first = harness.note("Release me", "first semantics", now());
    let second = harness.note("Other", "second semantics", at(1));
    let first_id = entry_id(&first);
    let second_id = entry_id(&second);
    let first_forgotten = harness.forget(&first_id, 1, &harness.token_for(&first_id, 1), at(2));
    let second_forgotten = harness.forget(&second_id, 1, &harness.token_for(&second_id, 1), at(3));
    let first_suppression = value_str(&first_forgotten, "suppression_id").to_owned();
    let second_suppression = value_str(&second_forgotten, "suppression_id").to_owned();
    let mut release = RequestConfirmation::new("memory_release_suppression");
    release.target_id = Some(&first_suppression);
    let issued = harness
        .db
        .write(|tx| harness.service.request_confirmation(tx, &release, at(4)))
        .expect("issue a release token");
    let token = value_str(&issued, "confirmation_token").to_owned();
    let wrong = ReleaseSuppression::new(&second_suppression, &token);
    let error = harness
        .db
        .write(|tx| harness.service.release_suppression(tx, &wrong, at(5)))
        .expect_err("a token must not release another suppression");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(harness.count("memory_suppressions"), 2);

    let mut cloud_release = RequestConfirmation::new("memory_release_suppression");
    cloud_release.target_id = Some(&second_suppression);
    cloud_release.audience = MemoryAudience::Cloud;
    let cloud_issued = harness
        .db
        .write(|tx| {
            harness
                .service
                .request_confirmation(tx, &cloud_release, at(6))
        })
        .expect("issue an audience-bound release token");
    let cloud_token = value_str(&cloud_issued, "confirmation_token").to_owned();
    let wrong_audience = ReleaseSuppression::new(&second_suppression, &cloud_token);
    let error = harness
        .db
        .write(|tx| {
            harness
                .service
                .release_suppression(tx, &wrong_audience, at(7))
        })
        .expect_err("audience must match");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);

    let correct = ReleaseSuppression::new(&first_suppression, &token);
    let released = harness.write(|tx| harness.service.release_suppression(tx, &correct, at(8)));
    assert_eq!(released["released"], json!(true));
    assert_eq!(harness.count("memory_suppressions"), 1);
    assert_eq!(harness.count("memory_entries"), 0);
    let error = harness
        .db
        .write(|tx| harness.service.release_suppression(tx, &correct, at(9)))
        .expect_err("released suppressions cannot be released twice");
    assert!(matches!(
        error.code(),
        ErrorCode::MemoryNotFound | ErrorCode::MemoryConfirmationRequired
    ));
    let recreated = harness.note("Release me", "first semantics", at(10));
    assert_eq!(value_str(&recreated, "status"), "active");
}

#[test]
fn demand_forget_writes_identity_suppression() {
    let harness = Harness::new();
    let filters = vec![subject_filter("tag", "work")];
    let encoded = subject_json(&filters).expect("subject json");
    let digest = subject_hash(&filters).expect("subject hash");
    let mut demand = NewEntry::new(MemoryKind::Demand, "Frequent retrieve", "derived demand");
    demand.origin = ActorKind::Rule;
    demand.is_derived = true;
    demand.intent = Some(MemoryIntent::Retrieve);
    demand.subject = filters.clone();
    demand.status = MemoryStatus::Active;
    demand.algorithm_version = Some("demand-v1".to_owned());
    let demand = harness.write(|tx| harness.store.create(tx, &demand, "rule", "promote", now()));
    let token = harness.token_for(&demand.entry_id, 1);
    harness.forget(&demand.entry_id, 1, &token, at(1));
    assert_eq!(
        harness.count("memory_suppressions"),
        1,
        "a forgotten demand writes exactly one identity suppression"
    );

    let expected = demand_suppression_signature(&harness.data_dir, "retrieve", &encoded)
        .expect("demand signature");
    let stored: i64 = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM memory_suppressions WHERE signature = ?1",
            [expected.signature.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(stored, 1);
    let suppression = SuppressionStore::new(&harness.data_dir);
    let hit = harness
        .db
        .read(|conn| suppression.check_demand_identity(conn, MemoryIntent::Retrieve, &encoded))
        .expect("identity check");
    assert!(hit.is_some());

    let identity =
        DemandIdentity::new("retrieve", "tag", None, &encoded, &digest).expect("demand identity");
    let projector = DemandProjector::new(&harness.data_dir);
    let created = harness
        .db
        .write(|tx| projector.ensure_entry(tx, &identity, at(2)))
        .expect("ensure entry");
    assert!(
        created.is_none(),
        "a forgotten demand identity must not be recreated"
    );
}

#[test]
fn audit_never_contains_forgotten_content_or_paths() {
    let harness = Harness::new();
    let path = r"C:\Users\secret\Documents\private.txt";
    let entry = harness.note("Audit title", path, now());
    let id = entry_id(&entry);
    let reference = inflow_memory::encode_ref(&inflow_memory::MemoryRef {
        entry_id: inflow_domain::ids::MemoryEntryId::parse(&id, "entry_id").expect("entry id"),
        revision: 1,
        content_hash: value_str(&entry, "content_hash").to_owned(),
        algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
    })
    .expect("ref");
    let signature_before = harness.count("memory_suppressions");
    assert_eq!(signature_before, 0);
    harness.forget(&id, 1, &harness.token_for(&id, 1), at(1));
    let allowed = AUDIT_DETAIL_KEYS
        .iter()
        .copied()
        .collect::<BTreeSet<&str>>();
    let rows = harness.read_conn(|conn| {
        let mut statement = conn
            .prepare("SELECT operation, details_json FROM memory_audit")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let values = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(values)
    });
    assert!(!rows.is_empty());
    for (operation, details_json) in rows {
        let details: Value = serde_json::from_str(&details_json).expect("details json");
        let keys = details
            .as_object()
            .expect("details object")
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert!(
            keys.is_subset(&allowed),
            "unexpected details in {operation}"
        );
        for forbidden in [
            path,
            "Audit title",
            reference.as_str(),
            "C:\\Users",
            "private.txt",
        ] {
            assert!(
                !details_json.contains(forbidden),
                "audit {operation} leaked sensitive material"
            );
        }
    }
}

#[test]
fn suppression_identity_checks_expose_only_the_suppression_id() {
    let harness = Harness::new();
    let entry = harness.note("Identity", "identity semantics", now());
    let id = entry_id(&entry);
    let forgotten = harness.forget(&id, 1, &harness.token_for(&id, 1), at(1));
    let suppression_id = value_str(&forgotten, "suppression_id").to_owned();
    let store = SuppressionStore::new(&harness.data_dir);
    let identity = SuppressionIdentity {
        kind: MemoryKind::Note,
        intent: None,
        subject_json: "[]".to_owned(),
        title: "Identity".to_owned(),
        content: "identity semantics".to_owned(),
    };
    let hit = harness
        .db
        .read(|conn| store.check(conn, &identity))
        .expect("suppression check");
    let hit = hit.expect("suppression hit");
    assert_eq!(hit.suppression_id, suppression_id);
    assert_eq!(hit.key_id.len(), 16);
    assert!(harness
        .db
        .read(|conn| store.is_suppressed(conn, &identity))
        .expect("is suppressed"));
    let error = harness
        .db
        .read(|conn| store.ensure_not_suppressed(conn, &identity))
        .expect_err("suppressed semantics");
    assert_eq!(error.code(), ErrorCode::MemorySuppressed);
}
