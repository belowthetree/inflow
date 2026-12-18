//! Schema-conformance tests: the DDL is the contract every repository builds on,
//! so it gets checked directly (`PRAGMA integrity_check`, foreign keys, FTS5
//! tokenizer, reopen path, version guard).

use inflow_storage::db::Db;
use inflow_storage::schema;
use inflow_testkit::TempDataDir;

fn open_temp_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db = Db::open(&path).expect("open fresh database");
    (dir, db)
}

fn seed_one_job(db: &Db) {
    db.write(|transaction| {
        transaction
            .execute_batch(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at)
                 VALUES ('11111111-1111-4111-8111-111111111111', 'job fixture',
                         'note', 'normal', 'local_only', 1, 1, 1);
                 INSERT INTO jobs (id, item_id, type, status, priority, idempotency_key,
                                   attempts, max_attempts, subject_type, subject_id,
                                   item_revision, progress, created_at, updated_at)
                 VALUES ('22222222-2222-4222-8222-222222222222',
                         '11111111-1111-4111-8111-111111111111',
                         'parse_document', 'queued', 0, 'fixture-key', 0, 3,
                         'item', '11111111-1111-4111-8111-111111111111', 1, 0, 1, 1);",
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed one job");
}

fn downgrade_to_v1(path: &std::path::Path) {
    let connection = rusqlite::Connection::open(path).expect("raw open for downgrade");
    connection
        .execute_batch(
            "DROP TABLE IF EXISTS pipeline_logs;
             DROP TABLE IF EXISTS pipeline_stage_runs;
             DROP TABLE IF EXISTS pipeline_runs;
             DROP TABLE IF EXISTS narrative_items;
             DROP TABLE IF EXISTS narratives;
             DROP TABLE IF EXISTS item_relations;
             DROP TABLE IF EXISTS entity_embeddings;
             DROP TABLE IF EXISTS item_vectors;
             DROP TABLE IF EXISTS secrets;
             DROP TABLE IF EXISTS search_history;
             DROP TABLE IF EXISTS folder_entries;
             DROP TABLE IF EXISTS folder_snapshots;
             DROP TABLE IF EXISTS item_snapshots;
             DROP TABLE IF EXISTS watch_targets;
             DROP TABLE IF EXISTS item_links;
             DROP TABLE IF EXISTS subscription_digest_runs;
             DROP TABLE IF EXISTS subscription_digests;
             DROP TABLE IF EXISTS subscription_runs;
             DROP TABLE IF EXISTS subscription_items;
             DROP TABLE IF EXISTS subscriptions;
             DROP TABLE locks;
             PRAGMA user_version = 1;",
        )
        .expect("drop v2..v10 additions and restore version 1");
}

fn persisted_version(db: &Db) -> i32 {
    db.read(|connection| {
        connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
    })
    .expect("read persisted schema version")
}

#[test]
fn fresh_database_creates_every_expected_table() {
    let (_dir, db) = open_temp_db();
    assert_eq!(db.schema_version(), 17);
    assert_eq!(db.fts_tokenizer(), "trigram");

    let existing: Vec<String> = db
        .read(|connection| {
            let mut statement = connection
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            let mut names = Vec::new();
            for row in rows {
                names
                    .push(row.map_err(|error| inflow_domain::IwError::storage(error.to_string()))?);
            }
            Ok(names)
        })
        .expect("list tables");

    for table in schema::TABLES {
        assert!(
            existing.iter().any(|name| name == table),
            "missing table {table}; have {existing:?}"
        );
    }
    for internal in ["schema_migrations", "job_metadata"] {
        assert!(
            !existing.iter().any(|name| name == internal),
            "{internal} must not exist in the v1 schema"
        );
    }
}

#[test]
fn fresh_database_passes_integrity_and_foreign_key_checks() {
    let (_dir, db) = open_temp_db();
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn pipeline_relations_and_narratives_enforce_graph_invariants() {
    let (_dir, db) = open_temp_db();
    seed_one_job(&db);
    db.write(|transaction| {
        transaction
            .execute_batch(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at)
             VALUES ('33333333-3333-4333-8333-333333333333', 'second', 'note',
                     'normal', 'local_only', 1, 2, 2);
             INSERT INTO jobs (id, item_id, type, status, priority, idempotency_key,
                               attempts, max_attempts, subject_type, subject_id,
                               item_revision, progress, created_at, updated_at)
             VALUES ('44444444-4444-4444-8444-444444444444',
                     '11111111-1111-4111-8111-111111111111',
                     'process_pipeline', 'running', 0, 'pipeline-fixture', 1, 3,
                     'item', '11111111-1111-4111-8111-111111111111', 1, 0, 3, 3);
             INSERT INTO pipeline_runs (job_id, item_id, input_revision, status,
                                        settings_json, created_at, updated_at, started_at)
             VALUES ('44444444-4444-4444-8444-444444444444',
                     '11111111-1111-4111-8111-111111111111', 1, 'running', '{}', 3, 3, 3);
             INSERT INTO pipeline_stage_runs (id, job_id, stage_id, attempt, ordinal,
                                              status, created_at, started_at)
             VALUES ('55555555-5555-4555-8555-555555555555',
                     '44444444-4444-4444-8444-444444444444',
                     'semantic_classification', 1, 10, 'running', 3, 3);
             INSERT INTO pipeline_logs (job_id, stage_run_id, attempt, level, event,
                                        message, created_at)
             VALUES ('44444444-4444-4444-8444-444444444444',
                     '55555555-5555-4555-8555-555555555555', 1, 'info',
                     'stage_started', 'started', 3);
             INSERT INTO item_relations (id, from_item_id, to_item_id, score,
                                         source_revision, created_at, updated_at)
             VALUES ('66666666-6666-4666-8666-666666666666',
                     '11111111-1111-4111-8111-111111111111',
                     '33333333-3333-4333-8333-333333333333', 0.4, 1, 3, 3);
             INSERT INTO narratives (id, title, purpose_key, purpose, summary,
                                     created_at, updated_at)
             VALUES ('77777777-7777-4777-8777-777777777777',
                     '项目', 'project', '项目用途', '开发中', 3, 3),
                    ('88888888-8888-4888-8888-888888888888',
                     '旅行', 'travel', '旅游计划', '候选', 3, 3);
             INSERT INTO narrative_items (narrative_id, item_id, added_at)
             VALUES ('77777777-7777-4777-8777-777777777777',
                     '11111111-1111-4111-8111-111111111111', 3),
                    ('77777777-7777-4777-8777-777777777777',
                     '33333333-3333-4333-8333-333333333333', 3),
                    ('88888888-8888-4888-8888-888888888888',
                     '11111111-1111-4111-8111-111111111111', 3);",
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed pipeline graph");

    let memberships: i64 = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM narrative_items
             WHERE item_id = '11111111-1111-4111-8111-111111111111'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("one item belongs to two narratives");
    assert_eq!(memberships, 2);

    for invalid in [
        "INSERT INTO item_relations (id, from_item_id, to_item_id, score,
                                    source_revision, created_at, updated_at)
         VALUES ('99999999-9999-4999-8999-999999999999',
                 '33333333-3333-4333-8333-333333333333',
                 '11111111-1111-4111-8111-111111111111', 0.4, 1, 4, 4)",
        "INSERT INTO item_relations (id, from_item_id, to_item_id, score,
                                    source_revision, created_at, updated_at)
         VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
                 '11111111-1111-4111-8111-111111111111',
                 '11111111-1111-4111-8111-111111111111', 0.4, 1, 4, 4)",
    ] {
        let error = db
            .write(|transaction| {
                transaction
                    .execute_batch(invalid)
                    .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
                Ok(())
            })
            .expect_err("reversed/self relation must be rejected");
        assert_eq!(error.code(), inflow_domain::ErrorCode::StorageError);
    }

    db.write(|transaction| {
        transaction
            .execute(
                "DELETE FROM items WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete first item");
    let counts: (i64, i64, i64, i64) = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM pipeline_runs),
                    (SELECT COUNT(*) FROM item_relations),
                    (SELECT COUNT(*) FROM narrative_items),
                    (SELECT COUNT(*) FROM narrative_items
                     WHERE narrative_id = '77777777-7777-4777-8777-777777777777')",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("cascades");
    assert_eq!(counts, (0, 0, 1, 1));
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn wal_mode_is_enabled_on_the_writer() {
    let (_dir, db) = open_temp_db();
    let mode: String = db
        .read(|connection| {
            connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("journal mode");
    // A read-only connection reports the database-wide mode as well.
    assert_eq!(mode.to_lowercase(), "wal");
}

#[test]
fn reopening_an_existing_database_is_a_no_op() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("first open");
        assert_eq!(db.schema_version(), 17);
    }
    let db = Db::open(&path).expect("reopen");
    assert_eq!(db.schema_version(), 17);
    assert!(
        db.read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM app_metadata WHERE key = 'fts_tokenizer'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("metadata")
            == 1
    );
}

#[test]
fn a_newer_schema_version_is_rejected() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create");
        drop(db);
    }
    // Simulate a database written by a future release.
    {
        let connection = rusqlite::Connection::open(&path).expect("raw open");
        connection
            .execute_batch("PRAGMA user_version = 99")
            .expect("bump version");
    }
    let error = Db::open(&path).expect_err("must reject a newer schema");
    assert_eq!(error.code(), inflow_domain::ErrorCode::SchemaError);
    assert_eq!(error.details()["database_version"], 99);
}

#[test]
fn schema_v1_upgrade_preserves_jobs_and_creates_later_tables() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create the current schema first");
        seed_one_job(&db);
        downgrade_to_v1(&path);
    }

    let db = Db::open(&path).expect("migrate v1 to the current version");
    assert_eq!(persisted_version(&db), 17);
    let (jobs, locks): (i64, i64) = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM jobs), \
                     (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'locks')",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("jobs and locks after migration");
    assert_eq!((jobs, locks), (1, 1));
    let additions: i64 = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                     WHERE type = 'table' AND (
                         name LIKE 'pipeline_%' OR name IN (
                             'item_relations', 'narratives', 'narrative_items',
                             'entity_embeddings', 'item_vectors', 'secrets', 'search_history',
                             'folder_snapshots', 'folder_entries', 'item_snapshots'
                         )
                     )",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("v2..v9 tables after migration");
    assert_eq!(additions, 13);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn concurrent_v1_openers_migrate_idempotently() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create the current schema first");
        seed_one_job(&db);
        downgrade_to_v1(&path);
    }

    let mut workers = Vec::new();
    for _ in 0..3 {
        let path = path.clone();
        workers.push(std::thread::spawn(move || Db::open(path).map(drop)));
    }
    for worker in workers {
        worker
            .join()
            .expect("opener thread")
            .expect("concurrent migration must succeed");
    }
    let db = Db::open(&path).expect("open migrated database");
    assert_eq!(persisted_version(&db), 17);
    let jobs: i64 = db
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("jobs after concurrent migration");
    assert_eq!(jobs, 1);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn a_failed_v1_upgrade_rolls_back_the_version_and_keeps_jobs() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create the current schema first");
        seed_one_job(&db);
        downgrade_to_v1(&path);
        // An object with the lock table's name but the wrong kind makes the
        // migration fail deterministically before it can commit user_version=2.
        let connection = rusqlite::Connection::open(&path).expect("raw open");
        connection
            .execute_batch("CREATE VIEW locks AS SELECT 1 AS dummy")
            .expect("install the migration blocker");
    }

    let error = Db::open(&path).expect_err("the conflicting view must abort migration");
    assert_eq!(error.code(), inflow_domain::ErrorCode::StorageError);
    let connection = rusqlite::Connection::open(&path).expect("inspect rollback");
    let version: i32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version after rollback");
    let jobs: i64 = connection
        .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
        .expect("jobs after rollback");
    assert_eq!((version, jobs), (1, 1));
}

#[test]
fn jobs_type_check_lists_every_known_job_type() {
    let (_dir, db) = open_temp_db();
    let ddl: String = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'jobs'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("jobs table DDL");

    // Cut the interval that spans both `type NOT IN (...)` CHECK clauses of the
    // jobs table: the first opens the item-job rule, the second closes the
    // memory-job rule, and the `NOT (subject_type = ...)` CHECK behind it is the
    // next, unrelated constraint. A containment gate only: the DDL itself stays
    // the contract.
    let start = ddl
        .find("type NOT IN")
        .expect("jobs table must constrain `type`");
    let end = ddl[start..]
        .find("NOT (subject_type")
        .map(|offset| start + offset)
        .expect("the subject_type CHECK must follow the type rules");
    let type_rules = &ddl[start..end];
    assert!(type_rules.contains("subject_type = 'item'"));
    assert!(type_rules.contains("subject_type = 'memory_global'"));

    for spec in inflow_domain::enums::JOB_TYPE_SPECS {
        let wire = format!("'{}'", spec.job_type.as_str());
        assert!(
            type_rules.contains(&wire),
            "jobs.type CHECK must list the {:?} wire name {wire}; got {type_rules}",
            spec.job_type
        );
    }
}

#[test]
fn chunks_fts_uses_the_trigram_tokenizer_and_matches_chinese() {
    let (_dir, db) = open_temp_db();
    // Populate the virtual table directly: chunk inserts belong to the index
    // manager, but the tokenizer behaviour is a schema property.
    db.write(|transaction| {
        transaction
            .execute_batch(
                "INSERT INTO chunks_fts(chunk_id, item_id, generation, title, body)
                 VALUES ('c1', 'i1', 1, '标题', '本地面向个人的知识库支持中文全文检索');",
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed fts");

    let short = db
        .read(|connection| {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH '知识'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(count)
        })
        .expect("short match");
    // S6: trigram cannot answer queries shorter than three characters. This is
    // the documented reason the search layer falls back to LIKE.
    assert_eq!(short, 0, "trigram must not match 2-char queries");

    let long = db
        .read(|connection| {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH '知识库'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(count)
        })
        .expect("long match");
    assert_eq!(long, 1, "trigram must match 3+ char queries");
}

#[test]
fn documents_fts_also_matches_chinese() {
    let (_dir, db) = open_temp_db();
    db.write(|transaction| {
        transaction
            .execute_batch(
                "INSERT INTO documents_fts(document_id, item_id, title, body)
                 VALUES ('d1', 'i1', '标题', '索引代际决定检索可见的数据版本');",
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed documents fts");
    let hit = db
        .read(|connection| {
            let value: String = connection
                .query_row(
                    "SELECT document_id FROM documents_fts WHERE documents_fts MATCH '索引代际'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(value)
        })
        .expect("match documents");
    assert_eq!(hit, "d1");
}

#[test]
fn timestamps_are_stored_as_integer_microseconds() {
    let (_dir, db) = open_temp_db();
    let now = chrono::Utc::now();
    let micros = inflow_storage::db::ts_to_micros(now);
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at)
                 VALUES (?1, ?2, 'note', 'normal', 'local_only', 1, ?3, ?3)",
                rusqlite::params!["11111111-1111-4111-8111-111111111111", "标题", micros],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert item");

    let stored: (String, i64) = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT typeof(created_at), created_at FROM items",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("read item");
    assert_eq!(stored.0, "integer");
    assert_eq!(stored.1, micros);
}

#[test]
fn deleting_an_item_cascades_to_sources_and_documents() {
    let (_dir, db) = open_temp_db();
    let item_id = "22222222-2222-4222-8222-222222222222";
    db.write(|transaction| {
        transaction
            .execute_batch(&format!(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at)
                 VALUES ('{item_id}', 't', 'note', 'normal', 'local_only', 1, 1, 1);
                 INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at)
                 VALUES ('33333333-3333-4333-8333-333333333333', '{item_id}', 'text', 'inline', 1);
                 INSERT INTO documents (id, item_id, revision, canonical_text, parser_id,
                                        parser_version, content_hash, created_at)
                 VALUES ('44444444-4444-4444-8444-444444444444', '{item_id}', 1, 'x', 'text', '1',
                         'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 1);"
            ))
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed");

    db.write(|transaction| {
        transaction
            .execute("DELETE FROM items WHERE id = ?1", [item_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete");

    let counts: (i64, i64) = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM sources), (SELECT COUNT(*) FROM documents)",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("counts");
    assert_eq!(counts, (0, 0), "ON DELETE CASCADE must clean up children");
}

#[test]
fn v6_to_v7_migration_backfills_agent_sessions_and_adds_presentation_column() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create initial db");
        db.write(|tx| {
            tx.execute(
                "INSERT INTO agent_sessions(session_id, title, created_at, updated_at)
                 VALUES ('session-legacy-1', '预算审批流程', 1000, 2000)",
                [],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("seed legacy session");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(
            "DROP TABLE IF EXISTS search_history;
             PRAGMA user_version = 6;",
        )
        .expect("simulate v6 db");
    }

    let db = Db::open(&path).expect("reopen triggers v6->v7+ migration");
    assert_eq!(persisted_version(&db), 17);

    let page = db
        .read(|conn| inflow_storage::search_history::list_page(conn, None, 20, 0))
        .expect("list backfilled history");
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].query, "预算审批流程");
    assert_eq!(
        page.entries[0].session_id.as_deref(),
        Some("session-legacy-1")
    );
    assert_eq!(
        page.entries[0].kind,
        inflow_storage::search_history::SearchHistoryKind::Agent
    );
}

#[test]
fn v7_to_v8_migration_creates_folder_tables_and_cascades_on_item_delete() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(
            "DROP TABLE IF EXISTS folder_entries;
             DROP TABLE IF EXISTS folder_snapshots;
             PRAGMA user_version = 7;",
        )
        .expect("simulate v7 db");
    }

    let db = Db::open(&path).expect("reopen triggers v7->v8 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let item_id = "22222222-2222-4222-8222-222222222222";
    db.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at, format)
             VALUES ('{item_id}', 'folder', 'folder', 'normal', 'cloud_allowed', 1, 1, 1, 'folder');
             INSERT INTO folder_snapshots (
                 id, item_id, revision, root_path, fingerprint, folder_kind, scan_status, scanned_at
             ) VALUES (
                 '33333333-3333-4333-8333-333333333333', '{item_id}', 1, 'E:/demo',
                 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                 'mixed', 'complete', 1
             );
             INSERT INTO folder_entries (
                 id, snapshot_id, item_id, relative_path, parent_path, name,
                 entry_kind, format_family
             ) VALUES (
                 '44444444-4444-4444-8444-444444444444',
                 '33333333-3333-4333-8333-333333333333',
                 '{item_id}', 'README.md', '', 'README.md', 'file', 'doc'
             );"
        ))
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed folder snapshot");

    db.write(|tx| {
        tx.execute("DELETE FROM items WHERE id = ?1", [item_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete folder item");

    let counts: (i64, i64) = db
        .read(|conn| {
            conn.query_row(
                "SELECT (SELECT COUNT(*) FROM folder_snapshots), (SELECT COUNT(*) FROM folder_entries)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("cascade counts");
    assert_eq!(counts, (0, 0));
}

#[test]
fn v8_to_v9_migration_creates_item_snapshots_table_and_cascades_on_item_delete() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(
            "DROP TABLE IF EXISTS item_snapshots;
             PRAGMA user_version = 8;",
        )
        .expect("simulate v8 db");
    }

    let db = Db::open(&path).expect("reopen triggers v8->v9 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let item_id = "55555555-5555-4555-8555-555555555555";
    let sha = "a".repeat(64);
    let key = format!("aa/aa/{sha}");
    db.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at, format)
             VALUES ('{item_id}', 'hero.fbx', 'model_3d', 'normal', 'local_only', 1, 1, 1, 'model_3d');
             INSERT INTO item_snapshots (
                 id, item_id, revision, role, kind, object_key, sha256,
                 mime_type, width, height, size_bytes, meta_json, created_at
             ) VALUES (
                 '66666666-6666-4666-8666-666666666666', '{item_id}', 1, 'primary', 'model_3d',
                 '{key}', '{sha}', 'image/png', 640, 640, 2048, '{{}}', 1
             );"
        ))
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed model snapshot");

    db.write(|tx| {
        tx.execute("DELETE FROM items WHERE id = ?1", [item_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete item");

    let count: i64 = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM item_snapshots", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count snapshots");
    assert_eq!(count, 0);
}

#[test]
fn v9_to_v10_migration_creates_and_backfills_watch_targets_and_cascades_on_delete() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    let file_item = "77777777-7777-4777-8777-777777777777";
    let folder_item = "88888888-8888-4888-8888-888888888888";
    let sha = "b".repeat(64);
    let fp = "c".repeat(64);
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS watch_targets;
             INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at, format)
             VALUES ('{file_item}', 'notes.md', 'document', 'normal', 'local_only', 1, 10, 10, 'markdown'),
                    ('{folder_item}', 'proj', 'folder', 'normal', 'cloud_allowed', 1, 20, 20, 'folder');
             INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at)
             VALUES ('77777777-7777-4777-8777-777777777771', '{file_item}', 'file', 'E:/docs/notes.md', 10),
                    ('88888888-8888-4888-8888-888888888881', '{folder_item}', 'folder', 'E:/proj', 20);
             INSERT INTO assets (id, item_id, storage_mode, object_key, original_name, mime_type, size_bytes, sha256, created_at)
             VALUES ('77777777-7777-4777-8777-777777777772', '{file_item}', 'reference', NULL, 'notes.md', 'text/markdown', 42, '{sha}', 10);
             INSERT INTO folder_snapshots (id, item_id, revision, root_path, fingerprint, folder_kind, scan_status, scanned_at)
             VALUES ('88888888-8888-4888-8888-888888888882', '{folder_item}', 1, 'E:/proj', '{fp}', 'code_repo', 'complete', 20);
             PRAGMA user_version = 9;"
        ))
        .expect("simulate v9 db with existing file and folder items");
    }

    let db = Db::open(&path).expect("reopen triggers v9->v10 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let targets = db
        .read(inflow_storage::watch::list_active_watch_targets)
        .expect("list backfilled targets");
    assert_eq!(targets.len(), 2);
    let file_target = targets
        .iter()
        .find(|t| t.record.item_id.to_string() == file_item)
        .expect("file target backfilled");
    assert_eq!(
        file_target.record.target_kind,
        inflow_storage::watch::WatchTargetKind::File
    );
    assert_eq!(file_target.record.canonical_path, "E:/docs/notes.md");
    assert_eq!(file_target.record.last_size_bytes, Some(42));
    assert_eq!(
        file_target.record.last_sha256.as_deref(),
        Some(sha.as_str())
    );

    let folder_target = targets
        .iter()
        .find(|t| t.record.item_id.to_string() == folder_item)
        .expect("folder target backfilled");
    assert_eq!(
        folder_target.record.target_kind,
        inflow_storage::watch::WatchTargetKind::Folder
    );
    assert_eq!(
        folder_target.record.last_fingerprint.as_deref(),
        Some(fp.as_str())
    );

    db.write(|tx| {
        tx.execute("DELETE FROM items WHERE id = ?1", [file_item])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete item");
    let remaining = db
        .read(inflow_storage::watch::list_active_watch_targets)
        .expect("remaining");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].record.item_id.to_string(), folder_item);
}

#[test]
fn v10_to_v11_migration_widens_narrative_purpose_limit_and_preserves_memberships() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    let item_id = "99999999-9999-4999-8999-999999999999";
    let narrative_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let extra_narrative_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let max_narrative_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    let too_long_narrative_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE narratives;
             CREATE TABLE narratives (
                 id TEXT PRIMARY KEY NOT NULL,
                 title TEXT NOT NULL,
                 purpose_key TEXT NOT NULL,
                 purpose TEXT NOT NULL,
                 summary TEXT NOT NULL,
                 status TEXT NOT NULL DEFAULT 'active',
                 origin TEXT NOT NULL DEFAULT 'agent',
                 algorithm_version INTEGER NOT NULL DEFAULT 1,
                 revision INTEGER NOT NULL DEFAULT 1,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 CHECK (length(id) = 36),
                 CHECK (length(title) BETWEEN 1 AND 200),
                 CHECK (length(purpose_key) BETWEEN 1 AND 100),
                 CHECK (length(purpose) BETWEEN 1 AND 500),
                 CHECK (status IN ('active', 'stale')),
                 CHECK (origin IN ('agent', 'user')),
                 CHECK (algorithm_version > 0),
                 CHECK (revision > 0)
             );
             CREATE INDEX idx_narratives_updated ON narratives(updated_at DESC, id);
             PRAGMA foreign_keys = ON;
             INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at)
             VALUES ('{item_id}', 'v10 item', 'note', 'normal', 'local_only', 1, 10, 10);
             INSERT INTO narratives (id, title, purpose_key, purpose, summary,
                                     created_at, updated_at)
             VALUES ('{narrative_id}', '旧叙事', 'legacy', '原有用途说明', '原有摘要', 10, 10);
             INSERT INTO narrative_items (narrative_id, item_id, added_at)
             VALUES ('{narrative_id}', '{item_id}', 10);
             PRAGMA user_version = 10;"
        ))
        .expect("simulate v10 db with 500-char narratives constraint");

        let v10_purpose = "p".repeat(600);
        let err = conn
            .execute(
                "INSERT INTO narratives (id, title, purpose_key, purpose, summary, created_at, updated_at)
                 VALUES (?1, '超长', 'long', ?2, '', 11, 11)",
                rusqlite::params![extra_narrative_id, v10_purpose],
            )
            .expect_err("v10 schema must reject 600-char purpose");
        assert!(err.to_string().contains("CHECK constraint failed"), "{err}");
    }

    let db = Db::open(&path).expect("reopen triggers v10->v11 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let fk_enabled: i64 = db
        .read(|conn| {
            conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("check foreign_keys pragma");
    assert_eq!(fk_enabled, 1, "PRAGMA foreign_keys must stay enabled");

    let preserved: (String, i64) = db
        .read(|conn| {
            conn.query_row(
                "SELECT n.purpose, COUNT(ni.item_id)
                 FROM narratives n
                 JOIN narrative_items ni ON ni.narrative_id = n.id
                 WHERE n.id = ?1
                 GROUP BY n.id",
                [narrative_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("existing narrative and membership preserved");
    assert_eq!(preserved, ("原有用途说明".to_owned(), 1));

    let purpose_2000 = "p".repeat(2000);
    let purpose_10000 = "q".repeat(10_000);
    let purpose_10001 = "r".repeat(10_001);

    db.write(|tx| {
        tx.execute(
            "INSERT INTO narratives (id, title, purpose_key, purpose, summary, created_at, updated_at)
             VALUES (?1, '两千字', 'p2k', ?2, '摘要', 12, 12)",
            rusqlite::params![extra_narrative_id, purpose_2000],
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        tx.execute(
            "INSERT INTO narratives (id, title, purpose_key, purpose, summary, created_at, updated_at)
             VALUES (?1, '一万字', 'p10k', ?2, '摘要', 13, 13)",
            rusqlite::params![max_narrative_id, purpose_10000],
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("v11 schema accepts 2000 and 10000 char purpose");

    let err = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO narratives (id, title, purpose_key, purpose, summary, created_at, updated_at)
                 VALUES (?1, '超限', 'p10k1', ?2, '摘要', 14, 14)",
                rusqlite::params![too_long_narrative_id, purpose_10001],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect_err("v11 schema must reject 10001-char purpose");
    assert_eq!(err.code(), inflow_domain::ErrorCode::StorageError);

    db.write(|tx| {
        tx.execute("DELETE FROM narratives WHERE id = ?1", [narrative_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete narrative");
    let remaining_members: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM narrative_items WHERE narrative_id = ?1",
                [narrative_id],
                |row| row.get(0),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count memberships after narrative delete");
    assert_eq!(
        remaining_members, 0,
        "ON DELETE CASCADE on narrative_items must remain active after table rebuild"
    );
}

#[test]
fn v11_to_v12_migration_creates_item_links_and_cascades_on_delete() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(
            "DROP TABLE IF EXISTS item_links;
             PRAGMA user_version = 11;",
        )
        .expect("simulate v11 db");
    }

    let db = Db::open(&path).expect("reopen triggers v11->v12 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let parent_id = "11111111-1111-4111-8111-111111111111";
    let child_id = "22222222-2222-4222-8222-222222222222";
    let link_id = "33333333-3333-4333-8333-333333333333";
    db.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at, format)
             VALUES ('{parent_id}', 'note', 'note', 'normal', 'cloud_allowed', 1, 1, 1, 'text'),
                    ('{child_id}', 'example.com', 'webpage', 'normal', 'cloud_allowed', 1, 1, 1, 'webpage');
             INSERT INTO item_links (id, parent_item_id, child_item_id, url, ordinal, created_at)
             VALUES ('{link_id}', '{parent_id}', '{child_id}', 'https://example.com', 0, 1);"
        ))
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed parent/child items and link");

    // Deleting child cascades out the link row.
    db.write(|tx| {
        tx.execute("DELETE FROM items WHERE id = ?1", [child_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete child item");

    let count_after_child_delete: i64 = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM item_links", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count links after child delete");
    assert_eq!(count_after_child_delete, 0);

    // Re-insert child + link, then deleting parent also cascades out the link row.
    db.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at, format)
             VALUES ('{child_id}', 'example.com', 'webpage', 'normal', 'cloud_allowed', 1, 1, 1, 'webpage');
             INSERT INTO item_links (id, parent_item_id, child_item_id, url, ordinal, created_at)
             VALUES ('{link_id}', '{parent_id}', '{child_id}', 'https://example.com', 0, 1);"
        ))
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("re-seed child and link");

    db.write(|tx| {
        tx.execute("DELETE FROM items WHERE id = ?1", [parent_id])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete parent item");

    let count_after_parent_delete: i64 = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM item_links", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count links after parent delete");
    assert_eq!(count_after_parent_delete, 0);
}

#[test]
fn v12_to_v13_migration_adds_item_vector_source_revision_and_stage_fingerprint() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }

    let item_id = "11111111-1111-4111-8111-111111111111";
    let doc_id = "22222222-2222-4222-8222-222222222222";
    let chunk_id = "33333333-3333-4333-8333-333333333333";
    let job_id = "44444444-4444-4444-8444-444444444444";
    let stage_run_id = "55555555-5555-4555-8555-555555555555";
    let hash = "a".repeat(64);
    let blob = inflow_storage::vectors::vector_to_blob(&[1.0, 0.0, 0.0]);
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS item_vectors;
             CREATE TABLE item_vectors (
                 item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                 text_hash TEXT NOT NULL,
                 provider_id TEXT NOT NULL,
                 model TEXT NOT NULL,
                 dimensions INTEGER NOT NULL,
                 vector BLOB NOT NULL,
                 updated_at INTEGER NOT NULL,
                 CHECK (length(item_id) = 36),
                 CHECK (length(text_hash) = 64),
                 CHECK (dimensions > 0),
                 CHECK (length(vector) = dimensions * 4)
             );
             CREATE INDEX idx_item_vectors_identity
                 ON item_vectors(provider_id, model, dimensions);
             DROP TABLE IF EXISTS pipeline_stage_runs;
             CREATE TABLE pipeline_stage_runs (
                 id TEXT PRIMARY KEY NOT NULL,
                 job_id TEXT NOT NULL REFERENCES pipeline_runs(job_id) ON DELETE CASCADE,
                 stage_id TEXT NOT NULL,
                 attempt INTEGER NOT NULL,
                 ordinal INTEGER NOT NULL,
                 status TEXT NOT NULL,
                 decision TEXT,
                 result_json TEXT NOT NULL DEFAULT '{{}}',
                 error_code TEXT,
                 error_message TEXT,
                 started_at INTEGER,
                 finished_at INTEGER,
                 duration_ms INTEGER,
                 created_at INTEGER NOT NULL,
                 CHECK (length(id) = 36),
                 CHECK (length(stage_id) BETWEEN 1 AND 100),
                 CHECK (attempt > 0),
                 CHECK (ordinal >= 0),
                 CHECK (status IN ('running', 'succeeded', 'skipped', 'failed', 'interrupted')),
                 CHECK (decision IS NULL OR decision IN ('continue', 'skip', 'stop')),
                 CHECK (json_valid(result_json)),
                 CHECK (duration_ms IS NULL OR duration_ms >= 0),
                 UNIQUE(job_id, stage_id, attempt)
             );
             CREATE INDEX idx_pipeline_stage_runs_job
                 ON pipeline_stage_runs(job_id, attempt, ordinal, id);
             PRAGMA foreign_keys = ON;
             INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                current_revision, created_at, updated_at)
             VALUES ('{item_id}', 'v12 item', 'note', 'normal', 'cloud_allowed', 3, 1, 1);
             INSERT INTO index_generations (generation, chunker_version, status, document_count, chunk_count, created_at)
             VALUES (1, 'v1', 'ready', 1, 1, 1);
             INSERT INTO embedding_generations (generation, index_generation, provider_id, model, dimensions, status, chunk_count, created_at)
             VALUES (1, 1, 'fake', 'fake-v1', 3, 'ready', 1, 1);
             INSERT INTO documents (id, item_id, revision, canonical_text, parser_id, parser_version, content_hash, created_at)
             VALUES ('{doc_id}', '{item_id}', 3, 'body', 'text', '1', '{hash}', 1);
             INSERT INTO chunks (id, document_id, item_id, revision, generation, ordinal, content, content_hash, char_start, char_end, chunker_version, created_at)
             VALUES ('{chunk_id}', '{doc_id}', '{item_id}', 3, 1, 0, 'body', '{hash}', 0, 4, 'v1', 1);
             INSERT INTO jobs (id, item_id, type, status, priority, idempotency_key, attempts, max_attempts, subject_type, subject_id, item_revision, progress, created_at, updated_at)
             VALUES ('{job_id}', '{item_id}', 'process_pipeline', 'running', 0, 'k1', 1, 3, 'item', '{item_id}', 3, 0, 1, 1);
             INSERT INTO pipeline_runs (job_id, item_id, input_revision, status, settings_json, created_at, updated_at)
             VALUES ('{job_id}', '{item_id}', 3, 'running', '{{}}', 1, 1);
             INSERT INTO pipeline_stage_runs (id, job_id, stage_id, attempt, ordinal, status, created_at)
             VALUES ('{stage_run_id}', '{job_id}', 'semantic_classification', 1, 10, 'succeeded', 1);"
        ))
        .expect("simulate v12 tables");
        conn.execute(
            "INSERT INTO item_vectors (item_id, text_hash, provider_id, model, dimensions, vector, updated_at)
             VALUES (?1, ?2, 'fake', 'fake-v1', 3, ?3, 1)",
            rusqlite::params![item_id, hash, blob],
        )
        .expect("seed v12 item_vector");
        conn.execute(
            "INSERT INTO chunk_embeddings (chunk_id, generation, item_id, dimensions, vector, content_hash, created_at)
             VALUES (?1, 1, ?2, 3, ?3, ?4, 1)",
            rusqlite::params![chunk_id, item_id, blob, hash],
        )
        .expect("seed v12 chunk_embedding");
        conn.execute_batch("PRAGMA user_version = 12;")
            .expect("set v12");
    }

    let db = Db::open(&path).expect("reopen triggers v12->v13+ migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let vec = db
        .read(|conn| inflow_storage::item_vectors::item_vector(conn, item_id))
        .expect("read migrated item vector")
        .expect("migrated vector present");
    assert_eq!(
        vec.source_revision, 3,
        "source_revision backfilled from chunk embeddings document revision"
    );
    assert_eq!(
        vec.text_hash,
        inflow_storage::item_vectors::item_text_hash(&[(chunk_id.to_owned(), hash.clone())])
    );
    let hits = db
        .read(|conn| {
            inflow_storage::item_vectors::nearest_items_in(
                conn,
                &inflow_storage::item_vectors::ItemVectorQuery {
                    vector: vec![1.0, 0.0, 0.0],
                    provider_id: "fake".to_owned(),
                    model: "fake-v1".to_owned(),
                    dimensions: 3,
                    exclude_item_id: None,
                    limit: 10,
                    min_similarity: 0.9,
                },
            )
        })
        .expect("nearest_items_in after migration");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id, item_id);

    let fp: Option<String> = db
        .read(|conn| {
            conn.query_row(
                "SELECT input_fingerprint FROM pipeline_stage_runs WHERE id = ?1",
                [stage_run_id],
                |row| row.get(0),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("read input_fingerprint");
    assert_eq!(fp, None);

    // Reopening again stays idempotent.
    drop(db);
    let reopened = Db::open(&path).expect("reopen v14");
    assert_eq!(persisted_version(&reopened), 17);
}

#[test]
fn v12_to_v14_migration_rederives_mixed_revisions_and_invalidates_stale_or_partial_vectors() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }

    let item_a = "11111111-1111-4111-8111-111111111111";
    let item_b = "22222222-2222-4222-8222-222222222222";
    let item_c = "33333333-3333-4333-8333-333333333333";
    let item_d = "44444444-4444-4444-8444-444444444444";
    let item_e = "55555555-5555-4555-8555-555555555555";

    let doc_a1 = "a1000000-0000-4000-8000-000000000001";
    let doc_a3 = "a3000000-0000-4000-8000-000000000003";
    let doc_b1 = "b1000000-0000-4000-8000-000000000001";
    let doc_b3 = "b3000000-0000-4000-8000-000000000003";
    let doc_c3 = "c3000000-0000-4000-8000-000000000003";
    let doc_d1 = "d1000000-0000-4000-8000-000000000001";
    let doc_e1 = "e1000000-0000-4000-8000-000000000001";

    let chunk_a1 = "ca100000-0000-4000-8000-000000000001";
    let chunk_a3 = "ca300000-0000-4000-8000-000000000003";
    let chunk_b1 = "cb100000-0000-4000-8000-000000000001";
    let chunk_b3 = "cb300000-0000-4000-8000-000000000003";
    let chunk_c3_0 = "cc300000-0000-4000-8000-000000000001";
    let chunk_c3_1 = "cc300000-0000-4000-8000-000000000002";
    let chunk_d1 = "cd100000-0000-4000-8000-000000000001";
    let chunk_e1 = "ce100000-0000-4000-8000-000000000001";

    let hash_1 = "1".repeat(64);
    let hash_2 = "2".repeat(64);
    let hash_3 = "3".repeat(64);
    let hash_e = "e".repeat(64);
    let hash_f = "f".repeat(64);

    let vec_x = inflow_storage::vectors::vector_to_blob(&[1.0, 0.0, 0.0]);
    let vec_y = inflow_storage::vectors::vector_to_blob(&[0.0, 1.0, 0.0]);

    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS item_vectors;
             CREATE TABLE item_vectors (
                 item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                 text_hash TEXT NOT NULL,
                 provider_id TEXT NOT NULL,
                 model TEXT NOT NULL,
                 dimensions INTEGER NOT NULL,
                 vector BLOB NOT NULL,
                 updated_at INTEGER NOT NULL,
                 CHECK (length(item_id) = 36),
                 CHECK (length(text_hash) = 64),
                 CHECK (dimensions > 0),
                 CHECK (length(vector) = dimensions * 4)
             );
             CREATE INDEX idx_item_vectors_identity
                 ON item_vectors(provider_id, model, dimensions);
             PRAGMA foreign_keys = ON;
             INSERT INTO index_generations (generation, chunker_version, status, document_count, chunk_count, created_at)
             VALUES (1, 'v1', 'ready', 7, 8, 1);
             INSERT INTO embedding_generations (generation, index_generation, provider_id, model, dimensions, status, chunk_count, created_at)
             VALUES (1, 1, 'fake', 'fake-v1', 3, 'ready', 4, 1);
             INSERT INTO items (id, title, primary_type, security_level, cloud_policy, current_revision, created_at, updated_at)
             VALUES ('{item_a}', 'item A', 'note', 'normal', 'cloud_allowed', 3, 1, 1),
                    ('{item_b}', 'item B', 'note', 'normal', 'cloud_allowed', 3, 1, 1),
                    ('{item_c}', 'item C', 'note', 'normal', 'cloud_allowed', 3, 1, 1),
                    ('{item_d}', 'item D', 'note', 'normal', 'cloud_allowed', 1, 1, 1),
                    ('{item_e}', 'item E', 'note', 'normal', 'cloud_allowed', 1, 1, 1);
             INSERT INTO documents (id, item_id, revision, canonical_text, parser_id, parser_version, content_hash, created_at)
             VALUES ('{doc_a1}', '{item_a}', 1, 'a1', 'text', '1', '{hash_1}', 1),
                    ('{doc_a3}', '{item_a}', 3, 'a3', 'text', '1', '{hash_3}', 2),
                    ('{doc_b1}', '{item_b}', 1, 'b1', 'text', '1', '{hash_1}', 1),
                    ('{doc_b3}', '{item_b}', 3, 'b3', 'text', '1', '{hash_2}', 2),
                    ('{doc_c3}', '{item_c}', 3, 'c3', 'text', '1', '{hash_2}', 2),
                    ('{doc_d1}', '{item_d}', 1, 'd1', 'text', '1', '{hash_1}', 1),
                    ('{doc_e1}', '{item_e}', 1, 'e1', 'text', '1', '{hash_e}', 1);
             INSERT INTO chunks (id, document_id, item_id, revision, generation, ordinal, content, content_hash, char_start, char_end, chunker_version, created_at)
             VALUES ('{chunk_a1}', '{doc_a1}', '{item_a}', 1, 1, 0, 'a1', '{hash_1}', 0, 2, 'v1', 1),
                    ('{chunk_a3}', '{doc_a3}', '{item_a}', 3, 1, 0, 'a3', '{hash_3}', 0, 2, 'v1', 2),
                    ('{chunk_b1}', '{doc_b1}', '{item_b}', 1, 1, 0, 'b1', '{hash_1}', 0, 2, 'v1', 1),
                    ('{chunk_b3}', '{doc_b3}', '{item_b}', 3, 1, 0, 'b3', '{hash_2}', 0, 2, 'v1', 2),
                    ('{chunk_c3_0}', '{doc_c3}', '{item_c}', 3, 1, 0, 'c3_0', '{hash_2}', 0, 4, 'v1', 2),
                    ('{chunk_c3_1}', '{doc_c3}', '{item_c}', 3, 1, 1, 'c3_1', '{hash_3}', 4, 8, 'v1', 2),
                    ('{chunk_d1}', '{doc_d1}', '{item_d}', 1, 1, 0, 'd1', '{hash_1}', 0, 2, 'v1', 1),
                    ('{chunk_e1}', '{doc_e1}', '{item_e}', 1, 1, 0, 'e1', '{hash_e}', 0, 2, 'v1', 1);"
        ))
        .expect("seed v12 mixed revision and partial embedding fixtures");

        for (chunk_id, item_id, blob, hash) in [
            (chunk_a1, item_a, &vec_x, &hash_1),
            (chunk_a3, item_a, &vec_y, &hash_3),
            (chunk_b1, item_b, &vec_x, &hash_1),
            (chunk_c3_0, item_c, &vec_x, &hash_2),
            (chunk_e1, item_e, &vec_x, &hash_f),
        ] {
            conn.execute(
                "INSERT INTO chunk_embeddings (chunk_id, generation, item_id, dimensions, vector, content_hash, created_at)
                 VALUES (?1, 1, ?2, 3, ?3, ?4, 1)",
                rusqlite::params![chunk_id, item_id, blob, hash],
            )
            .expect("seed chunk_embedding");
        }
        for item_id in [item_a, item_b, item_c, item_d, item_e] {
            conn.execute(
                "INSERT INTO item_vectors (item_id, text_hash, provider_id, model, dimensions, vector, updated_at)
                 VALUES (?1, ?2, 'fake', 'fake-v1', 3, ?3, 1)",
                rusqlite::params![item_id, hash_1, vec_x],
            )
            .expect("seed stale v12 item_vector");
        }
        conn.execute_batch("PRAGMA user_version = 12;")
            .expect("set v12");
    }

    let db = Db::open(&path).expect("reopen triggers v12->v14 migration");
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let vec_a = db
        .read(|conn| inflow_storage::item_vectors::item_vector(conn, item_a))
        .expect("read item A")
        .expect("item A vector re-derived");
    assert_eq!(vec_a.source_revision, 3);
    assert_eq!(vec_a.vector, vec![0.0, 1.0, 0.0]);
    assert_eq!(
        vec_a.text_hash,
        inflow_storage::item_vectors::item_text_hash(&[(chunk_a3.to_owned(), hash_3.clone())])
    );

    for invalid_item in [item_b, item_c, item_d, item_e] {
        let row = db
            .read(|conn| inflow_storage::item_vectors::item_vector(conn, invalid_item))
            .expect("read invalidated item vector");
        assert_eq!(
            row, None,
            "stale or incomplete item {invalid_item} must be invalidated during migration"
        );
    }

    let stale_hits = inflow_storage::item_vectors::nearest_items(
        &db,
        &inflow_storage::item_vectors::ItemVectorQuery {
            vector: vec![1.0, 0.0, 0.0],
            provider_id: "fake".to_owned(),
            model: "fake-v1".to_owned(),
            dimensions: 3,
            exclude_item_id: None,
            limit: 10,
            min_similarity: 0.9,
        },
    )
    .expect("search stale direction");
    assert!(
        stale_hits.is_empty(),
        "stale [1,0,0] vectors must not surface after migration"
    );

    let current_hits = inflow_storage::item_vectors::nearest_items(
        &db,
        &inflow_storage::item_vectors::ItemVectorQuery {
            vector: vec![0.0, 1.0, 0.0],
            provider_id: "fake".to_owned(),
            model: "fake-v1".to_owned(),
            dimensions: 3,
            exclude_item_id: None,
            limit: 10,
            min_similarity: 0.9,
        },
    )
    .expect("search current direction");
    assert_eq!(current_hits.len(), 1);
    assert_eq!(current_hits[0].item_id, item_a);

    let pending: Vec<String> = inflow_storage::vectors::pending_items(&db, 20)
        .expect("pending items")
        .into_iter()
        .map(|id| id.to_string())
        .collect();
    assert_eq!(pending, vec![item_b, item_c, item_d]);
}

#[test]
fn v13_to_v14_migration_repairs_stale_rows_respects_active_pointer_and_rejects_unready_generations()
{
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }

    let item_1 = "11111111-1111-4111-8111-111111111111";
    let item_2 = "22222222-2222-4222-8222-222222222222";
    let doc_1 = "d1000000-0000-4000-8000-000000000001";
    let doc_2 = "d2000000-0000-4000-8000-000000000002";
    let chunk_1 = "c1000000-0000-4000-8000-000000000001";
    let chunk_2a = "c2000000-0000-4000-8000-000000000001";
    let chunk_2b = "c2000000-0000-4000-8000-000000000002";
    let hash = "a".repeat(64);
    let vec_x = inflow_storage::vectors::vector_to_blob(&[1.0, 0.0, 0.0]);
    let vec_y = inflow_storage::vectors::vector_to_blob(&[0.0, 1.0, 0.0]);

    {
        let conn = rusqlite::Connection::open(&path).expect("raw open");
        conn.execute_batch(&format!(
            "INSERT INTO index_generations (generation, chunker_version, status, document_count, chunk_count, created_at)
             VALUES (1, 'v1', 'ready', 2, 3, 1);
             INSERT INTO embedding_generations (generation, index_generation, provider_id, model, dimensions, status, chunk_count, created_at)
             VALUES (1, 1, 'fake', 'fake-v1', 3, 'ready', 2, 1),
                    (2, 1, 'fake', 'fake-v2', 3, 'ready', 1, 2);
             INSERT INTO app_metadata (key, value)
             VALUES ('active_embedding_generation', '1');
             INSERT INTO items (id, title, primary_type, security_level, cloud_policy, current_revision, created_at, updated_at)
             VALUES ('{item_1}', 'item 1', 'note', 'normal', 'cloud_allowed', 1, 1, 1),
                    ('{item_2}', 'item 2', 'note', 'normal', 'cloud_allowed', 3, 1, 1);
             INSERT INTO documents (id, item_id, revision, canonical_text, parser_id, parser_version, content_hash, created_at)
             VALUES ('{doc_1}', '{item_1}', 1, 'doc1', 'text', '1', '{hash}', 1),
                    ('{doc_2}', '{item_2}', 3, 'doc2', 'text', '1', '{hash}', 2);
             INSERT INTO chunks (id, document_id, item_id, revision, generation, ordinal, content, content_hash, char_start, char_end, chunker_version, created_at)
             VALUES ('{chunk_1}', '{doc_1}', '{item_1}', 1, 1, 0, 'doc1', '{hash}', 0, 4, 'v1', 1),
                    ('{chunk_2a}', '{doc_2}', '{item_2}', 3, 1, 0, 'doc2a', '{hash}', 0, 5, 'v1', 2),
                    ('{chunk_2b}', '{doc_2}', '{item_2}', 3, 1, 1, 'doc2b', '{hash}', 5, 10, 'v1', 2);"
        ))
        .expect("seed v13 db");
        conn.execute(
            "INSERT INTO chunk_embeddings (chunk_id, generation, item_id, dimensions, vector, content_hash, created_at)
             VALUES (?1, 1, ?2, 3, ?3, ?4, 1),
                    (?1, 2, ?2, 3, ?5, ?4, 2),
                    (?6, 1, ?7, 3, ?3, ?4, 1)",
            rusqlite::params![chunk_1, item_1, vec_x, hash, vec_y, chunk_2a, item_2],
        )
        .expect("seed embeddings");
        // Seed a falsely stamped v13 row for item_2 (partial chunks) and an outdated model row for item_1.
        conn.execute(
            "INSERT INTO item_vectors (item_id, text_hash, provider_id, model, dimensions, vector, source_revision, updated_at)
             VALUES (?1, ?2, 'fake', 'fake-v2', 3, ?3, 1, 1),
                    (?4, ?2, 'fake', 'fake-v1', 3, ?5, 3, 1)",
            rusqlite::params![item_1, hash, vec_y, item_2, vec_x],
        )
        .expect("seed stale v13 item_vectors");
        conn.execute_batch("PRAGMA user_version = 13;")
            .expect("simulate v13 db");
    }

    let db = Db::open(&path).expect("reopen triggers v13->v14 migration");
    assert_eq!(persisted_version(&db), 17);
    let vec_1 = db
        .read(|conn| inflow_storage::item_vectors::item_vector(conn, item_1))
        .expect("read item 1")
        .expect("item 1 present");
    assert_eq!(vec_1.model, "fake-v1");
    assert_eq!(vec_1.vector, vec![1.0, 0.0, 0.0]);
    assert_eq!(vec_1.source_revision, 1);

    assert_eq!(
        db.read(|conn| inflow_storage::item_vectors::item_vector(conn, item_2))
            .expect("read item 2"),
        None,
        "falsely stamped partial v13 vector must be cleared"
    );
    drop(db);

    // When no ready embedding generation exists (only failed), migration clears all item_vectors.
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open for unready test");
        conn.execute_batch(
            "DELETE FROM app_metadata WHERE key = 'active_embedding_generation';
             UPDATE embedding_generations SET status = 'failed';
             PRAGMA user_version = 13;",
        )
        .expect("simulate v13 with only failed embedding generations");
    }
    let db = Db::open(&path).expect("reopen with failed embedding generations");
    assert_eq!(persisted_version(&db), 17);
    assert_eq!(
        db.read(|conn| inflow_storage::item_vectors::item_vector(conn, item_1))
            .expect("read item 1 when unready"),
        None
    );
}

#[test]
fn v14_to_v15_migration_creates_subscription_tables_idempotently() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open for v14 simulation");
        conn.execute_batch(
            "DROP TABLE IF EXISTS subscription_runs;
             DROP TABLE IF EXISTS subscription_items;
             DROP TABLE IF EXISTS subscriptions;
             PRAGMA user_version = 14;",
        )
        .expect("simulate v14 db");
    }

    let db = Db::open(&path).expect("migrate v14 -> v15");
    assert_eq!(db.schema_version(), 17);
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let sub_id = "11111111-1111-4111-8111-111111111111";
    let err = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO subscriptions (id, kind, name, poll_interval_sec, security_level, cloud_policy, created_at, updated_at)
                 VALUES (?1, 'rss_atom', 'Bad Private Sub', 1800, 'private', 'cloud_allowed', 1, 1)",
                [sub_id],
            )
            .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
            Ok(())
        })
        .expect_err("private + cloud_allowed must violate CHECK");
    assert_eq!(err.code(), inflow_domain::ErrorCode::StorageError);

    db.write(|tx| {
        tx.execute(
            "INSERT INTO subscriptions (id, kind, name, poll_interval_sec, security_level, cloud_policy, created_at, updated_at)
             VALUES (?1, 'rss_atom', 'Allowed Cloud Sub', 1800, 'normal', 'cloud_allowed', 1, 1)",
            [sub_id],
        )
        .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO subscription_items (id, subscription_id, external_key, content_hash, item_id, ownership, first_seen_at, last_seen_at, status)
             VALUES ('22222222-2222-4222-8222-222222222222', ?1, 'ext-1', ?2, NULL, 'linked_existing', 1, 1, 'skipped_initial')",
            rusqlite::params![sub_id, "a".repeat(64)],
        )
        .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
        Ok(())
    })
    .expect("valid v15 inserts succeed");

    drop(db);
    let reopened = Db::open(&path).expect("reopen v15");
    assert_eq!(persisted_version(&reopened), 17);
}

#[test]
fn v15_to_v16_migration_preserves_subscriptions_and_adds_digest_tables() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let sub_id = "11111111-1111-4111-8111-111111111111";
    {
        let db = Db::open(&path).expect("create initial db");
        db.write(|tx| {
            tx.execute(
                "INSERT INTO subscriptions (id, kind, name, poll_interval_sec, security_level, cloud_policy, created_at, updated_at)
                 VALUES (?1, 'rss_atom', 'Existing Feed', 1800, 'normal', 'cloud_allowed', 1, 1)",
                [sub_id],
            )
            .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
            Ok(())
        })
        .expect("seed v15 subscription");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open for v15 simulation");
        conn.execute_batch(
            "DROP TABLE IF EXISTS subscription_digest_runs;
             DROP TABLE IF EXISTS subscription_digests;
             PRAGMA user_version = 15;",
        )
        .expect("simulate v15 db");
    }

    let db = Db::open(&path).expect("migrate v15 -> v16");
    assert_eq!(db.schema_version(), 17);
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let sub_count: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM subscriptions WHERE id = ?1",
                [sub_id],
                |row| row.get(0),
            )
            .map_err(|e| inflow_domain::IwError::storage(e.to_string()))
        })
        .expect("count preserved subscription");
    assert_eq!(sub_count, 1);

    let digest_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let err = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO subscription_digests (id, name, scope_kind, security_level, cloud_policy, created_at, updated_at)
                 VALUES (?1, 'Bad Private Digest', 'all', 'private', 'cloud_allowed', 1, 1)",
                [digest_id],
            )
            .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
            Ok(())
        })
        .expect_err("private + cloud_allowed must violate digest CHECK");
    assert_eq!(err.code(), inflow_domain::ErrorCode::StorageError);

    db.write(|tx| {
        tx.execute(
            "INSERT INTO subscription_digests (id, name, scope_kind, cadence, schedule_hour, schedule_minute, schedule_weekday, tz_offset_minutes, max_source_items, security_level, cloud_policy, created_at, updated_at)
             VALUES (?1, 'Daily Tech Briefing', 'all', 'daily', 9, 0, 1, 480, 30, 'normal', 'cloud_allowed', 1, 1)",
            [digest_id],
        )
        .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO subscription_digest_runs (id, digest_id, trigger, status, generation_mode, window_start_at, window_end_at, started_at)
             VALUES ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', ?1, 'manual', 'succeeded', 'local_extractive', 100, 200, 201)",
            [digest_id],
        )
        .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
        Ok(())
    })
    .expect("valid v16 inserts succeed");

    drop(db);
    let reopened = Db::open(&path).expect("reopen v16");
    assert_eq!(persisted_version(&reopened), 17);
}

#[test]
fn v16_to_v17_migration_widens_subscription_kind_and_preserves_data() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let sub_id = "11111111-1111-4111-8111-111111111111";
    let item_row_id = "22222222-2222-4222-8222-222222222222";
    let run_row_id = "33333333-3333-4333-8333-333333333333";

    // Create a genuine v16 database (narrow `subscriptions.kind` CHECK without 'local_maildir').
    {
        let _db = Db::open(&path).expect("create initial db");
    }
    {
        let conn = rusqlite::Connection::open(&path).expect("raw open for v16 simulation");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS subscription_runs;
             DROP TABLE IF EXISTS subscription_items;
             DROP TABLE IF EXISTS subscriptions;
             CREATE TABLE subscriptions (
                 id TEXT PRIMARY KEY NOT NULL,
                 kind TEXT NOT NULL,
                 name TEXT NOT NULL,
                 enabled INTEGER NOT NULL DEFAULT 1,
                 status TEXT NOT NULL DEFAULT 'active',
                 config_json TEXT NOT NULL DEFAULT '{}',
                 cursor_json TEXT NOT NULL DEFAULT '{}',
                 poll_interval_sec INTEGER NOT NULL DEFAULT 1800,
                 security_level TEXT NOT NULL DEFAULT 'normal',
                 cloud_policy TEXT NOT NULL DEFAULT 'cloud_allowed',
                 default_category TEXT,
                 default_tags_json TEXT NOT NULL DEFAULT '[]',
                 auto_pipeline_mode TEXT NOT NULL DEFAULT 'follow_global',
                 max_items_per_sync INTEGER NOT NULL DEFAULT 20,
                 last_synced_at INTEGER,
                 next_sync_at INTEGER,
                 consecutive_failures INTEGER NOT NULL DEFAULT 0,
                 backoff_until INTEGER,
                 last_error_code TEXT,
                 last_error_message TEXT,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 CHECK (length(id) = 36),
                 CHECK (kind IN ('rss_atom', 'json_feed', 'email_imap', 'web_page')),
                 CHECK (length(trim(name)) BETWEEN 1 AND 200),
                 CHECK (enabled IN (0, 1)),
                 CHECK (status IN ('active', 'paused', 'error', 'auth_required', 'gone')),
                 CHECK (json_valid(config_json)),
                 CHECK (json_valid(cursor_json)),
                 CHECK (poll_interval_sec >= 300),
                 CHECK (security_level IN ('normal', 'private')),
                 CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
                 CHECK (NOT (security_level = 'private' AND cloud_policy = 'cloud_allowed')),
                 CHECK (json_valid(default_tags_json)),
                 CHECK (auto_pipeline_mode IN ('follow_global', 'local_only', 'always')),
                 CHECK (max_items_per_sync BETWEEN 1 AND 200),
                 CHECK (consecutive_failures >= 0)
             );
             CREATE TABLE subscription_items (
                 id TEXT PRIMARY KEY NOT NULL,
                 subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
                 external_key TEXT NOT NULL,
                 content_hash TEXT NOT NULL,
                 item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
                 ownership TEXT NOT NULL DEFAULT 'created',
                 published_at INTEGER,
                 first_seen_at INTEGER NOT NULL,
                 last_seen_at INTEGER NOT NULL,
                 status TEXT NOT NULL DEFAULT 'ingested',
                 UNIQUE (subscription_id, external_key)
             );
             CREATE TABLE subscription_runs (
                 id TEXT PRIMARY KEY NOT NULL,
                 subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
                 trigger TEXT NOT NULL,
                 status TEXT NOT NULL,
                 fetched_count INTEGER NOT NULL DEFAULT 0,
                 ingested_count INTEGER NOT NULL DEFAULT 0,
                 deduped_count INTEGER NOT NULL DEFAULT 0,
                 filtered_count INTEGER NOT NULL DEFAULT 0,
                 error_code TEXT,
                 error_message TEXT,
                 started_at INTEGER NOT NULL,
                 finished_at INTEGER,
                 duration_ms INTEGER
             );
             PRAGMA user_version = 16;
             PRAGMA foreign_keys = ON;",
        )
        .expect("simulate v16 schema");

        conn.execute(
            "INSERT INTO subscriptions (id, kind, name, poll_interval_sec, security_level, cloud_policy, created_at, updated_at)
             VALUES (?1, 'rss_atom', 'V16 Preserved Sub', 1800, 'normal', 'cloud_allowed', 100, 100)",
            [sub_id],
        )
        .expect("seed v16 subscription");
        conn.execute(
            "INSERT INTO subscription_items (id, subscription_id, external_key, content_hash, item_id, ownership, first_seen_at, last_seen_at, status)
             VALUES (?1, ?2, 'ext-preserved', ?3, NULL, 'linked_existing', 100, 100, 'skipped_initial')",
            rusqlite::params![item_row_id, sub_id, "c".repeat(64)],
        )
        .expect("seed v16 subscription_items");
        conn.execute(
            "INSERT INTO subscription_runs (id, subscription_id, trigger, status, started_at)
             VALUES (?1, ?2, 'manual', 'succeeded', 100)",
            rusqlite::params![run_row_id, sub_id],
        )
        .expect("seed v16 subscription_runs");
    }

    let db = Db::open(&path).expect("migrate v16 -> v17");
    assert_eq!(db.schema_version(), 17);
    assert_eq!(persisted_version(&db), 17);
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());

    let (subs, items, runs): (i64, i64, i64) = db
        .read(|conn| {
            conn.query_row(
                "SELECT
                    (SELECT COUNT(*) FROM subscriptions WHERE id = ?1),
                    (SELECT COUNT(*) FROM subscription_items WHERE id = ?2),
                    (SELECT COUNT(*) FROM subscription_runs WHERE id = ?3)",
                rusqlite::params![sub_id, item_row_id, run_row_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| inflow_domain::IwError::storage(e.to_string()))
        })
        .expect("verify preserved v16 child rows");
    assert_eq!((subs, items, runs), (1, 1, 1));

    let maildir_sub_id = "44444444-4444-4444-8444-444444444444";
    db.write(|tx| {
        tx.execute(
            "INSERT INTO subscriptions (id, kind, name, poll_interval_sec, security_level, cloud_policy, created_at, updated_at)
             VALUES (?1, 'local_maildir', 'Local Maildir Archive', 600, 'normal', 'cloud_allowed', 200, 200)",
            [maildir_sub_id],
        )
        .map_err(|e| inflow_domain::IwError::storage(e.to_string()))?;
        Ok(())
    })
    .expect("local_maildir insert succeeds after v17 migration");

    drop(db);
    let reopened = Db::open(&path).expect("reopen v17");
    assert_eq!(persisted_version(&reopened), 17);
}
