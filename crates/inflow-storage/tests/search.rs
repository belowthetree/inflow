//! Integration tests for `inflow_storage::search` (M1, task A2).
//!
//! These cover the query builders in isolation plus both retrieval paths against
//! a real SQLite database built from the v1 schema. Nothing here touches the
//! user data directory: every database lives under `inflow_testkit::TempDataDir`.

use chrono::{Duration, TimeZone, Utc};
use inflow_domain::enums::{ItemType, SecurityLevel};
use inflow_domain::models::{Document, SearchResult};
use inflow_domain::retrieval::{ChunkSearchHit, SearchFilters};
use inflow_domain::Result;
use inflow_storage::db::{ts_to_micros, Db};
use inflow_storage::index::{self, ChunkDraft, Chunker};
use inflow_storage::search::{
    build_fts_match, contains_cjk, like_pattern, like_pattern_escaped, make_snippet, search_chunks,
    search_documents, should_use_fts, term_needs_escape, tokenize_search_query,
    DEFAULT_SNIPPET_CHARS, MAX_QUERY_TERMS, MAX_TERM_LENGTH,
};
use inflow_testkit::TempDataDir;
use rusqlite::{params, Connection};

/// A syntactically valid SHA-256 hex digest; the tests never verify content
/// hashes, only that the 64-character `CHECK` is satisfied.
const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const ITEM_NOTE: &str = "123e4567-e89b-42d3-a456-426614174010";
const DOC_NOTE: &str = "123e4567-e89b-42d3-a456-426614174011";
const ITEM_MANUAL: &str = "123e4567-e89b-42d3-a456-426614174012";
const DOC_MANUAL: &str = "123e4567-e89b-42d3-a456-426614174013";
const ITEM_SECRET: &str = "123e4567-e89b-42d3-a456-426614174014";
const DOC_SECRET: &str = "123e4567-e89b-42d3-a456-426614174015";
const ITEM_DELETED: &str = "123e4567-e89b-42d3-a456-426614174016";
const DOC_DELETED: &str = "123e4567-e89b-42d3-a456-426614174017";
const ITEM_WEB: &str = "123e4567-e89b-42d3-a456-426614174018";
const DOC_WEB: &str = "123e4567-e89b-42d3-a456-426614174019";
const ITEM_REVISED: &str = "123e4567-e89b-42d3-a456-426614174020";
const DOC_REVISED_OLD: &str = "123e4567-e89b-42d3-a456-426614174021";
const DOC_REVISED_NEW: &str = "123e4567-e89b-42d3-a456-426614174022";
const ITEM_OR: &str = "123e4567-e89b-42d3-a456-426614174023";
const DOC_OR: &str = "123e4567-e89b-42d3-a456-426614174024";
const ITEM_AND: &str = "123e4567-e89b-42d3-a456-426614174025";
const DOC_AND: &str = "123e4567-e89b-42d3-a456-426614174026";
const ITEM_ESCAPE: &str = "123e4567-e89b-42d3-a456-426614174027";
const DOC_ESCAPE: &str = "123e4567-e89b-42d3-a456-426614174028";
const ITEM_WILDCARD: &str = "123e4567-e89b-42d3-a456-426614174029";
const DOC_WILDCARD: &str = "123e4567-e89b-42d3-a456-426614174030";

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

#[allow(clippy::too_many_arguments)]
fn insert_item(
    conn: &Connection,
    item_id: &str,
    title: &str,
    primary_type: &str,
    security_level: &str,
    category: Option<&str>,
    tags: &[&str],
    updated_at: i64,
    deleted_at: Option<i64>,
    current_revision: u32,
) {
    let tags_json = serde_json::to_string(tags).expect("serialise tags");
    conn.execute(
        "INSERT INTO items(\
         id, title, primary_type, security_level, cloud_policy, current_revision, \
         created_at, updated_at, summary, deleted_at, category, tags_json, format\
         ) VALUES (?1, ?2, ?3, ?4, 'local_only', ?5, ?6, ?7, NULL, ?8, ?9, ?10, NULL)",
        params![
            item_id,
            title,
            primary_type,
            security_level,
            current_revision,
            updated_at,
            updated_at,
            deleted_at,
            category,
            tags_json
        ],
    )
    .expect("insert an item");
}

fn insert_document(
    conn: &Connection,
    document_id: &str,
    item_id: &str,
    title: &str,
    revision: u32,
    body: &str,
) {
    conn.execute(
        "INSERT INTO documents(\
         id, item_id, revision, canonical_text, parser_id, parser_version, \
         content_hash, created_at, source_locator\
         ) VALUES (?1, ?2, ?3, ?4, 'core.text', '1', ?5, ?6, NULL)",
        params![
            document_id,
            item_id,
            revision,
            body,
            HASH,
            ts_to_micros(base_time())
        ],
    )
    .expect("insert a document");
    conn.execute(
        "INSERT INTO documents_fts(document_id, item_id, title, body) VALUES (?1, ?2, ?3, ?4)",
        params![document_id, item_id, title, body],
    )
    .expect("insert a documents_fts row");
}

/// Seed the shared fixture used by the document-level search tests.
fn seed_search_fixture(db: &Db) {
    let base = ts_to_micros(base_time());
    db.write(|transaction| {
        insert_item(
            transaction,
            ITEM_NOTE,
            "数据库笔记",
            "note",
            "normal",
            Some("技术"),
            &["rust", "db"],
            base + 3_600_000_000,
            None,
            1,
        );
        insert_item(
            transaction,
            ITEM_MANUAL,
            "Backup Manual",
            "document",
            "private",
            Some("手册"),
            &["rust"],
            base + 7_200_000_000,
            None,
            1,
        );
        insert_item(
            transaction,
            ITEM_SECRET,
            "秘密",
            "note",
            "secret",
            None,
            &[],
            base + 10_800_000_000,
            None,
            1,
        );
        insert_item(
            transaction,
            ITEM_DELETED,
            "已删除",
            "note",
            "normal",
            None,
            &[],
            base + 14_400_000_000,
            Some(base),
            1,
        );
        insert_item(
            transaction,
            ITEM_WEB,
            "数据库网页",
            "webpage",
            "normal",
            Some("其他"),
            &["db"],
            base + 18_000_000_000,
            None,
            1,
        );
        insert_document(
            transaction,
            DOC_NOTE,
            ITEM_NOTE,
            "数据库笔记",
            1,
            "SQLite 数据库设计与实现",
        );
        insert_document(
            transaction,
            DOC_MANUAL,
            ITEM_MANUAL,
            "Backup Manual",
            1,
            "alpha beta gamma",
        );
        insert_document(
            transaction,
            DOC_SECRET,
            ITEM_SECRET,
            "秘密",
            1,
            "SQLite 数据库秘密",
        );
        insert_document(
            transaction,
            DOC_DELETED,
            ITEM_DELETED,
            "已删除",
            1,
            "SQLite 数据库已删除",
        );
        insert_document(
            transaction,
            DOC_WEB,
            ITEM_WEB,
            "数据库网页",
            1,
            "SQLite 数据库网页",
        );
        Ok(())
    })
    .expect("seed the search fixture");
}

fn documents(db: &Db, query: &str, filters: &SearchFilters) -> Vec<SearchResult> {
    db.read(|conn| search_documents(conn, query, 10, filters))
        .expect("document search")
}

// ---------------------------------------------------------------------------
// Query construction
// ---------------------------------------------------------------------------

#[test]
fn tokenization_rejects_empty_punctuation_only_and_oversized_queries() {
    for query in ["", "   ", "\"'*()-:^", "!!!", "---"] {
        let error = tokenize_search_query(query).expect_err(query);
        assert_eq!(error.code(), inflow_domain::ErrorCode::InvalidQuery);
        assert_eq!(error.details()["field"], "query");
    }

    let too_many = (0..=MAX_QUERY_TERMS)
        .map(|index| format!("term{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    let error = tokenize_search_query(&too_many).expect_err("more than 32 terms");
    assert_eq!(error.code(), inflow_domain::ErrorCode::InvalidQuery);
    assert_eq!(error.details()["max_terms"], MAX_QUERY_TERMS);

    let too_long = "x".repeat(MAX_TERM_LENGTH + 1);
    let error = tokenize_search_query(&too_long).expect_err("term too long");
    assert_eq!(error.code(), inflow_domain::ErrorCode::InvalidQuery);
    assert_eq!(error.details()["max_term_length"], MAX_TERM_LENGTH);
}

#[test]
fn tokenization_deduplicates_case_insensitively_and_keeps_cjk() {
    let tokens = tokenize_search_query("Alpha alpha ALPHA beta 数据库 数据").expect("tokens");
    assert_eq!(tokens, vec!["Alpha", "beta", "数据库", "数据"]);

    let operators = tokenize_search_query("python OR sqlite -- \"x\"").expect("tokens");
    assert_eq!(operators, vec!["python", "OR", "sqlite", "x"]);
    assert_eq!(
        build_fts_match(&operators).expect("match expression"),
        "\"python\" AND \"OR\" AND \"sqlite\" AND \"x\""
    );
}

#[test]
fn fts_match_quotes_terms_and_rejects_unsafe_characters() {
    let tokens = vec!["alpha".to_owned(), "数据库".to_owned()];
    assert_eq!(
        build_fts_match(&tokens).expect("match expression"),
        "\"alpha\" AND \"数据库\""
    );
    assert!(build_fts_match(&[]).is_err());
    assert!(build_fts_match(&["a\"b".to_owned()]).is_err());
    assert!(build_fts_match(&["a\0b".to_owned()]).is_err());
}

#[test]
fn trigram_path_is_chosen_only_when_every_term_has_three_characters() {
    assert!(contains_cjk("数据库"));
    assert!(!contains_cjk("sqlite"));

    assert!(!should_use_fts(&[]));
    assert!(!should_use_fts(&["数据".to_owned()]));
    assert!(should_use_fts(&["数据库".to_owned()]));
    assert!(should_use_fts(&["SQLite".to_owned(), "数据库".to_owned()]));
    assert!(!should_use_fts(&["SQLite".to_owned(), "数据".to_owned()]));
}

#[test]
fn like_patterns_choose_between_the_fast_and_escaped_shape() {
    assert!(!term_needs_escape("数据库"));
    assert!(term_needs_escape("foo_bar"));
    assert!(term_needs_escape("50%"));
    assert!(term_needs_escape(r"back\slash"));

    // Fast shape: wildcards are *not* escaped, and the caller must not append
    // `ESCAPE` (S6: that would disable the trigram LIKE optimisation).
    assert_eq!(like_pattern("abc"), "%abc%");
    assert_eq!(like_pattern("50%"), "%50%%");
    assert!(!like_pattern("50%").contains('\\'));

    // Literal shape used with `LIKE ? ESCAPE '\'`.
    assert_eq!(like_pattern_escaped("abc"), "%abc%");
    assert_eq!(like_pattern_escaped("foo_bar"), r"%foo\_bar%");
    assert_eq!(like_pattern_escaped("50%"), r"%50\%%");
    assert_eq!(like_pattern_escaped(r"a\b"), r"%a\\b%");
}

#[test]
fn snippets_center_the_match_bracket_it_and_mark_cuts() {
    let tokens = vec!["needle".to_owned()];
    let text = format!("{}needle{}", "p".repeat(100), "s".repeat(100));
    let snippet = make_snippet(&text, &tokens, 40);
    assert!(snippet.starts_with('…'), "{snippet}");
    assert!(snippet.ends_with('…'), "{snippet}");
    assert!(snippet.contains("[needle]"), "{snippet}");
    // 20 context characters before the match on each side.
    assert!(snippet.contains(&format!("{}[needle]", "p".repeat(20))));
    assert!(snippet.contains(&format!("[needle]{}", "s".repeat(20))));

    let short = make_snippet("a  needle\n\tb", &tokens, DEFAULT_SNIPPET_CHARS);
    assert_eq!(short, "a [needle] b");

    let no_match = "q".repeat(50);
    let truncated = make_snippet(&no_match, &tokens, 10);
    assert_eq!(truncated, format!("{}…", "q".repeat(10)));
    assert_eq!(make_snippet("short text", &tokens, 100), "short text");
    assert_eq!(make_snippet("   \n\t ", &tokens, 100), "");
}

// ---------------------------------------------------------------------------
// Document-level search
// ---------------------------------------------------------------------------

#[test]
fn document_search_uses_fts_for_long_terms_and_like_for_short_terms() {
    let (_dir, db) = temp_db();
    seed_search_fixture(&db);

    // 4-character CJK term -> trigram MATCH.
    let long = documents(&db, "数据库设计", &SearchFilters::none());
    assert_eq!(long.len(), 1);
    assert_eq!(long[0].item_id().to_string(), ITEM_NOTE);
    assert!(long[0].score() > 0.0, "bm25 score must be positive");
    assert!(!long[0].snippet().is_empty());

    // 3-character CJK term -> the FTS path (the boundary S6 measured).
    let three = documents(&db, "数据库", &SearchFilters::none());
    let mut three_ids: Vec<String> = three.iter().map(|hit| hit.item_id().to_string()).collect();
    three_ids.sort();
    assert_eq!(three_ids, vec![ITEM_NOTE, ITEM_WEB]);
    assert!(three.iter().all(|hit| hit.score() > 0.0));

    // 2-character CJK term -> base-table LIKE, score 0.0, handmade snippet.
    let short = documents(&db, "数据", &SearchFilters::none());
    let ids: Vec<String> = short.iter().map(|hit| hit.item_id().to_string()).collect();
    assert_eq!(ids, vec![ITEM_WEB, ITEM_NOTE]);
    assert!(short.iter().all(|hit| hit.score() == 0.0));
    assert!(
        short.iter().all(|hit| hit.snippet().contains("[数据]")),
        "{}",
        short[0].snippet()
    );

    // ASCII term >= 3 characters also takes the trigram path. Ranking is
    // relevance-based, so only membership and ordering are asserted.
    let ascii = documents(&db, "SQLite", &SearchFilters::none());
    let mut ascii_ids: Vec<String> = ascii.iter().map(|hit| hit.item_id().to_string()).collect();
    ascii_ids.sort();
    assert_eq!(ascii_ids, vec![ITEM_NOTE, ITEM_WEB]);
    assert!(ascii
        .windows(2)
        .all(|pair| pair[0].score() >= pair[1].score()));
}

#[test]
fn document_search_never_returns_secret_or_deleted_items() {
    let (_dir, db) = temp_db();
    seed_search_fixture(&db);

    for query in ["数据库", "数据库设计", "SQLite", "秘密", "已删除"] {
        let hits = documents(&db, query, &SearchFilters::none());
        assert!(
            hits.iter()
                .all(|hit| hit.item_id().to_string() != ITEM_SECRET),
            "{query} leaked a secret item"
        );
        assert!(
            hits.iter()
                .all(|hit| hit.item_id().to_string() != ITEM_DELETED),
            "{query} leaked a deleted item"
        );
    }
}

#[test]
fn document_search_applies_every_filter() {
    let (_dir, db) = temp_db();
    seed_search_fixture(&db);
    let base = base_time();

    let notes = SearchFilters::builder()
        .item_type(ItemType::Note)
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "SQLite", &notes)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_NOTE]
    );

    let category = SearchFilters::builder()
        .category(Some("技术"))
        .expect("category")
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "SQLite", &category)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_NOTE]
    );

    let both_tags = SearchFilters::builder()
        .tags(&["rust".to_owned(), "db".to_owned()])
        .expect("tags")
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "SQLite", &both_tags)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_NOTE]
    );

    let window = SearchFilters::builder()
        .updated_after(base + Duration::hours(3))
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "SQLite", &window)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_WEB]
    );

    let upper_bound = SearchFilters::builder()
        .updated_before(base + Duration::hours(2))
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "SQLite", &upper_bound)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_NOTE]
    );

    let private = SearchFilters::builder()
        .security_level(SecurityLevel::Private)
        .expect("security level")
        .build()
        .expect("filter");
    assert_eq!(
        documents(&db, "alpha", &private)
            .iter()
            .map(|hit| hit.item_id().to_string())
            .collect::<Vec<_>>(),
        vec![ITEM_MANUAL]
    );

    let limited = db
        .read(|conn| search_documents(conn, "SQLite", 1, &SearchFilters::none()))
        .expect("limited search");
    assert_eq!(limited.len(), 1);
}

#[test]
fn document_search_only_matches_the_current_revision() {
    let (_dir, db) = temp_db();
    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        insert_item(
            transaction,
            ITEM_REVISED,
            "修订文档",
            "note",
            "normal",
            None,
            &[],
            now,
            None,
            2,
        );
        insert_document(
            transaction,
            DOC_REVISED_OLD,
            ITEM_REVISED,
            "修订文档",
            1,
            "旧版本独有词 数据旧档",
        );
        insert_document(
            transaction,
            DOC_REVISED_NEW,
            ITEM_REVISED,
            "修订文档",
            2,
            "新版本独有词 数据新档",
        );
        Ok(())
    })
    .expect("seed revisions");

    // FTS path: only the current revision is visible.
    let new_only = documents(&db, "版本独有词", &SearchFilters::none());
    assert_eq!(new_only.len(), 1);
    assert_eq!(new_only[0].document_id().to_string(), DOC_REVISED_NEW);

    // LIKE path: same guard.
    let short = documents(&db, "旧档", &SearchFilters::none());
    assert!(short.is_empty(), "stale revision leaked through LIKE");

    let current = documents(&db, "新档", &SearchFilters::none());
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].document_id().to_string(), DOC_REVISED_NEW);
}

#[test]
fn document_search_treats_fts_operators_and_wildcards_literally() {
    let (_dir, db) = temp_db();
    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        insert_item(
            transaction,
            ITEM_OR,
            "literal OR",
            "note",
            "normal",
            None,
            &[],
            now,
            None,
            1,
        );
        insert_document(
            transaction,
            DOC_OR,
            ITEM_OR,
            "literal OR",
            1,
            "alpha OR beta",
        );
        insert_item(
            transaction,
            ITEM_AND,
            "plain title",
            "note",
            "normal",
            None,
            &[],
            now + 1,
            None,
            1,
        );
        insert_document(
            transaction,
            DOC_AND,
            ITEM_AND,
            "plain title",
            1,
            "alpha and beta",
        );
        Ok(())
    })
    .expect("seed operators");

    // `OR` is a 2-character term, so this query takes the LIKE path; the two
    // clauses are ANDed, exactly as FTS5 receives `"alpha" AND "OR" AND "beta"`.
    let hits = documents(&db, "alpha OR beta", &SearchFilters::none());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].document_id().to_string(), DOC_OR);
}

#[test]
fn document_search_escapes_underscore_terms_but_keeps_plain_like_fast() {
    let (_dir, db) = temp_db();
    let now = ts_to_micros(base_time());
    db.write(|transaction| {
        insert_item(
            transaction,
            ITEM_ESCAPE,
            "literal underscore",
            "note",
            "normal",
            None,
            &[],
            now,
            None,
            1,
        );
        insert_document(
            transaction,
            DOC_ESCAPE,
            ITEM_ESCAPE,
            "literal underscore",
            1,
            "foo_bar marker",
        );
        insert_item(
            transaction,
            ITEM_WILDCARD,
            "wildcard lookalike",
            "note",
            "normal",
            None,
            &[],
            now + 1,
            None,
            1,
        );
        insert_document(
            transaction,
            DOC_WILDCARD,
            ITEM_WILDCARD,
            "wildcard lookalike",
            1,
            "fooXbar marker",
        );
        Ok(())
    })
    .expect("seed escape fixture");

    // `_` is a word character, so the term reaches the LIKE path; it must be
    // escaped (`LIKE ? ESCAPE '\'`), otherwise `_` would match `X`.
    let hits = documents(&db, "foo_bar", &SearchFilters::none());
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].document_id().to_string(), DOC_ESCAPE);

    // Both bodies are matched by the short, unescaped LIKE term.
    let wildcard = documents(&db, "fo", &SearchFilters::none());
    assert_eq!(wildcard.len(), 2);
}

// ---------------------------------------------------------------------------
// Chunk-level search
// ---------------------------------------------------------------------------

/// One-chunk-per-document chunker, enough to exercise the retrieval paths.
struct WholeTextChunker;

impl Chunker for WholeTextChunker {
    fn version(&self) -> &str {
        "test-1"
    }

    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
        let length = u32::try_from(document.canonical_text().chars().count())
            .expect("test documents are short");
        Ok(vec![ChunkDraft::new(
            document.canonical_text(),
            None,
            0,
            length,
        )?])
    }
}

fn chunk_hits(
    db: &Db,
    query: &str,
    generation: i64,
    filters: &SearchFilters,
) -> Vec<ChunkSearchHit> {
    db.read(|conn| search_chunks(conn, query, 10, generation, filters))
        .expect("chunk search")
}

fn seed_chunk_fixture(db: &Db) -> i64 {
    seed_search_fixture(db);
    let status = index::rebuild(db, &WholeTextChunker).expect("build the first generation");
    status.active_generation
}

#[test]
fn chunk_search_stays_inside_the_requested_generation() {
    let (_dir, db) = temp_db();
    let generation = seed_chunk_fixture(&db);

    let hits = chunk_hits(&db, "数据库设计", generation, &SearchFilters::none());
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id().to_string(), ITEM_NOTE);
    assert_eq!(hits[0].chunk_id().to_string().len(), 36);
    // bm25 is reported verbatim on the MATCH path.
    assert!(hits[0].bm25_rank().is_finite());
    assert_ne!(hits[0].bm25_rank(), 0.0);
    assert!(!hits[0].snippet().is_empty());

    // A second, still-building generation with its own chunk must not bleed
    // into generation 1, and generation 1 must not leak into generation 2.
    let now = ts_to_micros(base_time());
    let chunk_id = "123e4567-e89b-42d3-a456-426614174031";
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (2, 'test-2', 'building', 1, 1, ?1)",
                [now],
            )
            .expect("insert generation 2");
        transaction
            .execute(
                "INSERT INTO chunks(\
                 id, document_id, item_id, revision, generation, ordinal, heading, \
                 content, content_hash, char_start, char_end, chunker_version, created_at\
                 ) VALUES (?1, ?2, ?3, 1, 2, 0, NULL, ?4, ?5, 0, 6, 'test-2', ?6)",
                params![
                    chunk_id,
                    DOC_NOTE,
                    ITEM_NOTE,
                    "跨代际独特词 内容",
                    HASH,
                    now
                ],
            )
            .expect("insert a generation-2 chunk");
        transaction
            .execute(
                "INSERT INTO chunks_fts(chunk_id, item_id, generation, title, body) \
                 VALUES (?1, ?2, 2, ?3, ?4)",
                params![chunk_id, ITEM_NOTE, "数据库笔记", "跨代际独特词 内容"],
            )
            .expect("insert generation-2 FTS");
        Ok(())
    })
    .expect("seed generation 2");

    assert!(
        chunk_hits(&db, "跨代际独特词", generation, &SearchFilters::none()).is_empty(),
        "generation 2 content leaked into generation 1"
    );
    let second = chunk_hits(&db, "跨代际独特词", 2, &SearchFilters::none());
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].chunk_id().to_string(), chunk_id);

    // The short-term LIKE path reports no BM25 signal and gets a snippet.
    let like_hits = chunk_hits(&db, "数据", generation, &SearchFilters::none());
    assert_eq!(like_hits.len(), 2);
    assert!(like_hits.iter().all(|hit| hit.bm25_rank() == 0.0));
    assert!(like_hits.iter().all(|hit| hit.snippet().contains("[数据]")));
}

#[test]
fn chunk_search_applies_visibility_filters_and_current_revision() {
    let (_dir, db) = temp_db();
    let generation = seed_chunk_fixture(&db);

    let hits = chunk_hits(&db, "SQLite", generation, &SearchFilters::none());
    let ids: Vec<String> = hits.iter().map(|hit| hit.item_id().to_string()).collect();
    assert!(ids.contains(&ITEM_NOTE.to_string()));
    assert!(ids.contains(&ITEM_WEB.to_string()));
    assert!(!ids.contains(&ITEM_SECRET.to_string()));
    assert!(!ids.contains(&ITEM_DELETED.to_string()));

    let notes = SearchFilters::builder()
        .item_type(ItemType::Note)
        .build()
        .expect("filter");
    let filtered = chunk_hits(&db, "SQLite", generation, &notes);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].item_id().to_string(), ITEM_NOTE);

    let tags = SearchFilters::builder()
        .tags(&["db".to_owned()])
        .expect("tags")
        .build()
        .expect("filter");
    let tagged = chunk_hits(&db, "SQLite", generation, &tags);
    let mut ids: Vec<String> = tagged.iter().map(|hit| hit.item_id().to_string()).collect();
    ids.sort();
    assert_eq!(ids, vec![ITEM_NOTE, ITEM_WEB]);

    // The chunk fixture has one revision per item; a stale revision guard is
    // exercised by the document-level test above and by the index tests.
    assert!(chunk_hits(&db, "数据库设计", 0, &SearchFilters::none()).is_empty());
}

#[test]
fn chunk_search_exposes_the_item_metadata_the_fusion_layer_needs() {
    let (_dir, db) = temp_db();
    let generation = seed_chunk_fixture(&db);
    let hits = chunk_hits(&db, "数据库设计", generation, &SearchFilters::none());
    let hit = &hits[0];
    assert_eq!(hit.title(), "数据库笔记");
    assert_eq!(hit.primary_type(), ItemType::Note);
    assert_eq!(hit.category(), Some("技术"));
    assert_eq!(
        hit.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["rust", "db"]
    );
    assert_eq!(hit.security_level(), SecurityLevel::Normal);
    assert_eq!(hit.content(), "SQLite 数据库设计与实现");
    assert_eq!(hit.document_id().to_string(), DOC_NOTE);
}

#[test]
fn search_rejects_an_empty_query() {
    let (_dir, db) = temp_db();
    let error = db
        .read(|conn| search_documents(conn, "!!!", 10, &SearchFilters::none()))
        .expect_err("punctuation-only query");
    assert_eq!(error.code(), inflow_domain::ErrorCode::InvalidQuery);

    let error = db
        .read(|conn| search_chunks(conn, "", 10, 1, &SearchFilters::none()))
        .expect_err("empty query");
    assert_eq!(error.code(), inflow_domain::ErrorCode::InvalidQuery);
}

#[test]
fn search_matches_category_and_tags_alongside_title_and_body() {
    let (_dir, db) = temp_db();
    let generation = seed_chunk_fixture(&db);

    // 2-character CJK query matching category ("技术") via LIKE path.
    let by_category = documents(&db, "技术", &SearchFilters::none());
    let cat_ids: Vec<String> = by_category
        .iter()
        .map(|h| h.item_id().to_string())
        .collect();
    assert_eq!(cat_ids, vec![ITEM_NOTE]);

    // 3+ character query matching tag ("rust") via FTS supplement path, even
    // though "rust" never appears in title or canonical_text.
    let by_tag_docs = documents(&db, "rust", &SearchFilters::none());
    let mut tag_doc_ids: Vec<String> = by_tag_docs
        .iter()
        .map(|h| h.item_id().to_string())
        .collect();
    tag_doc_ids.sort();
    assert_eq!(tag_doc_ids, vec![ITEM_NOTE, ITEM_MANUAL]);

    let by_tag_chunks = chunk_hits(&db, "rust", generation, &SearchFilters::none());
    let mut tag_chunk_ids: Vec<String> = by_tag_chunks
        .iter()
        .map(|h| h.item_id().to_string())
        .collect();
    tag_chunk_ids.sort();
    assert_eq!(tag_chunk_ids, vec![ITEM_NOTE, ITEM_MANUAL]);

    // Multi-token query combining a body/title token ("Backup") with a tag
    // token ("rust") matches only the item satisfying both.
    let combined = chunk_hits(&db, "Backup rust", generation, &SearchFilters::none());
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].item_id().to_string(), ITEM_MANUAL);

    // Soft-deleted and secret items still stay hidden even if tagged.
    let base = ts_to_micros(base_time());
    let deleted_tagged = "123e4567-e89b-42d3-a456-426614174061";
    let deleted_doc = "123e4567-e89b-42d3-a456-426614174062";
    let secret_tagged = "123e4567-e89b-42d3-a456-426614174063";
    let secret_doc = "123e4567-e89b-42d3-a456-426614174064";
    db.write(|tx| {
        insert_item(
            tx,
            deleted_tagged,
            "已删条目",
            "note",
            "normal",
            Some("专属类别"),
            &["专属标签"],
            base + 1_000_000,
            Some(base + 2_000_000),
            1,
        );
        insert_document(tx, deleted_doc, deleted_tagged, "已删条目", 1, "正文");
        insert_item(
            tx,
            secret_tagged,
            "机密条目",
            "note",
            "secret",
            Some("专属类别"),
            &["专属标签"],
            base + 1_000_000,
            None,
            1,
        );
        insert_document(tx, secret_doc, secret_tagged, "机密条目", 1, "正文");
        Ok(())
    })
    .expect("seed hidden tagged items");
    let next_gen = index::rebuild(&db, &WholeTextChunker)
        .expect("rebuild")
        .active_generation;
    assert!(documents(&db, "专属标签", &SearchFilters::none()).is_empty());
    assert!(chunk_hits(&db, "专属类别", next_gen, &SearchFilters::none()).is_empty());
}
