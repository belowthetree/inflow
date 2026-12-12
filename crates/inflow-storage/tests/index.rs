//! Integration tests for `inflow_storage::index` (M1, task A2).
//!
//! Every test uses a throw-away data directory and the v1 schema. The chunker is
//! deterministic and injected, exactly like the real `inflow-parsing` chunker will
//! be in M3.

use std::sync::Mutex;

use chrono::{TimeZone, Utc};
use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item};
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::Result;
use inflow_storage::db::{ts_to_micros, Db};
use inflow_storage::index::{
    active_generation, ensure_current, index_document, index_document_in_transaction,
    prune_generations, rebuild, reindex_item, status, ChunkDraft, Chunker, GenerationStatus,
};
use inflow_storage::repositories;
use inflow_storage::search::search_chunks;
use inflow_testkit::TempDataDir;
use rusqlite::params;

/// A syntactically valid SHA-256 hex digest (content is never verified here).
const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const ITEM_A: &str = "123e4567-e89b-42d3-a456-426614174100";
const DOC_A1: &str = "123e4567-e89b-42d3-a456-426614174101";
const DOC_A2: &str = "123e4567-e89b-42d3-a456-426614174102";
const ITEM_B: &str = "123e4567-e89b-42d3-a456-426614174103";
const DOC_B: &str = "123e4567-e89b-42d3-a456-426614174104";
const MISSING_ITEM: &str = "123e4567-e89b-42d3-a456-426614174105";
const DOC_MISSING: &str = "123e4567-e89b-42d3-a456-426614174106";

fn base_time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("a valid UTC instant")
}

fn temp_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.join("infoworld.db")).expect("open the test database");
    (dir, db)
}

fn insert_item(db: &Db, item_id: &str, title: &str) {
    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items(\
                 id, title, primary_type, security_level, cloud_policy, current_revision, \
                 created_at, updated_at, summary, deleted_at, category, tags_json, format\
                 ) VALUES (?1, ?2, 'note', 'normal', 'local_only', 1, ?3, ?3, NULL, NULL, NULL, '[]', NULL)",
                params![item_id, title, now],
            )
            .expect("insert an item");
        Ok(())
    })
    .expect("write the item");
}

fn insert_document(db: &Db, document_id: &str, item_id: &str, revision: u32, text: &str) {
    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO documents(\
                 id, item_id, revision, canonical_text, parser_id, parser_version, \
                 content_hash, created_at, source_locator\
                 ) VALUES (?1, ?2, ?3, ?4, 'core.text', '1', ?5, ?6, NULL)",
                params![document_id, item_id, revision, text, HASH, now],
            )
            .expect("insert a document");
        Ok(())
    })
    .expect("write the document");
}

fn domain_document(document_id: &str, item_id: &str, revision: u32, text: &str) -> Document {
    Document::from_parts(
        DocumentId::parse(document_id, "document_id").expect("document id"),
        ItemId::parse(item_id, "item_id").expect("item id"),
        revision,
        text,
        "core.text",
        "1",
        HASH,
        base_time(),
        None,
    )
    .expect("build a domain document")
}

fn domain_item(item_id: &str, title: &str) -> Item {
    Item::from_parts(
        ItemId::parse(item_id, "item_id").expect("item id"),
        title,
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        base_time(),
        base_time(),
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("build a domain item")
}

/// Split a document into chunks of at most `size` characters.
fn split_document(document: &Document, size: usize) -> Result<Vec<ChunkDraft>> {
    let chars: Vec<char> = document.canonical_text().chars().collect();
    let mut drafts = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = (start + size).min(chars.len());
        let content: String = chars[start..end].iter().collect();
        drafts.push(ChunkDraft::new(
            &content,
            Some("章节"),
            u32::try_from(start).expect("short document"),
            u32::try_from(end).expect("short document"),
        )?);
        start = end;
    }
    Ok(drafts)
}

struct TestChunker {
    version: String,
    size: usize,
}

impl TestChunker {
    fn new(version: &str) -> Self {
        Self {
            version: version.to_owned(),
            size: 40,
        }
    }
}

impl Chunker for TestChunker {
    fn version(&self) -> &str {
        &self.version
    }

    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
        split_document(document, self.size)
    }
}

/// One chunk per document; documents starting with `标题` get a heading whose
/// words never appear in the body, which is what proves heading recall.
struct HeadingChunker;

impl Chunker for HeadingChunker {
    fn version(&self) -> &str {
        "heading-1"
    }

    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
        let text = document.canonical_text();
        let length = u32::try_from(text.chars().count()).expect("test documents are short");
        let heading = text.starts_with("标题").then_some("记忆系统");
        Ok(vec![ChunkDraft::new(text, heading, 0, length)?])
    }
}

fn count(db: &Db, sql: &str) -> i64 {
    db.read(|conn| Ok(conn.query_row(sql, [], |row| row.get(0)).expect("count")))
        .expect("read a count")
}

fn generations(db: &Db) -> Vec<i64> {
    db.read(|conn| {
        let mut statement = conn
            .prepare("SELECT generation FROM index_generations ORDER BY generation ASC")
            .expect("prepare generations");
        Ok(statement
            .query_map([], |row| row.get(0))
            .expect("query generations")
            .collect::<rusqlite::Result<Vec<i64>>>()
            .expect("collect generations"))
    })
    .expect("read generations")
}

fn duplicate_chunk_rows(db: &Db) -> i64 {
    count(
        db,
        "SELECT COUNT(*) FROM (\
         SELECT document_id, generation, ordinal FROM chunks \
         GROUP BY document_id, generation, ordinal HAVING COUNT(*) > 1)",
    )
}

// ---------------------------------------------------------------------------
// Chunk drafts
// ---------------------------------------------------------------------------

#[test]
fn chunk_drafts_validate_content_and_character_spans() {
    let empty = ChunkDraft::new("  \n\t ", None, 0, 0).expect_err("blank content");
    assert_eq!(empty.code(), inflow_domain::ErrorCode::ValidationError);
    assert_eq!(empty.details()["field"], "content");

    let inverted = ChunkDraft::new("正文", None, 5, 4).expect_err("inverted span");
    assert_eq!(inverted.details()["field"], "char_end");

    let draft = ChunkDraft::new("正文", Some("  第一章  "), 0, 2).expect("draft");
    assert_eq!(draft.content, "正文");
    assert_eq!(draft.heading.as_deref(), Some("第一章"));
    assert_eq!((draft.char_start, draft.char_end), (0, 2));

    let no_heading = ChunkDraft::new("正文", Some("   "), 0, 2).expect("draft");
    assert_eq!(no_heading.heading, None);
}

// ---------------------------------------------------------------------------
// Generation lifecycle
// ---------------------------------------------------------------------------

#[test]
fn failed_rebuild_rolls_back_and_keeps_the_previous_generation() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "第一份文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "第一份 数据库设计");
    insert_item(&db, ITEM_B, "第二份文档");
    insert_document(&db, DOC_B, ITEM_B, 1, "第二份 索引代际");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    struct FailingChunker {
        version: String,
        calls: Mutex<usize>,
    }

    impl Chunker for FailingChunker {
        fn version(&self) -> &str {
            &self.version
        }

        fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
            let mut calls = self.calls.lock().expect("calls lock");
            *calls += 1;
            if *calls == 2 {
                return Err(inflow_domain::IwError::storage(
                    "the chunker failed on purpose",
                ));
            }
            split_document(document, 40)
        }
    }

    let chunker = FailingChunker {
        version: "2".to_owned(),
        calls: Mutex::new(0),
    };
    let error = rebuild(&db, &chunker).expect_err("the rebuild must fail");
    assert_eq!(error.code(), inflow_domain::ErrorCode::StorageError);

    // The whole transaction rolled back: no generation 2, no half-built chunks,
    // and generation 1 is still active and queryable.
    assert_eq!(generations(&db), vec![1]);
    assert_eq!(status(&db, "1").expect("status").active_generation, 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 2);
    let hits = db
        .read(|conn| search_chunks(conn, "数据库设计", 10, 1, &SearchFilters::none()))
        .expect("old generation is still searchable");
    assert_eq!(hits.len(), 1);
    assert_eq!(prune_generations(&db).expect("prune"), 0);
}

#[test]
fn first_ensure_current_builds_generation_one_as_ready() {
    let (_dir, db) = temp_db();
    let text = "数据库设计".repeat(20); // 100 characters -> 40 + 40 + 20
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, &text);

    let before = status(&db, "1").expect("status before indexing");
    assert_eq!(before.active_generation, 0);
    assert_eq!(before.status, GenerationStatus::Failed);
    assert_eq!(before.stale_reason.as_deref(), Some("no_ready_generation"));
    let active = db.read(active_generation).expect("active generation");
    assert_eq!(active, 0);

    let built = ensure_current(&db, &TestChunker::new("1")).expect("first build");
    assert_eq!(built.active_generation, 1);
    assert_eq!(built.chunker_version, "1");
    assert_eq!(built.status, GenerationStatus::Ready);
    assert_eq!(built.document_count, 1);
    assert_eq!(built.chunk_count, 3);
    assert_eq!(built.stale_reason, None);

    assert_eq!(count(&db, "SELECT COUNT(*) FROM index_generations"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 3);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 3);

    // The FTS mirror uses the item title and `heading + "\n" + content`, and
    // both rows are bound to the same generation.
    let expected_body = format!("章节\n{}", text.chars().take(40).collect::<String>());
    db.read(|conn| {
        let (generation, title, body, chunker_version): (i64, String, String, String) = conn
            .query_row(
                "SELECT c.generation, f.title, f.body, c.chunker_version \
                 FROM chunks c JOIN chunks_fts f ON f.chunk_id = c.id \
                 ORDER BY c.ordinal ASC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("joined chunk row");
        assert_eq!(generation, 1);
        assert_eq!(title, "代际测试");
        assert_eq!(body, expected_body);
        assert_eq!(chunker_version, "1");
        Ok(())
    })
    .expect("inspect chunks");

    // A second ensure with the same version is a no-op.
    let again = ensure_current(&db, &TestChunker::new("1")).expect("no-op ensure");
    assert_eq!(again, built);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM index_generations"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 3);
}

#[test]
fn chunks_fts_body_concatenates_heading_and_content() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "带标题");
    insert_document(&db, DOC_A1, ITEM_A, 1, "标题条目 正文只有普通内容");
    insert_item(&db, ITEM_B, "无标题");
    insert_document(&db, DOC_B, ITEM_B, 1, "无标题条目 正文只有普通内容");

    let built = ensure_current(&db, &HeadingChunker).expect("build heading chunks");
    assert_eq!(built.chunk_count, 2);

    // `记忆系统` only occurs in the assigned heading, never in either body. A
    // content-only FTS mirror would return zero rows here.
    let hits = db
        .read(|conn| search_chunks(conn, "记忆系统", 10, 1, &SearchFilters::none()))
        .expect("search a heading-only term");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id().to_string(), ITEM_A);
    assert_eq!(hits[0].content(), "标题条目 正文只有普通内容");

    // Both bodies remain searchable.
    let content_hits = db
        .read(|conn| search_chunks(conn, "普通内容", 10, 1, &SearchFilters::none()))
        .expect("search the body");
    assert_eq!(content_hits.len(), 2);

    db.read(|conn| {
        let with_heading: String = conn
            .query_row(
                "SELECT body FROM chunks_fts WHERE item_id = ?1",
                [ITEM_A],
                |row| row.get(0),
            )
            .expect("body with heading");
        let without_heading: String = conn
            .query_row(
                "SELECT body FROM chunks_fts WHERE item_id = ?1",
                [ITEM_B],
                |row| row.get(0),
            )
            .expect("body without heading");
        assert_eq!(with_heading, "记忆系统\n标题条目 正文只有普通内容");
        assert_eq!(without_heading, "无标题条目 正文只有普通内容");
        Ok(())
    })
    .expect("inspect chunks_fts bodies");
}

#[test]
fn chunker_version_change_creates_a_new_generation_and_keeps_the_previous() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, "generationneedle 第一代索引");

    let first = ensure_current(&db, &TestChunker::new("1")).expect("first build");
    assert_eq!(first.active_generation, 1);

    let stale = status(&db, "2").expect("status after version bump");
    assert_eq!(stale.active_generation, 1);
    assert_eq!(stale.chunker_version, "1");
    assert_eq!(
        stale.stale_reason.as_deref(),
        Some("chunker_version_changed")
    );

    let second = ensure_current(&db, &TestChunker::new("2")).expect("rebuild");
    assert_eq!(second.active_generation, 2);
    assert_eq!(second.status, GenerationStatus::Ready);
    assert_eq!(second.stale_reason, None);
    assert_eq!(generations(&db), vec![1, 2]);
    assert_eq!(status(&db, "2").expect("current status").stale_reason, None);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM chunks WHERE generation = 2"),
        1
    );
}

#[test]
fn rebuild_keeps_the_old_generation_readable_until_it_commits() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, "数据库设计 检索仍然可用");
    let first = ensure_current(&db, &TestChunker::new("1")).expect("first build");
    assert_eq!(first.active_generation, 1);

    /// During `rebuild` this chunker reads through a *separate* connection and
    /// asserts the old generation is still visible while the writer transaction
    /// is open.
    struct ProbeChunker<'a> {
        version: String,
        db: &'a Db,
        observed: Mutex<Vec<usize>>,
    }

    impl Chunker for ProbeChunker<'_> {
        fn version(&self) -> &str {
            &self.version
        }

        fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
            let hits = self.db.read(|conn| {
                let generation = active_generation(conn)?;
                search_chunks(conn, "数据库设计", 10, generation, &SearchFilters::none())
            })?;
            self.observed
                .lock()
                .expect("observed lock")
                .push(hits.len());
            split_document(document, 40)
        }
    }

    let probe = ProbeChunker {
        version: "2".to_owned(),
        db: &db,
        observed: Mutex::new(Vec::new()),
    };
    let second = ensure_current(&db, &probe).expect("rebuild");
    assert_eq!(second.active_generation, 2);

    let observed = probe.observed.lock().expect("observed lock");
    assert_eq!(observed.len(), 1, "one document was re-chunked");
    assert!(
        observed.iter().all(|count| *count > 0),
        "the old generation disappeared during the rebuild: {observed:?}"
    );

    // Both generations remain queryable after the commit.
    for generation in [1, 2] {
        let hits = db
            .read(|conn| search_chunks(conn, "数据库设计", 10, generation, &SearchFilters::none()))
            .expect("search a generation");
        assert_eq!(hits.len(), 1, "generation {generation}");
    }
}

#[test]
fn active_generation_ignores_building_and_failed_rows() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, "数据库设计");
    assert_eq!(
        ensure_current(&db, &TestChunker::new("1"))
            .expect("first build")
            .active_generation,
        1
    );

    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (2, 'stale', 'building', 0, 0, ?1)",
                [now],
            )
            .expect("insert a building generation");
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (3, 'broken', 'failed', 0, 0, ?1)",
                [now],
            )
            .expect("insert a failed generation");
        Ok(())
    })
    .expect("seed non-ready generations");

    let active = db.read(active_generation).expect("active generation");
    assert_eq!(active, 1, "only ready generations are active");

    let current = status(&db, "1").expect("status");
    assert_eq!(current.active_generation, 1);
    assert_eq!(current.status, GenerationStatus::Ready);
    assert_eq!(current.stale_reason, None);

    // `ensure_current` with the matching version must not rebuild just because
    // unrelated building/failed rows exist.
    ensure_current(&db, &TestChunker::new("1")).expect("no-op ensure");
    assert_eq!(generations(&db), vec![1, 2, 3]);
}

#[test]
fn stale_building_rows_are_retired_before_the_next_rebuild() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, "数据库设计");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (2, 'crashed', 'building', 0, 0, ?1)",
                [now],
            )
            .expect("insert a residual building generation");
        Ok(())
    })
    .expect("seed residual generation");

    let rebuilt = rebuild(&db, &TestChunker::new("2")).expect("rebuild");
    assert_eq!(rebuilt.active_generation, 3);

    let building = count(
        &db,
        "SELECT COUNT(*) FROM index_generations WHERE status = 'building'",
    );
    assert_eq!(building, 0);
    let failed = count(
        &db,
        "SELECT COUNT(*) FROM index_generations WHERE status = 'failed'",
    );
    assert_eq!(failed, 1);
}

#[test]
fn prune_keeps_the_current_and_previous_generation_only() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "代际测试");
    insert_document(&db, DOC_A1, ITEM_A, 1, "数据库设计");

    ensure_current(&db, &TestChunker::new("1")).expect("generation 1");
    ensure_current(&db, &TestChunker::new("2")).expect("generation 2");
    ensure_current(&db, &TestChunker::new("3")).expect("generation 3");
    assert_eq!(generations(&db), vec![2, 3]);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM chunks WHERE generation = 1"),
        0
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM chunks_fts WHERE generation = 1"),
        0
    );

    // Recreate a not-yet-pruned older generation, with a chunk, its FTS mirror
    // and an embedding, then prove `prune_generations` removes all of it.
    let now = ts_to_micros(base_time());
    let chunk_id = "123e4567-e89b-42d3-a456-426614174107";
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (1, 'manual', 'failed', 1, 1, ?1)",
                [now],
            )
            .expect("insert an older generation");
        transaction
            .execute(
                "INSERT INTO chunks(\
                 id, document_id, item_id, revision, generation, ordinal, heading, \
                 content, content_hash, char_start, char_end, chunker_version, created_at\
                 ) VALUES (?1, ?2, ?3, 1, 1, 0, NULL, '旧代际', ?4, 0, 3, 'manual', ?5)",
                params![chunk_id, DOC_A1, ITEM_A, HASH, now],
            )
            .expect("insert an old chunk");
        transaction
            .execute(
                "INSERT INTO chunks_fts(chunk_id, item_id, generation, title, body) \
                 VALUES (?1, ?2, 1, '代际测试', '旧代际')",
                params![chunk_id, ITEM_A],
            )
            .expect("insert old FTS");
        transaction
            .execute(
                "INSERT INTO embedding_generations(\
                 generation, index_generation, provider_id, model, dimensions, status, \
                 chunk_count, created_at\
                 ) VALUES (1, 1, 'test', 'test-model', 3, 'ready', 1, ?1)",
                [now],
            )
            .expect("insert an embedding generation");
        transaction
            .execute(
                "INSERT INTO chunk_embeddings(\
                 chunk_id, generation, item_id, dimensions, vector, content_hash, created_at\
                 ) VALUES (?1, 1, ?2, 3, X'000000', ?3, ?4)",
                params![chunk_id, ITEM_A, HASH, now],
            )
            .expect("insert an embedding");
        Ok(())
    })
    .expect("seed an old generation");

    let removed = prune_generations(&db).expect("prune");
    assert_eq!(removed, 1);
    assert_eq!(generations(&db), vec![2, 3]);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM chunks WHERE generation = 1"),
        0
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM chunks_fts WHERE generation = 1"),
        0
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunk_embeddings"), 0);

    assert_eq!(prune_generations(&db).expect("second prune"), 0);
    assert_eq!(generations(&db), vec![2, 3]);
}

// ---------------------------------------------------------------------------
// Per-document indexing
// ---------------------------------------------------------------------------

#[test]
fn index_document_is_immediately_searchable_and_refreshes_counts() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "第一份文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "初始内容 数据库设计");
    let built = ensure_current(&db, &TestChunker::new("1")).expect("first build");
    assert_eq!(built.document_count, 1);
    assert_eq!(built.chunk_count, 1);

    insert_item(&db, ITEM_B, "第二份文档");
    insert_document(&db, DOC_B, ITEM_B, 1, "第二份 独特检索词");
    let document = domain_document(DOC_B, ITEM_B, 1, "第二份 独特检索词");
    let inserted =
        index_document(&db, &TestChunker::new("1"), &document, 1).expect("index the new document");
    assert_eq!(inserted, 1);

    let hits = db
        .read(|conn| search_chunks(conn, "独特检索词", 10, 1, &SearchFilters::none()))
        .expect("search the new chunk");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_id().to_string(), DOC_B);

    let current = status(&db, "1").expect("status after indexing");
    assert_eq!(current.document_count, 2);
    assert_eq!(current.chunk_count, 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 2);

    // Indexing the same document again replaces its rows instead of appending.
    let again = index_document(&db, &TestChunker::new("1"), &document, 1)
        .expect("re-index the same document");
    assert_eq!(again, 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 2);
    assert_eq!(duplicate_chunk_rows(&db), 0);
}

#[test]
fn index_document_requires_a_ready_generation_and_an_existing_item() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "第一份文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "数据库设计");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let document = domain_document(DOC_A1, ITEM_A, 1, "数据库设计");
    let missing =
        index_document(&db, &TestChunker::new("1"), &document, 99).expect_err("unknown generation");
    assert_eq!(missing.code(), inflow_domain::ErrorCode::InvalidParams);

    let zero =
        index_document(&db, &TestChunker::new("1"), &document, 0).expect_err("zero generation");
    assert_eq!(zero.code(), inflow_domain::ErrorCode::InvalidParams);

    // A domain document whose item was never inserted fails before any chunk
    // row is written (the foreign key would also reject it).
    let orphan = domain_document(DOC_MISSING, MISSING_ITEM, 1, "数据库设计");
    let error = index_document(&db, &TestChunker::new("1"), &orphan, 1).expect_err("missing item");
    assert_eq!(error.code(), inflow_domain::ErrorCode::ItemNotFound);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 1);
}

#[test]
fn reindex_item_replaces_chunks_without_duplicates() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "多文档条目");
    insert_document(&db, DOC_A1, ITEM_A, 1, "第一份 数据库设计");
    insert_document(&db, DOC_A2, ITEM_A, 2, "第二份 索引代际");
    insert_item(&db, ITEM_B, "其他条目");
    insert_document(&db, DOC_B, ITEM_B, 1, "其他 数据库设计");

    let built = ensure_current(&db, &TestChunker::new("1")).expect("first build");
    assert_eq!(built.document_count, 3);
    assert_eq!(built.chunk_count, 3);

    let item = ItemId::parse(ITEM_A, "item_id").expect("item id");
    let inserted =
        reindex_item(&db, &TestChunker::new("1"), item, 1).expect("reindex the first item");
    assert_eq!(inserted, 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 3);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 3);
    assert_eq!(duplicate_chunk_rows(&db), 0);
    assert_eq!(status(&db, "1").expect("status").document_count, 3);

    // Replace the canonical text, reindex, and prove the old chunk is gone and
    // the new text is searchable.
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE documents SET canonical_text = ?1 WHERE id = ?2",
                params!["更新后的内容 重解析词", DOC_A1],
            )
            .expect("update the canonical text");
        Ok(())
    })
    .expect("update the document");

    let inserted =
        reindex_item(&db, &TestChunker::new("1"), item, 1).expect("reindex after re-parse");
    assert_eq!(inserted, 2);
    let hits = db
        .read(|conn| search_chunks(conn, "重解析词", 10, 1, &SearchFilters::none()))
        .expect("search the reindexed chunk");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_id().to_string(), DOC_A1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 3);
    assert_eq!(duplicate_chunk_rows(&db), 0);
}

/// A chunker whose heading never appears in the body text.
struct HeadingOnlyChunker;

impl Chunker for HeadingOnlyChunker {
    fn version(&self) -> &str {
        "1"
    }

    fn chunk(&self, _document: &Document) -> Result<Vec<ChunkDraft>> {
        Ok(vec![ChunkDraft::new(
            "正文内容里没有那个词",
            Some("独家章节标题"),
            0,
            10,
        )?])
    }
}

#[test]
fn a_word_that_only_appears_in_the_heading_is_still_searchable() {
    // The legacy repository indexed `heading + "\n" + content`, so dropping the
    // heading from the FTS body would silently lose recall for section words.
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "正文内容里没有那个词");
    ensure_current(&db, &HeadingOnlyChunker).expect("build the index");

    let hits = db
        .read(|conn| search_chunks(conn, "独家章节", 10, 1, &SearchFilters::none()))
        .expect("search the heading word");
    assert_eq!(hits.len(), 1, "the heading is part of the indexed body");
    assert_eq!(hits[0].content(), "正文内容里没有那个词");

    // And a body word still matches too.
    let body_hits = db
        .read(|conn| search_chunks(conn, "正文内容", 10, 1, &SearchFilters::none()))
        .expect("search the body word");
    assert_eq!(body_hits.len(), 1);
}

// ---------------------------------------------------------------------------
// Indexing inside the caller's transaction (M1.5 / T1)
// ---------------------------------------------------------------------------

#[test]
fn index_document_in_transaction_commits_with_the_callers_writes() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "第一份文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "初始内容 数据库设计");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let item = domain_item(ITEM_B, "事务内条目");
    let document = domain_document(DOC_B, ITEM_B, 1, "事务内文档 独特检索词");
    let inserted = db
        .write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_document(transaction, &document, item.title())?;
            index_document_in_transaction(transaction, &TestChunker::new("1"), &document, 1)
        })
        .expect("commit the caller's transaction");

    assert_eq!(inserted, 1);
    let hits = db
        .read(|conn| search_chunks(conn, "独特检索词", 10, 1, &SearchFilters::none()))
        .expect("search the new chunk");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_id().to_string(), DOC_B);

    // The generation counts are refreshed from the rows written in the same
    // transaction, so the second document is visible immediately.
    let current = status(&db, "1").expect("status after the commit");
    assert_eq!(current.document_count, 2);
    assert_eq!(current.chunk_count, 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 2);
}

#[test]
fn a_caller_failure_rolls_back_the_item_document_and_chunks() {
    let (_dir, db) = temp_db();
    let kept_item = domain_item(ITEM_A, "第一份文档");
    let kept_document = domain_document(DOC_A1, ITEM_A, 1, "初始内容 数据库设计");
    db.write(|transaction| {
        repositories::insert_item(transaction, &kept_item)?;
        repositories::add_document(transaction, &kept_document, kept_item.title())
    })
    .expect("insert the kept item and document");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let item = domain_item(ITEM_B, "会被回滚的条目");
    let document = domain_document(DOC_B, ITEM_B, 1, "会被回滚的文档");
    let error = db
        .write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_document(transaction, &document, item.title())?;
            index_document_in_transaction(transaction, &TestChunker::new("1"), &document, 1)?;
            Err::<usize, inflow_domain::IwError>(inflow_domain::IwError::storage(
                "the caller aborted after indexing",
            ))
        })
        .expect_err("the caller's error must win");
    assert_eq!(error.code(), inflow_domain::ErrorCode::StorageError);

    // No row from the aborted transaction survives, and the generation counts
    // still describe the rows of the committed document only.
    assert_eq!(count(&db, "SELECT COUNT(*) FROM items"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM documents"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM documents_fts"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 1);
    assert_eq!(duplicate_chunk_rows(&db), 0);
    let current = status(&db, "1").expect("status after the rollback");
    assert_eq!(current.document_count, 1);
    assert_eq!(current.chunk_count, 1);
    let hits = db
        .read(|conn| search_chunks(conn, "会被回滚", 10, 1, &SearchFilters::none()))
        .expect("search after the rollback");
    assert!(hits.is_empty(), "rolled-back chunks must not be searchable");
}

/// A chunker that always fails, so the caller's transaction has to roll back.
struct FailingChunker;

impl Chunker for FailingChunker {
    fn version(&self) -> &str {
        "1"
    }

    fn chunk(&self, _document: &Document) -> Result<Vec<ChunkDraft>> {
        Err(inflow_domain::IwError::storage(
            "the chunker failed on purpose",
        ))
    }
}

#[test]
fn a_failing_chunker_rolls_back_the_callers_writes() {
    let (_dir, db) = temp_db();
    let kept_item = domain_item(ITEM_A, "第一份文档");
    let kept_document = domain_document(DOC_A1, ITEM_A, 1, "初始内容 数据库设计");
    db.write(|transaction| {
        repositories::insert_item(transaction, &kept_item)?;
        repositories::add_document(transaction, &kept_document, kept_item.title())
    })
    .expect("insert the kept item and document");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let item = domain_item(ITEM_B, "故障分块条目");
    let document = domain_document(DOC_B, ITEM_B, 1, "故障分块文档");
    let error = db
        .write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_document(transaction, &document, item.title())?;
            index_document_in_transaction(transaction, &FailingChunker, &document, 1)
        })
        .expect_err("the chunker failure must abort the transaction");
    assert_eq!(error.code(), inflow_domain::ErrorCode::StorageError);

    // The caller's own item and document disappear together with the chunks
    // that were never written; the first document is untouched.
    assert_eq!(count(&db, "SELECT COUNT(*) FROM items"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM documents"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM documents_fts"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 1);
}

#[test]
fn index_document_in_transaction_requires_a_ready_generation_and_is_idempotent() {
    let (_dir, db) = temp_db();
    insert_item(&db, ITEM_A, "第一份文档");
    insert_document(&db, DOC_A1, ITEM_A, 1, "初始内容 数据库设计");
    ensure_current(&db, &TestChunker::new("1")).expect("first build");

    let item = domain_item(ITEM_B, "重复索引条目");
    let document = domain_document(DOC_B, ITEM_B, 1, "重复索引文档 幂等检索词");
    db.write(|transaction| {
        repositories::insert_item(transaction, &item)?;
        repositories::add_document(transaction, &document, item.title())
    })
    .expect("insert the second item and document");

    // Missing, non-existent and non-positive generations are refused before a
    // single chunk row is written.
    for generation in [0, 2, 99] {
        let error = db
            .write(|transaction| {
                index_document_in_transaction(
                    transaction,
                    &TestChunker::new("1"),
                    &document,
                    generation,
                )
            })
            .expect_err("a non-ready generation must be rejected");
        assert_eq!(
            error.code(),
            inflow_domain::ErrorCode::InvalidParams,
            "generation {generation}"
        );
    }
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 1);

    // Two in-transaction writes replace the document's chunk instead of
    // appending a second row.
    for _ in 0..2 {
        let inserted = db
            .write(|transaction| {
                index_document_in_transaction(transaction, &TestChunker::new("1"), &document, 1)
            })
            .expect("index the document inside a transaction");
        assert_eq!(inserted, 1);
    }
    assert_eq!(duplicate_chunk_rows(&db), 0);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 2);
    assert_eq!(status(&db, "1").expect("status").chunk_count, 2);

    // The public entry point delegates to the same implementation, so it
    // replaces the rows with identical results instead of stacking a third one.
    let inserted =
        index_document(&db, &TestChunker::new("1"), &document, 1).expect("index_document");
    assert_eq!(inserted, 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks"), 2);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM chunks_fts"), 2);
    assert_eq!(duplicate_chunk_rows(&db), 0);
    assert_eq!(status(&db, "1").expect("status").chunk_count, 2);
}
