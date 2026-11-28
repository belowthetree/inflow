//! Schema-conformance tests: the DDL is the contract every repository builds on,
//! so it gets checked directly (`PRAGMA integrity_check`, foreign keys, FTS5
//! tokenizer, reopen path, version guard).

use iw_storage::db::Db;
use iw_storage::schema;
use iw_testkit::TempDataDir;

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
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed one job");
}

fn downgrade_to_v1(path: &std::path::Path) {
    let connection = rusqlite::Connection::open(path).expect("raw open for downgrade");
    connection
        .execute_batch("DROP TABLE locks; PRAGMA user_version = 1;")
        .expect("drop v2 locks and restore version 1");
}

fn persisted_version(db: &Db) -> i32 {
    db.read(|connection| {
        connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))
    })
    .expect("read persisted schema version")
}

#[test]
fn fresh_database_creates_every_expected_table() {
    let (_dir, db) = open_temp_db();
    assert_eq!(db.schema_version(), 2);
    assert_eq!(db.fts_tokenizer(), "trigram");

    let existing: Vec<String> = db
        .read(|connection| {
            let mut statement = connection
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
            let mut names = Vec::new();
            for row in rows {
                names.push(row.map_err(|error| iw_domain::IwError::storage(error.to_string()))?);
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
fn wal_mode_is_enabled_on_the_writer() {
    let (_dir, db) = open_temp_db();
    let mode: String = db
        .read(|connection| {
            connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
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
        assert_eq!(db.schema_version(), 2);
    }
    let db = Db::open(&path).expect("reopen");
    assert_eq!(db.schema_version(), 2);
    assert!(
        db.read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM app_metadata WHERE key = 'fts_tokenizer'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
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
    assert_eq!(error.code(), iw_domain::ErrorCode::SchemaError);
    assert_eq!(error.details()["database_version"], 99);
}

#[test]
fn schema_v1_upgrade_preserves_jobs_and_creates_the_lock_table() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create v2 first");
        seed_one_job(&db);
        downgrade_to_v1(&path);
    }

    let db = Db::open(&path).expect("migrate v1 to v2");
    assert_eq!(persisted_version(&db), 2);
    let (jobs, locks): (i64, i64) = db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM jobs), \
                     (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'locks')",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
        })
        .expect("jobs and locks after migration");
    assert_eq!((jobs, locks), (1, 1));
    assert!(db.integrity_check().expect("integrity").is_empty());
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn concurrent_v1_openers_migrate_idempotently() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    {
        let db = Db::open(&path).expect("create v2 first");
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
    assert_eq!(persisted_version(&db), 2);
    let jobs: i64 = db
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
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
        let db = Db::open(&path).expect("create v2 first");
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
    assert_eq!(error.code(), iw_domain::ErrorCode::StorageError);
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
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
            Ok(value)
        })
        .expect("match documents");
    assert_eq!(hit, "d1");
}

#[test]
fn timestamps_are_stored_as_integer_microseconds() {
    let (_dir, db) = open_temp_db();
    let now = chrono::Utc::now();
    let micros = iw_storage::db::ts_to_micros(now);
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at)
                 VALUES (?1, ?2, 'note', 'normal', 'local_only', 1, ?3, ?3)",
                rusqlite::params!["11111111-1111-4111-8111-111111111111", "标题", micros],
            )
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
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
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed");

    db.write(|transaction| {
        transaction
            .execute("DELETE FROM items WHERE id = ?1", [item_id])
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
        })
        .expect("counts");
    assert_eq!(counts, (0, 0), "ON DELETE CASCADE must clean up children");
}
