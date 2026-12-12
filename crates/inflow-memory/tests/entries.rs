//! M6 T4 entry-service tests: create/update/conflict, confirm/reject/pin,
//! revision-bound refs and Unicode slicing, cloud audience, literal keyset-paged
//! find with cursor invalidation, and redacted audit rows.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`].

use std::collections::BTreeSet;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Transaction};
use serde_json::{json, Value};

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::ids::MemoryEntryId;
use inflow_domain::{ErrorCode, IwError, Result as IwResult};
use inflow_memory::{
    bump_permission_epoch, encode_ref, EntryCreate, EntryFeedback, EntryService, EntryUpdate,
    FindQuery, ForgetRequest, MemoryAudience, MemoryFeedbackAction, MemoryKind, MemoryRef,
    MemorySettings, MemoryStatus, ReadQuery, RequestConfirmation, AUDIT_DETAIL_KEYS,
    ENTRY_ALGORITHM_VERSION,
};
use inflow_storage::db::Db;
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
    db: Db,
    service: EntryService,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let data_dir = dir.path().to_path_buf();
        let db = Db::open(data_dir.join("infoworld.db")).expect("open a fresh database");
        let service = EntryService::new(&data_dir);
        Self {
            _dir: dir,
            db,
            service,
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

    fn update(&self, request: EntryUpdate<'_>, moment: DateTime<Utc>) -> Value {
        self.write(|tx| self.service.update(tx, &request, moment))
    }

    fn feedback(
        &self,
        entry_id: &str,
        action: MemoryFeedbackAction,
        revision: u32,
        moment: DateTime<Utc>,
    ) -> Value {
        let request = EntryFeedback::new(entry_id, action, revision);
        self.write(|tx| self.service.feedback(tx, &request, moment))
    }

    fn find(&self, request: FindQuery<'_>, moment: DateTime<Utc>) -> Value {
        self.write(|tx| self.service.find(tx, &request, &settings(), moment))
    }

    fn read(&self, request: ReadQuery<'_>, moment: DateTime<Utc>) -> Value {
        self.db
            .read(|conn| self.service.read(conn, &request, moment))
            .expect("read")
    }

    fn token_for(&self, entry_id: &str, revision: u32) -> String {
        let mut request = RequestConfirmation::new("memory_forget");
        request.target_id = Some(entry_id);
        request.expected_revision = Some(revision);
        let issued = self
            .db
            .write(|tx| self.service.request_confirmation(tx, &request, now()))
            .expect("issue token");
        issued["confirmation_token"]
            .as_str()
            .expect("token")
            .to_owned()
    }

    fn forget(&self, entry_id: &str, revision: u32, token: &str, moment: DateTime<Utc>) -> Value {
        let request = ForgetRequest::new(entry_id, revision, token);
        self.write(|tx| self.service.forget(tx, &request, &settings(), moment))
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

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count")
}

#[test]
fn create_update_conflict_outbox_and_audit() {
    let harness = Harness::new();
    let created = harness.create(
        {
            let mut request = EntryCreate::new(MemoryKind::Note, "Project alpha", "Ship it");
            request.status = MemoryStatus::Active;
            request
        },
        now(),
    );
    assert_eq!(value_u64(&created, "revision"), 1);
    assert_eq!(value_str(&created, "origin"), "user");
    assert_eq!(created["is_derived"], json!(false));
    assert_eq!(value_str(&created, "status"), "active");
    assert_eq!(value_str(&created, "evidence_state"), "missing");
    assert_eq!(created["pinned"], json!(false));
    let id = entry_id(&created);
    let (outbox, audit) = harness.read_conn(|conn| {
        let outbox = conn
            .query_row(
                "SELECT operation, aggregate_type, watermark_json FROM memory_outbox",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        let audit = conn
            .query_row(
                "SELECT operation, details_json FROM memory_audit ORDER BY created_at",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok((outbox, audit))
    });
    assert_eq!(outbox.0, "upsert");
    assert_eq!(outbox.1, "memory_entry");
    let watermark: Value = serde_json::from_str(&outbox.2).expect("watermark json");
    assert_eq!(watermark["entry_id"], json!(id));
    assert_eq!(watermark["revision"], json!(1));
    assert_eq!(audit.0, "entry_create");
    assert!(!audit.1.contains("Project alpha"));
    assert!(!audit.1.contains("Ship it"));

    let updated = harness.update(
        {
            let mut request = EntryUpdate::new(&id, 1);
            request.content = Some("Ship it next week");
            request
        },
        at(60),
    );
    assert_eq!(value_u64(&updated, "revision"), 2);
    assert_eq!(value_str(&updated, "content"), "Ship it next week");

    let error = harness
        .db
        .write(|tx| {
            let mut request = EntryUpdate::new(&id, 1);
            request.title = Some("Overwritten");
            harness.service.update(tx, &request, at(120))
        })
        .expect_err("revision conflict");
    assert_eq!(error.code(), ErrorCode::MemoryRevisionConflict);
    let stored = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT current_revision, title FROM memory_entries WHERE id = ?1",
            [id.as_str()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(stored, (2, "Project alpha".to_owned()));
}

#[test]
fn preference_requires_confirm_and_reject_blocks_confirm() {
    let harness = Harness::new();
    let error = harness
        .db
        .write(|tx| {
            let mut request = EntryCreate::new(MemoryKind::Preference, "Tone", "concise");
            request.status = MemoryStatus::Active;
            harness.service.create(tx, &request, now())
        })
        .expect_err("preferences cannot be created active");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);

    let preference = harness.create(
        EntryCreate::new(MemoryKind::Preference, "Tone", "concise"),
        now(),
    );
    assert_eq!(value_str(&preference, "status"), "candidate");
    assert_eq!(preference["user_confirmed_at"], Value::Null);
    let id = entry_id(&preference);
    let confirmed = harness.feedback(&id, MemoryFeedbackAction::Confirm, 1, at(1));
    assert_eq!(value_str(&confirmed, "status"), "active");
    assert!(confirmed["user_confirmed_at"].is_string());
    assert_eq!(value_u64(&confirmed, "confirmed_revision"), 2);
    assert_eq!(value_u64(&confirmed, "revision"), 2);
    let rejected = harness.feedback(&id, MemoryFeedbackAction::Reject, 2, at(2));
    assert_eq!(value_str(&rejected, "status"), "rejected");
    assert_eq!(rejected["user_confirmed_at"], Value::Null);
    assert_eq!(rejected["confirmed_revision"], Value::Null);
    let error = harness
        .db
        .write(|tx| {
            let request = EntryFeedback::new(&id, MemoryFeedbackAction::Confirm, 3);
            harness.service.feedback(tx, &request, at(3))
        })
        .expect_err("rejected entries cannot be confirmed");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    let operations = harness.read_conn(|conn| {
        let mut statement = conn
            .prepare("SELECT operation FROM memory_audit")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let values = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(values)
    });
    let mut sorted = operations;
    sorted.sort();
    assert_eq!(
        sorted,
        vec![
            "entry_confirm".to_owned(),
            "entry_create".to_owned(),
            "entry_reject".to_owned()
        ]
    );
}

#[test]
fn pin_never_confirms_reactivates_or_bypasses_suppression() {
    let harness = Harness::new();
    let preference = harness.create(
        EntryCreate::new(MemoryKind::Preference, "Tone", "concise"),
        now(),
    );
    let id = entry_id(&preference);
    let pinned = harness.feedback(&id, MemoryFeedbackAction::Pin, 1, at(1));
    assert_eq!(pinned["pinned"], json!(true));
    assert_eq!(value_str(&pinned, "status"), "candidate");
    assert_eq!(pinned["user_confirmed_at"], Value::Null);
    let confirmed = harness.feedback(&id, MemoryFeedbackAction::Confirm, 2, at(2));
    let confirmed_at = confirmed["user_confirmed_at"].clone();
    assert!(confirmed_at.is_string());
    let unpinned = harness.feedback(&id, MemoryFeedbackAction::Unpin, 3, at(3));
    assert_eq!(unpinned["pinned"], json!(false));
    assert_eq!(unpinned["user_confirmed_at"], confirmed_at);
    assert_eq!(value_u64(&unpinned, "confirmed_revision"), 4);
    assert_eq!(value_u64(&unpinned, "revision"), 4);
    let rejected = harness.feedback(&id, MemoryFeedbackAction::Reject, 4, at(4));
    assert_eq!(value_str(&rejected, "status"), "rejected");
    let repinned = harness.feedback(&id, MemoryFeedbackAction::Pin, 5, at(5));
    assert_eq!(value_str(&repinned, "status"), "rejected");
    assert_eq!(repinned["pinned"], json!(true));

    let first = harness.note("Shared memory", "same semantics", now());
    let second = harness.note("Shared memory", "same semantics", now());
    let forgotten = harness.forget(
        &entry_id(&first),
        1,
        &harness.token_for(&entry_id(&first), 1),
        at(6),
    );
    let suppression_id = value_str(&forgotten, "suppression_id").to_owned();
    let second_id = entry_id(&second);
    let error = harness
        .db
        .write(|tx| {
            let request = EntryFeedback::new(&second_id, MemoryFeedbackAction::Pin, 1);
            harness.service.feedback(tx, &request, at(7))
        })
        .expect_err("suppressed semantics cannot be pinned");
    assert_eq!(error.code(), ErrorCode::MemorySuppressed);
    assert_eq!(
        error.details()["suppression_id"].as_str(),
        Some(suppression_id.as_str())
    );
    let stored = harness.read_conn(|conn| {
        conn.query_row(
            "SELECT status, pinned FROM memory_entries WHERE id = ?1",
            [second_id.as_str()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    });
    assert_eq!(stored, ("active".to_owned(), 0));
}

#[test]
fn read_current_old_revision_and_ref_validation() {
    let harness = Harness::new();
    let created = harness.note("Revisioned", "A\u{1F600}B", now());
    let id = entry_id(&created);
    let updated = harness.update(
        {
            let mut request = EntryUpdate::new(&id, 1);
            request.content = Some("C\u{1F600}D\u{1F600}E");
            request
        },
        at(60),
    );
    let old_ref = encode_ref(&MemoryRef {
        entry_id: MemoryEntryId::parse(&id, "entry_id").expect("entry id"),
        revision: 1,
        content_hash: value_str(&created, "content_hash").to_owned(),
        algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
    })
    .expect("old ref");
    let current_ref = encode_ref(&MemoryRef {
        entry_id: MemoryEntryId::parse(&id, "entry_id").expect("entry id"),
        revision: 2,
        content_hash: value_str(&updated, "content_hash").to_owned(),
        algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
    })
    .expect("current ref");
    let old = harness.read(
        ReadQuery {
            reference: &old_ref,
            offset: 0,
            limit: 1,
            audience: MemoryAudience::Local,
        },
        at(120),
    );
    assert_eq!(old["current"], json!(false));
    assert_eq!(value_u64(&old, "revision"), 1);
    assert_eq!(value_str(&old, "content"), "A");
    assert_eq!(value_u64(&old, "next_offset"), 1);
    assert_eq!(value_u64(&old["entry"], "content_length"), 3);
    assert!(old["entry"].get("content").is_none());
    let tail = harness.read(
        ReadQuery {
            reference: &old_ref,
            offset: 1,
            limit: 2,
            audience: MemoryAudience::Local,
        },
        at(120),
    );
    assert_eq!(value_str(&tail, "content"), "\u{1F600}B");
    assert_eq!(tail["next_offset"], Value::Null);
    let current = harness.read(
        ReadQuery {
            reference: &current_ref,
            offset: 0,
            limit: 2_000,
            audience: MemoryAudience::Local,
        },
        at(120),
    );
    assert_eq!(current["current"], json!(true));
    assert_eq!(value_u64(&current, "revision"), 2);
    assert_eq!(value_str(&current, "content"), "C\u{1F600}D\u{1F600}E");

    for (reference, expected) in [
        (
            "iwmem1.not-a-valid-ref".to_owned(),
            ErrorCode::MemoryInvalidRef,
        ),
        (
            encode_ref(&MemoryRef {
                entry_id: MemoryEntryId::parse(&id, "entry_id").expect("entry id"),
                revision: 99,
                content_hash: value_str(&created, "content_hash").to_owned(),
                algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
            })
            .expect("revision 99 ref"),
            ErrorCode::MemoryInvalidRef,
        ),
        (
            encode_ref(&MemoryRef {
                entry_id: MemoryEntryId::parse(&id, "entry_id").expect("entry id"),
                revision: 1,
                content_hash: "0".repeat(64),
                algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
            })
            .expect("tampered ref"),
            ErrorCode::MemorySourceChanged,
        ),
    ] {
        let error = harness
            .db
            .read(|conn| {
                harness.service.read(
                    conn,
                    &ReadQuery {
                        reference: &reference,
                        offset: 0,
                        limit: 2_000,
                        audience: MemoryAudience::Local,
                    },
                    at(120),
                )
            })
            .expect_err("invalid ref");
        assert_eq!(error.code(), expected);
    }

    harness.forget(&id, 2, &harness.token_for(&id, 2), at(180));
    let error = harness
        .db
        .read(|conn| {
            harness.service.read(
                conn,
                &ReadQuery {
                    reference: &old_ref,
                    offset: 0,
                    limit: 2_000,
                    audience: MemoryAudience::Local,
                },
                at(240),
            )
        })
        .expect_err("forgotten entry");
    assert_eq!(error.code(), ErrorCode::MemoryNotFound);
}

#[test]
fn find_returns_refs_that_read_current_content() {
    let harness = Harness::new();
    let created = harness.note("Readable", "original text", now());
    let id = entry_id(&created);
    harness.update(
        {
            let mut request = EntryUpdate::new(&id, 1);
            request.content = Some("revised text");
            request
        },
        at(1),
    );
    let found = harness.find(
        FindQuery {
            query: Some("revised"),
            ..FindQuery::default()
        },
        at(2),
    );
    assert_eq!(value_u64(&found, "count"), 1);
    let entry = &found["entries"][0];
    assert_eq!(value_str(entry, "entry_id"), id);
    assert_eq!(value_u64(entry, "revision"), 2);
    let reference = value_str(entry, "ref").to_owned();
    assert!(reference.starts_with("iwmem1."));
    let read = harness.read(
        ReadQuery {
            reference: &reference,
            offset: 0,
            limit: 2_000,
            audience: MemoryAudience::Local,
        },
        at(3),
    );
    assert_eq!(read["current"], json!(true));
    assert_eq!(value_str(&read, "content"), "revised text");
}

#[test]
fn read_and_find_fail_closed_for_cloud_audience() {
    let harness = Harness::new();
    let cloud = harness.create(
        {
            let mut request = EntryCreate::new(MemoryKind::Note, "Cloud note", "cloud content");
            request.status = MemoryStatus::Active;
            request.cloud_policy = CloudPolicy::CloudAllowed;
            request
        },
        now(),
    );
    let private = harness.create(
        {
            let mut request = EntryCreate::new(MemoryKind::Note, "Private note", "private content");
            request.status = MemoryStatus::Active;
            request.security_level = inflow_domain::enums::SecurityLevel::Private;
            request.cloud_policy = CloudPolicy::CloudAllowed;
            request
        },
        at(1),
    );
    let local = harness.note("Local only", "local content", at(2));
    let cloud_find = harness.find(
        FindQuery {
            audience: MemoryAudience::Cloud,
            ..FindQuery::default()
        },
        at(3),
    );
    let titles = cloud_find["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| value_str(entry, "title").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(titles, vec!["Cloud note".to_owned()]);
    let local_find = harness.find(FindQuery::default(), at(3));
    assert_eq!(value_u64(&local_find, "count"), 3);
    for forbidden in [&private, &local] {
        let reference = encode_ref(&MemoryRef {
            entry_id: MemoryEntryId::parse(&entry_id(forbidden), "entry_id").expect("entry id"),
            revision: 1,
            content_hash: value_str(forbidden, "content_hash").to_owned(),
            algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
        })
        .expect("ref");
        let error = harness
            .db
            .read(|conn| {
                harness.service.read(
                    conn,
                    &ReadQuery {
                        reference: &reference,
                        offset: 0,
                        limit: 2_000,
                        audience: MemoryAudience::Cloud,
                    },
                    at(3),
                )
            })
            .expect_err("cloud read must fail closed");
        assert_eq!(error.code(), ErrorCode::MemoryNotFound);
    }
    let cloud_ref = encode_ref(&MemoryRef {
        entry_id: MemoryEntryId::parse(&entry_id(&cloud), "entry_id").expect("entry id"),
        revision: 1,
        content_hash: value_str(&cloud, "content_hash").to_owned(),
        algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
    })
    .expect("ref");
    let allowed = harness.read(
        ReadQuery {
            reference: &cloud_ref,
            offset: 0,
            limit: 2_000,
            audience: MemoryAudience::Cloud,
        },
        at(3),
    );
    assert_eq!(value_str(&allowed, "content"), "cloud content");
}

#[test]
fn find_is_case_sensitive_literal_and_pinned_first() {
    let harness = Harness::new();
    let oldest = harness.note("Alpha", "Cards", now());
    harness.note("Beta", "alpha", at(1));
    harness.note("Gamma", "alphabet", at(2));
    let pinned = harness.feedback(&entry_id(&oldest), MemoryFeedbackAction::Pin, 1, at(3));
    assert_eq!(pinned["pinned"], json!(true));
    let everything = harness.find(FindQuery::default(), at(3));
    assert_eq!(value_str(&everything["entries"][0], "title"), "Alpha");
    assert_eq!(value_u64(&everything, "count"), 3);
    let lower = harness.find(
        FindQuery {
            query: Some("alpha"),
            ..FindQuery::default()
        },
        at(3),
    );
    assert_eq!(value_u64(&lower, "count"), 2);
    let upper = harness.find(
        FindQuery {
            query: Some("ALPHA"),
            ..FindQuery::default()
        },
        at(3),
    );
    assert_eq!(value_u64(&upper, "count"), 0);
    let nothing = harness.find(
        FindQuery {
            query: Some("nothing"),
            ..FindQuery::default()
        },
        at(3),
    );
    assert_eq!(value_u64(&nothing, "count"), 0);
    assert_eq!(value_str(&nothing["coverage"], "state"), "full");
    let cloud = harness.find(
        FindQuery {
            audience: MemoryAudience::Cloud,
            ..FindQuery::default()
        },
        at(3),
    );
    assert_eq!(value_u64(&cloud, "count"), 0);
    assert_eq!(value_str(&cloud, "audience"), "cloud");
}

#[test]
fn find_pages_stably_and_rejects_changed_scope() {
    let harness = Harness::new();
    harness.note("A", "one", now());
    harness.note("B", "two", at(1));
    harness.note("C", "three", at(2));
    let first = harness.find(
        FindQuery {
            limit: 2,
            ..FindQuery::default()
        },
        at(3),
    );
    let titles = first["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| value_str(entry, "title").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(titles, vec!["C".to_owned(), "B".to_owned()]);
    assert_eq!(value_u64(&first, "count"), 2);
    assert_eq!(value_str(&first["coverage"], "state"), "partial");
    let first_cursor = value_str(&first, "cursor").to_owned();
    harness.note("D", "four", at(4));
    let second = harness.find(
        FindQuery {
            limit: 2,
            cursor: Some(&first_cursor),
            ..FindQuery::default()
        },
        at(5),
    );
    let titles = second["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| value_str(entry, "title").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(titles, vec!["A".to_owned()]);
    assert_eq!(second["cursor"], Value::Null);

    let scoped = harness.find(
        FindQuery {
            limit: 2,
            ..FindQuery::default()
        },
        at(6),
    );
    let scoped_cursor = value_str(&scoped, "cursor").to_owned();
    let other_settings = MemorySettings {
        max_context_entries: 5,
        ..MemorySettings::default()
    };
    let error = harness
        .db
        .write(|tx| {
            harness.service.find(
                tx,
                &FindQuery {
                    limit: 2,
                    cursor: Some(&scoped_cursor),
                    ..FindQuery::default()
                },
                &other_settings,
                at(6),
            )
        })
        .expect_err("settings change invalidates the cursor");
    assert_eq!(error.code(), ErrorCode::MemoryScopeChanged);
    let error = harness
        .db
        .write(|tx| {
            harness.service.find(
                tx,
                &FindQuery {
                    limit: 2,
                    cursor: Some(&scoped_cursor),
                    audience: MemoryAudience::Cloud,
                    ..FindQuery::default()
                },
                &settings(),
                at(6),
            )
        })
        .expect_err("audience change invalidates the cursor");
    assert_eq!(error.code(), ErrorCode::MemoryScopeChanged);
    harness.write(|tx| bump_permission_epoch(tx, at(7)).map(|_| ()));
    let error = harness
        .db
        .write(|tx| {
            harness.service.find(
                tx,
                &FindQuery {
                    limit: 2,
                    cursor: Some(&scoped_cursor),
                    ..FindQuery::default()
                },
                &settings(),
                at(7),
            )
        })
        .expect_err("permission epoch change invalidates the cursor");
    assert_eq!(error.code(), ErrorCode::MemoryScopeChanged);

    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_cursors SET expires_at = ?1",
            [inflow_storage::db::ts_to_micros(at(-1))],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let error = harness
        .db
        .write(|tx| {
            harness.service.find(
                tx,
                &FindQuery {
                    limit: 2,
                    cursor: Some(&scoped_cursor),
                    ..FindQuery::default()
                },
                &settings(),
                at(8),
            )
        })
        .expect_err("expired cursor");
    assert_eq!(error.code(), ErrorCode::MemoryCursorExpired);
    let missing_cursor = "123e4567-e89b-42d3-a456-426614174000";
    let error = harness
        .db
        .write(|tx| {
            harness.service.find(
                tx,
                &FindQuery {
                    limit: 2,
                    cursor: Some(missing_cursor),
                    ..FindQuery::default()
                },
                &settings(),
                at(8),
            )
        })
        .expect_err("unknown cursor");
    assert_eq!(error.code(), ErrorCode::MemoryCursorExpired);
}

#[test]
fn audit_rows_contain_only_allowlisted_metadata() {
    let harness = Harness::new();
    let created = harness.note("Secret title", "secret content", now());
    let id = entry_id(&created);
    harness.update(
        {
            let mut request = EntryUpdate::new(&id, 1);
            request.title = Some("Next title");
            request
        },
        at(1),
    );
    harness.feedback(&id, MemoryFeedbackAction::Pin, 2, at(2));
    harness.forget(&id, 3, &harness.token_for(&id, 3), at(3));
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
        assert!(!details_json.contains("Next title"));
        assert!(!details_json.contains("secret content"));
        assert!(!details_json.contains("iwmem1."));
    }
    let entries = harness.read_conn(|conn| Ok(count(conn, "memory_entries")));
    assert_eq!(entries, 0);
}

#[test]
fn agent_entries_are_forced_to_candidate_normal_and_local() {
    let harness = Harness::new();
    let created = harness.create(
        {
            let mut request = EntryCreate::new(
                MemoryKind::Preference,
                "  回答语言  ",
                "  用户偏好用中文回答  ",
            );
            request.origin = ActorKind::Agent;
            // An agent cannot ask for an unsafe status or policy: both are
            // replaced before the write.
            request.status = MemoryStatus::Active;
            request.security_level = SecurityLevel::Private;
            request.cloud_policy = CloudPolicy::CloudAllowed;
            request.actor = "agent";
            request
        },
        now(),
    );
    assert_eq!(value_str(&created, "origin"), "agent");
    assert_eq!(value_str(&created, "status"), "candidate");
    assert_eq!(value_str(&created, "security_level"), "normal");
    assert_eq!(value_str(&created, "cloud_policy"), "local_only");
    assert_eq!(created["is_derived"], json!(false));
    assert_eq!(value_u64(&created, "revision"), 1);
    assert_eq!(created["user_confirmed_at"], Value::Null);
    // Title normalisation is shared with the user path (whitespace collapsed),
    // while content keeps its internal text with the edges trimmed.
    assert_eq!(value_str(&created, "title"), "回答语言");
    assert_eq!(value_str(&created, "content"), "用户偏好用中文回答");

    // The user path is unchanged: a trusted user note may still start active.
    let note = harness.note("Project alpha", "Ship it", at(1));
    assert_eq!(value_str(&note, "status"), "active");
    assert_eq!(value_str(&note, "origin"), "user");

    let audit = harness.read_conn(|conn| {
        let mut statement = conn
            .prepare("SELECT actor, operation FROM memory_audit ORDER BY created_at, id")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(rows)
    });
    assert_eq!(
        audit,
        vec![
            ("agent".to_owned(), "entry_create".to_owned()),
            ("user".to_owned(), "entry_create".to_owned()),
        ]
    );
    let details = harness.read_conn(|conn| {
        let mut statement = conn
            .prepare("SELECT details_json FROM memory_audit")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(rows)
    });
    for row in details {
        assert!(!row.contains("回答语言"));
        assert!(!row.contains("用户偏好用中文回答"));
    }

    // A confirmed agent entry becomes active but keeps its agent origin, so the
    // context builder still trusts only the explicit confirmation.
    let id = entry_id(&created);
    let confirmed = harness.feedback(&id, MemoryFeedbackAction::Confirm, 1, at(2));
    assert_eq!(value_str(&confirmed, "status"), "active");
    assert_eq!(value_str(&confirmed, "origin"), "agent");
}

#[test]
fn agent_entries_reject_demand_kind_and_other_origins() {
    let harness = Harness::new();
    let error = harness
        .db
        .write(|tx| {
            let mut request = EntryCreate::new(MemoryKind::Demand, "Demand", "text");
            request.origin = ActorKind::Agent;
            harness.service.create(tx, &request, now())
        })
        .expect_err("an agent may not create a demand");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "kind");
    assert_eq!(error.details()["kind"], "demand");

    // T5.3b: a `rule` origin is accepted only for a candidate preference, so the
    // same origin on a note is a kind rejection rather than an origin rejection.
    let error = harness
        .db
        .write(|tx| {
            let mut request = EntryCreate::new(MemoryKind::Note, "Note", "text");
            request.origin = ActorKind::Rule;
            harness.service.create(tx, &request, now())
        })
        .expect_err("a rule may not create a note");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "kind");

    for origin in [ActorKind::System, ActorKind::Model] {
        let error = harness
            .db
            .write(|tx| {
                let mut request = EntryCreate::new(MemoryKind::Note, "Note", "text");
                request.origin = origin;
                harness.service.create(tx, &request, now())
            })
            .expect_err("only user, agent and rule entries are accepted here");
        assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
        assert_eq!(error.details()["field"], "origin");
    }
    let entries = harness.read_conn(|conn| Ok(count(conn, "memory_entries")));
    assert_eq!(entries, 0);
}

#[test]
fn derived_demand_skip_is_reported() {
    let harness = Harness::new();
    let entry = harness.create(
        {
            let mut request = EntryCreate::new(MemoryKind::Note, "Note", "text");
            request.status = MemoryStatus::Active;
            request
        },
        now(),
    );
    let id = entry_id(&entry);
    let payload = harness.write(|tx| {
        harness
            .service
            .recompute_evidence(tx, &id, &settings(), at(1))
    });
    assert_eq!(value_str(&payload, "evidence_state"), "missing");
    assert_eq!(payload["archived"], json!(false));
    assert_eq!(value_str(&payload, "status"), "active");
}
