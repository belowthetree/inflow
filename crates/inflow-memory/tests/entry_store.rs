//! M6 T4 entry-store tests: projection + revision separation, confirmation
//! binding, protected fields, statistics refresh, one-time target-bound tokens
//! and permission epochs.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the user's real data directory.

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Transaction};

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::{ErrorCode, Result as IwResult};
use inflow_memory::{
    bump_permission_epoch, permission_epoch, subject_filter, ConfirmationBinding,
    ConfirmationConsume, ConfirmationRequest, ConfirmationService, EntryChanges, EntrySnapshot,
    EntryStore, MemoryAuditOutcome, MemoryEvidenceState, MemoryIntent, MemoryKind, MemoryStatus,
    NewEntry, DEFAULT_CONFIRMATION_TTL_SECONDS, PERMISSION_EPOCH_KEY,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

struct Harness {
    _dir: TempDataDir,
    db: Db,
    store: EntryStore,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open a fresh database");
        Self {
            _dir: dir,
            db,
            store: EntryStore,
        }
    }

    fn write<T>(&self, body: impl FnOnce(&Transaction<'_>) -> IwResult<T>) -> T {
        self.db.write(body).expect("write transaction")
    }

    fn read<T>(&self, body: impl FnOnce(&Connection) -> IwResult<T>) -> T {
        self.db.read(body).expect("read transaction")
    }

    fn create(&self, entry: NewEntry) -> EntrySnapshot {
        self.write(|tx| self.store.create(tx, &entry, "user", "create", now()))
    }

    fn note(&self, title: &str, content: &str) -> EntrySnapshot {
        let mut entry = NewEntry::new(MemoryKind::Note, title, content);
        entry.status = MemoryStatus::Active;
        self.create(entry)
    }

    fn preference(&self, title: &str) -> EntrySnapshot {
        self.create(NewEntry::new(MemoryKind::Preference, title, "concise"))
    }
}

#[test]
fn create_writes_projection_and_first_revision() {
    let harness = Harness::new();
    let entry = harness.note("Project alpha", "Ship the migration");
    assert_eq!(entry.current_revision, 1);
    assert_eq!(entry.status, MemoryStatus::Active);
    assert_eq!(entry.origin, ActorKind::User);
    assert!(!entry.is_derived);
    assert_eq!(entry.content_hash.len(), 64);
    let read_back = harness.read(|conn| harness.store.require(conn, &entry.entry_id));
    assert_eq!(read_back, entry);
    let revision = harness
        .read(|conn| harness.store.get_revision(conn, &entry.entry_id, 1))
        .expect("first revision");
    assert_eq!(revision.title, entry.title);
    let actors = harness.read(|conn| {
        let mut statement = conn
            .prepare("SELECT actor, change_reason FROM memory_entry_revisions WHERE entry_id = ?1")
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([entry.entry_id.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(rows)
    });
    assert_eq!(actors, vec![("user".to_owned(), "create".to_owned())]);
}

#[test]
fn semantic_update_bumps_revision_but_statistics_do_not() {
    let harness = Harness::new();
    let entry = harness.note("Project alpha", "Ship the migration");
    let changes = EntryChanges {
        content: Some("Ship the migration next week".to_owned()),
        ..EntryChanges::default()
    };
    let updated = harness.write(|tx| {
        harness.store.update(
            tx,
            &entry.entry_id,
            &changes,
            "user",
            "correction",
            now() + chrono::TimeDelta::minutes(1),
            Some(1),
        )
    });
    assert_eq!(updated.current_revision, 2);
    assert_ne!(updated.content_hash, entry.content_hash);
    assert!(updated.updated_at > entry.updated_at);
    harness.write(|tx| {
        harness.store.touch_statistics(
            tx,
            &entry.entry_id,
            Some(now() + chrono::TimeDelta::minutes(5)),
            None,
        )
    });
    let after = harness.read(|conn| harness.store.require(conn, &entry.entry_id));
    assert_eq!(after.current_revision, 2);
    assert_eq!(after.updated_at, updated.updated_at);
    assert_eq!(
        after.last_activity_at,
        Some(now() + chrono::TimeDelta::minutes(5))
    );
    let first = harness
        .read(|conn| harness.store.get_revision(conn, &entry.entry_id, 1))
        .expect("first revision");
    assert_eq!(first.content, entry.content);
}

#[test]
fn revision_conflict_writes_nothing() {
    let harness = Harness::new();
    let entry = harness.note("Project alpha", "content");
    let changes = EntryChanges {
        title: Some("Changed".to_owned()),
        ..EntryChanges::default()
    };
    let error = harness
        .db
        .write(|tx| {
            harness.store.update(
                tx,
                &entry.entry_id,
                &changes,
                "user",
                "correction",
                now(),
                Some(5),
            )
        })
        .expect_err("revision conflict");
    assert_eq!(error.code(), ErrorCode::MemoryRevisionConflict);
    let current = harness.read(|conn| harness.store.require(conn, &entry.entry_id));
    assert_eq!(current.title, entry.title);
    assert_eq!(current.current_revision, 1);
}

#[test]
fn confirmation_binds_revision_hash_and_evidence_epoch() {
    let harness = Harness::new();
    let entry = harness.preference("Tone");
    let confirmed = harness.write(|tx| {
        harness
            .store
            .confirm(tx, &entry.entry_id, Some(1), "user", now())
    });
    assert_eq!(confirmed.status, MemoryStatus::Active);
    assert_eq!(confirmed.current_revision, 2);
    assert!(confirmed.confirmation_is_valid());
    assert_eq!(confirmed.confirmed_revision, Some(2));
    assert_eq!(
        confirmed.confirmed_content_hash.as_deref(),
        Some(confirmed.content_hash.as_str())
    );
    let edited = harness.write(|tx| {
        let changes = EntryChanges {
            content: Some("Different preference".to_owned()),
            ..EntryChanges::default()
        };
        harness.store.update(
            tx,
            &entry.entry_id,
            &changes,
            "user",
            "correction",
            now(),
            None,
        )
    });
    assert!(!edited.confirmation_is_valid());
    let re_confirmed = harness.write(|tx| {
        harness
            .store
            .confirm(tx, &entry.entry_id, None, "user", now())
    });
    assert!(re_confirmed.confirmation_is_valid());
    let bumped = harness.write(|tx| {
        let changes = EntryChanges {
            evidence_epoch: Some(re_confirmed.evidence_epoch + 1),
            ..EntryChanges::default()
        };
        harness.store.update(
            tx,
            &entry.entry_id,
            &changes,
            "system",
            "evidence_recheck",
            now(),
            None,
        )
    });
    assert!(!bumped.confirmation_is_valid());
}

#[test]
fn reject_clears_confirmation_and_blocks_confirm() {
    let harness = Harness::new();
    let entry = harness.preference("Tone");
    harness.write(|tx| {
        harness
            .store
            .confirm(tx, &entry.entry_id, Some(1), "user", now())
    });
    let rejected = harness.write(|tx| {
        harness
            .store
            .reject(tx, &entry.entry_id, Some(2), "user", now())
    });
    assert_eq!(rejected.status, MemoryStatus::Rejected);
    assert!(rejected.user_confirmed_at.is_none());
    assert!(!rejected.confirmation_is_valid());
    let error = harness
        .db
        .write(|tx| {
            harness
                .store
                .confirm(tx, &entry.entry_id, None, "user", now())
        })
        .expect_err("rejected entries cannot be confirmed");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
}

#[test]
fn pin_creates_a_revision_but_does_not_confirm() {
    let harness = Harness::new();
    let entry = harness.note("Pin me", "content");
    let pinned = harness.write(|tx| {
        harness
            .store
            .set_pinned(tx, &entry.entry_id, true, Some(1), "user", now())
    });
    assert!(pinned.pinned);
    assert_eq!(pinned.current_revision, 2);
    assert!(!pinned.confirmation_is_valid());
}

#[test]
fn secret_and_invalid_entries_are_rejected() {
    let harness = Harness::new();
    let mut secret = NewEntry::new(MemoryKind::Note, "Secret", "content");
    secret.security_level = SecurityLevel::Secret;
    assert!(harness
        .db
        .write(|tx| harness.store.create(tx, &secret, "user", "create", now()))
        .is_err());
    let mut empty_title = NewEntry::new(MemoryKind::Note, "   ", "content");
    empty_title.status = MemoryStatus::Active;
    assert!(harness
        .db
        .write(|tx| {
            harness
                .store
                .create(tx, &empty_title, "user", "create", now())
        })
        .is_err());
    let long = "x".repeat(4_001);
    let mut too_long = NewEntry::new(MemoryKind::Note, "Title", long);
    too_long.status = MemoryStatus::Active;
    assert!(harness
        .db
        .write(|tx| harness.store.create(tx, &too_long, "user", "create", now()))
        .is_err());
}

#[test]
fn subject_and_intent_are_persisted_canonically() {
    let harness = Harness::new();
    let mut entry = NewEntry::new(MemoryKind::Demand, "Frequent retrieve", "derived");
    entry.intent = Some(MemoryIntent::Retrieve);
    entry.subject = vec![subject_filter("tag", "work")];
    entry.algorithm_version = Some("demand-v1".to_owned());
    let created = harness.create(entry);
    assert_eq!(created.intent, Some(MemoryIntent::Retrieve));
    assert_eq!(created.subject_json, r#"[{"type":"tag","value":"work"}]"#);
    assert!(created.subject_hash.is_some());
    assert_eq!(created.algorithm_version.as_deref(), Some("demand-v1"));
}

#[test]
fn missing_entry_raises_stable_error() {
    let harness = Harness::new();
    let error = harness
        .db
        .read(|conn| {
            harness
                .store
                .require(conn, "123e4567-e89b-42d3-a456-426614174000")
        })
        .expect_err("missing entry");
    assert_eq!(error.code(), ErrorCode::MemoryNotFound);
}

#[test]
fn delete_cascades_revisions() {
    let harness = Harness::new();
    let entry = harness.note("Delete me", "content");
    harness.write(|tx| harness.store.delete(tx, &entry.entry_id));
    let (current, revisions) = harness.read(|conn| {
        let current = harness.store.get(conn, &entry.entry_id)?;
        let revisions: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_entry_revisions WHERE entry_id = ?1",
                [entry.entry_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok((current, revisions))
    });
    assert!(current.is_none());
    assert_eq!(revisions, 0);
}

#[test]
fn confirmation_tokens_are_one_time_and_target_bound() {
    let harness = Harness::new();
    let service = ConfirmationService;
    let entry_id = "123e4567-e89b-42d3-a456-426614174000";
    let other_id = "123e4567-e89b-42d3-a456-426614174001";
    let issued = harness.write(|tx| {
        service.issue(
            tx,
            &ConfirmationRequest::new("memory_forget", "memory_entry")
                .with_target_id(entry_id)
                .with_expected_revision(3),
            now(),
        )
    });
    assert_eq!(
        issued.expires_at,
        now() + chrono::TimeDelta::seconds(i64::from(DEFAULT_CONFIRMATION_TTL_SECONDS))
    );
    let token = issued.token.clone();
    let reason = |consumed: ConfirmationConsume<'_>| {
        harness
            .db
            .write(|tx| service.consume(tx, &consumed, now()))
            .expect_err("token must not authorise")
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    assert_eq!(
        reason(
            ConfirmationConsume::new(&token, "memory_forget", "memory_entry")
                .with_target_id(other_id)
                .with_expected_revision(3)
        )
        .as_deref(),
        Some("target_mismatch")
    );
    let mut wrong_revision = ConfirmationConsume::new(&token, "memory_forget", "memory_entry");
    wrong_revision.target_id = Some(entry_id);
    wrong_revision.expected_revision = Some(4);
    assert_eq!(reason(wrong_revision).as_deref(), Some("revision_mismatch"));
    let mut wrong_audience = ConfirmationConsume::new(&token, "memory_forget", "memory_entry");
    wrong_audience.target_id = Some(entry_id);
    wrong_audience.expected_revision = Some(3);
    wrong_audience.audience = inflow_memory::MemoryAudience::Cloud;
    assert_eq!(reason(wrong_audience).as_deref(), Some("audience_mismatch"));
    let consumed = harness.write(|tx| {
        let mut request = ConfirmationConsume::new(&token, "memory_forget", "memory_entry");
        request.target_id = Some(entry_id);
        request.expected_revision = Some(3);
        service.consume(tx, &request, now())
    });
    assert_eq!(consumed.target_id.as_deref(), Some(entry_id));
    assert_eq!(
        reason(
            ConfirmationConsume::new(&token, "memory_forget", "memory_entry")
                .with_target_id(entry_id)
                .with_expected_revision(3)
        )
        .as_deref(),
        Some("consumed")
    );
}

#[test]
fn confirmation_action_id_is_bound() {
    let harness = Harness::new();
    let service = ConfirmationService;
    let entry_id = "123e4567-e89b-42d3-a456-426614174000";
    let issued = harness.write(|tx| {
        service.issue(
            tx,
            &ConfirmationRequest::new("memory_forget", "memory_entry")
                .with_target_id(entry_id)
                .with_expected_revision(1)
                .with_action_id("act-1"),
            now(),
        )
    });
    let error = harness
        .db
        .write(|tx| {
            service.consume(
                tx,
                &ConfirmationConsume::new(&issued.token, "memory_forget", "memory_entry")
                    .with_target_id(entry_id)
                    .with_expected_revision(1)
                    .with_action_id("act-2"),
                now(),
            )
        })
        .expect_err("action id mismatch");
    assert_eq!(
        error
            .details()
            .get("reason")
            .and_then(|value| value.as_str()),
        Some("action_mismatch")
    );
    let consumed = harness.write(|tx| {
        service.consume(
            tx,
            &ConfirmationConsume::new(&issued.token, "memory_forget", "memory_entry")
                .with_target_id(entry_id)
                .with_expected_revision(1)
                .with_action_id("act-1"),
            now(),
        )
    });
    assert_eq!(consumed.operation, "memory_forget");
}

#[test]
fn expired_confirmation_is_rejected_and_pruned() {
    let harness = Harness::new();
    let service = ConfirmationService;
    let issued = harness.write(|tx| {
        service.issue(
            tx,
            &ConfirmationRequest::new("memory_rebuild", "memory_scope")
                .with_target_id("global")
                .with_ttl_seconds(60),
            now(),
        )
    });
    let error = harness
        .db
        .write(|tx| {
            let mut request =
                ConfirmationConsume::new(&issued.token, "memory_rebuild", "memory_scope");
            request.target_id = Some("global");
            service.consume(tx, &request, now() + chrono::TimeDelta::seconds(61))
        })
        .expect_err("expired token");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(
        error
            .details()
            .get("reason")
            .and_then(|value| value.as_str()),
        Some("expired")
    );
    let pruned =
        harness.write(|tx| service.prune_expired(tx, now() + chrono::TimeDelta::seconds(61)));
    assert_eq!(pruned, 1);
}

#[test]
fn evidence_epoch_and_scopes_are_bound_into_the_token_hash() {
    let harness = Harness::new();
    let service = ConfirmationService;
    let binding = ConfirmationBinding {
        evidence_epoch: Some(2),
        scopes: vec!["memory:write".to_owned()],
    };
    let issued = harness.write(|tx| {
        service.issue(
            tx,
            &ConfirmationRequest::new("memory_forget", "memory_entry")
                .with_target_id("123e4567-e89b-42d3-a456-426614174000")
                .with_expected_revision(1)
                .with_binding(binding.clone()),
            now(),
        )
    });
    let consume = |candidate: ConfirmationBinding| {
        harness
            .db
            .write(|tx| {
                let mut request =
                    ConfirmationConsume::new(&issued.token, "memory_forget", "memory_entry");
                request.target_id = Some("123e4567-e89b-42d3-a456-426614174000");
                request.expected_revision = Some(1);
                request.binding = candidate;
                service.consume(tx, &request, now())
            })
            .map(|_| ())
    };
    assert!(consume(ConfirmationBinding {
        evidence_epoch: Some(3),
        scopes: vec!["memory:write".to_owned()],
    })
    .is_err());
    assert!(consume(ConfirmationBinding {
        evidence_epoch: Some(2),
        scopes: vec!["memory:read".to_owned()],
    })
    .is_err());
    assert!(consume(ConfirmationBinding::default()).is_err());
    consume(binding).expect("matching binding");
    assert!(consume(ConfirmationBinding {
        evidence_epoch: Some(2),
        scopes: vec!["memory:write".to_owned()],
    })
    .is_err());
}

#[test]
fn permission_epoch_and_audit_outcome_are_stable() {
    let harness = Harness::new();
    assert_eq!(harness.read(permission_epoch), 0);
    let first = harness.write(|tx| bump_permission_epoch(tx, now()));
    assert_eq!(first, 1);
    let second = harness.write(|tx| bump_permission_epoch(tx, now()));
    assert_eq!(second, 2);
    assert_eq!(harness.read(permission_epoch), 2);
    let raw = harness.read(|conn| {
        conn.query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [PERMISSION_EPOCH_KEY],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
    });
    assert_eq!(raw, "2");
    assert_eq!(MemoryAuditOutcome::Ok.as_str(), "ok");
    assert_eq!(
        MemoryAuditOutcome::NeedsConfirmation.as_str(),
        "needs_confirmation"
    );
    let mut entry = NewEntry::new(MemoryKind::Note, "Evidence", "missing");
    entry.evidence_state = MemoryEvidenceState::Missing;
    entry.cloud_policy = CloudPolicy::LocalOnly;
    let created = harness.create(entry);
    assert_eq!(created.evidence_state, MemoryEvidenceState::Missing);
    assert_eq!(
        harness.read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_entries WHERE id = ?1",
                [created.entry_id.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        }),
        1
    );
}
