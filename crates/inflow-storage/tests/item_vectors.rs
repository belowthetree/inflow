//! Item-level vector storage: round trip, identity filtering, neighbour
//! ranking/visibility, corrupt-row skipping, input validation and cascade
//! behaviour.

use std::collections::BTreeMap;

use inflow_domain::ErrorCode;
use inflow_storage::db::Db;
use inflow_storage::entity_vectors::{
    entity_count, index_entities, index_entities_with_guard, live_entity_count, text_hash,
    usage_count, usage_counts, EntityEntry, EntityGuardDecision, EntityKind, MAX_USAGE_COUNT_KEYS,
};
use inflow_storage::item_vectors::{
    backfill_generation, delete_item_vector, item_text_hash, item_vector, item_vector_count,
    mean_normalized, nearest_items, upsert_item_vector, ItemNeighbor, ItemVector, ItemVectorQuery,
    MAX_ITEM_NEIGHBORS,
};
use inflow_storage::vectors::{vector_to_blob, Embedder};
use inflow_testkit::TempDataDir;

const ITEM_A: &str = "11111111-1111-4111-8111-111111111111";
const ITEM_B: &str = "22222222-2222-4222-8222-222222222222";
const ITEM_C: &str = "33333333-3333-4333-8333-333333333333";
const ITEM_D: &str = "44444444-4444-4444-8444-444444444444";
const ITEM_E: &str = "55555555-5555-4555-8555-555555555555";
const ITEM_F: &str = "99999999-9999-4999-8999-999999999999";
const PROVIDER: &str = "fake";
const MODEL: &str = "fake-v1";
/// Sixty-four hex characters, the only shape a stored `text_hash` may take.
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn open_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open");
    (dir, db)
}

fn insert_item(db: &Db, item_id: &str, security_level: &str, deleted_at: Option<i64>) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at, deleted_at)
                 VALUES (?1, 'fixture', 'note', ?2, 'local_only', 1, 1, 1, ?3)",
                rusqlite::params![item_id, security_level, deleted_at],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert item");
}

fn store(db: &Db, item_id: &str, vector: &[f32]) {
    store_revision(db, item_id, 1, vector);
}

fn store_revision(db: &Db, item_id: &str, source_revision: u32, vector: &[f32]) {
    db.write(|transaction| {
        upsert_item_vector(
            transaction,
            item_id,
            source_revision,
            HASH,
            PROVIDER,
            MODEL,
            3,
            vector,
        )
    })
    .expect("upsert item vector");
}

/// Insert a row with the table's `CHECK` constraints deliberately bypassed, so
/// the read paths can be tested against data an older/corrupt writer may leave.
fn insert_raw_vector(db: &Db, item_id: &str, dimensions: i64, blob: &[u8]) {
    let connection = rusqlite::Connection::open(db.path()).expect("raw open");
    connection
        .execute_batch("PRAGMA ignore_check_constraints = ON")
        .expect("ignore check constraints");
    connection
        .execute(
            "INSERT INTO item_vectors(
                 item_id, text_hash, provider_id, model, dimensions, vector, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
            rusqlite::params![item_id, HASH, PROVIDER, MODEL, dimensions, blob],
        )
        .expect("insert raw vector");
}

fn query(vector: Vec<f32>) -> ItemVectorQuery {
    ItemVectorQuery {
        vector,
        provider_id: PROVIDER.to_owned(),
        model: MODEL.to_owned(),
        dimensions: 3,
        exclude_item_id: None,
        limit: MAX_ITEM_NEIGHBORS,
        min_similarity: -1.0,
    }
}

fn ids(hits: &[ItemNeighbor]) -> Vec<&str> {
    hits.iter().map(|hit| hit.item_id.as_str()).collect()
}

fn assert_validation<T: std::fmt::Debug>(result: inflow_domain::Result<T>, field: &str) {
    let error = result.expect_err("call must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], field);
}

/// A valid 36-character item id derived from a small index.
fn entity_item_id(index: usize) -> String {
    format!("{index:08}-1111-4111-8111-111111111111")
}

/// Insert one item with the category/tag columns the usage counters read.
fn insert_entity_item(
    db: &Db,
    item_id: &str,
    category: &str,
    tags_json: &str,
    security_level: &str,
    deleted_at: Option<i64>,
) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at, deleted_at,
                                    category, tags_json)
                 VALUES (?1, 'fixture', 'note', ?2, 'local_only', 1, 1, 1, ?3, ?4, ?5)",
                rusqlite::params![item_id, security_level, deleted_at, category, tags_json],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert an entity item");
}

fn insert_narrative(db: &Db, narrative_id: &str) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                         algorithm_version, revision, created_at, updated_at)
                 VALUES (?1, '项目预算', 'project', '复盘', '控制成本', 'active', 'agent',
                         1, 1, 1, 1)",
                rusqlite::params![narrative_id],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert a narrative");
}

fn link_narrative_item(db: &Db, narrative_id: &str, item_id: &str) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO narrative_items (narrative_id, item_id, added_at) VALUES (?1, ?2, 1)",
                rusqlite::params![narrative_id, item_id],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("link a narrative item");
}

#[test]
fn vectors_round_trip_and_reads_are_identity_scoped() {
    let (_dir, db) = open_db();
    insert_item(&db, ITEM_A, "normal", None);
    insert_item(&db, ITEM_B, "normal", None);
    store(&db, ITEM_A, &[1.0, 0.0, 0.0]);
    store(&db, ITEM_B, &[0.6, 0.8, 0.0]);

    let stored = db
        .read(|connection| item_vector(connection, ITEM_A))
        .expect("read")
        .expect("row");
    assert_eq!(
        stored,
        ItemVector {
            item_id: ITEM_A.to_owned(),
            source_revision: 1,
            text_hash: HASH.to_owned(),
            provider_id: PROVIDER.to_owned(),
            model: MODEL.to_owned(),
            dimensions: 3,
            vector: vec![1.0, 0.0, 0.0],
        }
    );
    assert_eq!(
        db.read(|connection| item_vector(connection, ITEM_C))
            .expect("read missing"),
        None
    );

    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        2
    );
    assert_eq!(
        item_vector_count(&db, PROVIDER, "fake-v2", 3).expect("count"),
        0
    );
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 4).expect("count"),
        0
    );

    // Another identity never sees the rows of this one.
    let mut other_identity = query(vec![1.0, 0.0, 0.0]);
    other_identity.model = "fake-v2".to_owned();
    assert!(nearest_items(&db, &other_identity)
        .expect("search other identity")
        .is_empty());

    // Re-upserting replaces the row instead of adding a second one.
    store(&db, ITEM_A, &[0.0, 1.0, 0.0]);
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        2
    );
    let replaced = db
        .read(|connection| item_vector(connection, ITEM_A))
        .expect("read")
        .expect("row");
    assert_eq!(replaced.vector, vec![0.0, 1.0, 0.0]);

    assert!(db
        .write(|transaction| delete_item_vector(transaction, ITEM_A))
        .expect("delete"));
    assert!(!db
        .write(|transaction| delete_item_vector(transaction, ITEM_A))
        .expect("delete again"));
    assert_eq!(
        db.read(|connection| item_vector(connection, ITEM_A))
            .expect("read after delete"),
        None
    );
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        1
    );
}

#[test]
fn neighbours_are_ranked_filtered_and_limited() {
    let (_dir, db) = open_db();
    for item_id in [ITEM_A, ITEM_B, ITEM_C, ITEM_D, ITEM_E, ITEM_F] {
        insert_item(&db, item_id, "normal", None);
    }
    store(&db, ITEM_A, &[1.0, 0.0, 0.0]);
    store(&db, ITEM_B, &[0.8, 0.6, 0.0]);
    store(&db, ITEM_C, &[0.0, 1.0, 0.0]);
    store(&db, ITEM_D, &[-0.8, 0.6, 0.0]);
    store(&db, ITEM_E, &[0.8, 0.6, 0.0]);
    // Not normalised: the stored score must be clamped to 1.0 rather than 2.0.
    store(&db, ITEM_F, &[2.0, 0.0, 0.0]);

    let hits = nearest_items(&db, &query(vec![1.0, 0.0, 0.0])).expect("search");
    assert_eq!(
        ids(&hits),
        vec![ITEM_A, ITEM_F, ITEM_B, ITEM_E, ITEM_C, ITEM_D]
    );
    let scores: Vec<f64> = hits.iter().map(|hit| hit.similarity).collect();
    for (actual, expected) in scores.iter().zip([1.0, 1.0, 0.8, 0.8, 0.0, -0.8]) {
        assert!((actual - expected).abs() < 1e-6, "{scores:?}");
    }

    let mut above_half = query(vec![1.0, 0.0, 0.0]);
    above_half.min_similarity = 0.5;
    assert_eq!(
        ids(&nearest_items(&db, &above_half).expect("search")),
        vec![ITEM_A, ITEM_F, ITEM_B, ITEM_E]
    );

    let mut above_point_nine = query(vec![1.0, 0.0, 0.0]);
    above_point_nine.min_similarity = 0.9;
    assert_eq!(
        ids(&nearest_items(&db, &above_point_nine).expect("search")),
        vec![ITEM_A, ITEM_F]
    );

    // The threshold is inclusive: a zero similarity row is kept at 0.0.
    let mut above_zero = query(vec![1.0, 0.0, 0.0]);
    above_zero.min_similarity = 0.0;
    assert_eq!(
        ids(&nearest_items(&db, &above_zero).expect("search")),
        vec![ITEM_A, ITEM_F, ITEM_B, ITEM_E, ITEM_C]
    );

    let mut excluded = query(vec![1.0, 0.0, 0.0]);
    excluded.exclude_item_id = Some(ITEM_A.to_owned());
    assert_eq!(
        ids(&nearest_items(&db, &excluded).expect("search")),
        vec![ITEM_F, ITEM_B, ITEM_E, ITEM_C, ITEM_D]
    );

    let mut limited = query(vec![1.0, 0.0, 0.0]);
    limited.limit = 2;
    assert_eq!(
        ids(&nearest_items(&db, &limited).expect("search")),
        vec![ITEM_A, ITEM_F]
    );

    let mut limited_excluded = query(vec![1.0, 0.0, 0.0]);
    limited_excluded.limit = 1;
    limited_excluded.exclude_item_id = Some(ITEM_A.to_owned());
    assert_eq!(
        ids(&nearest_items(&db, &limited_excluded).expect("search")),
        vec![ITEM_F]
    );
}

#[test]
fn soft_deleted_and_secret_items_are_not_neighbours() {
    let (_dir, db) = open_db();
    insert_item(&db, ITEM_A, "normal", None);
    insert_item(&db, ITEM_B, "normal", Some(1));
    insert_item(&db, ITEM_C, "secret", None);
    store(&db, ITEM_A, &[1.0, 0.0, 0.0]);
    store(&db, ITEM_B, &[1.0, 0.0, 0.0]);
    store(&db, ITEM_C, &[1.0, 0.0, 0.0]);

    let hits = nearest_items(&db, &query(vec![1.0, 0.0, 0.0])).expect("search");
    assert_eq!(ids(&hits), vec![ITEM_A]);
    assert_eq!(hits[0].similarity, 1.0);
    // The rows still exist; only visibility filters them out of the result.
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        3
    );
}

#[test]
fn corrupt_rows_are_skipped_by_neighbour_search() {
    let (_dir, db) = open_db();
    for item_id in [ITEM_A, ITEM_B, ITEM_C, ITEM_D] {
        insert_item(&db, item_id, "normal", None);
    }
    store(&db, ITEM_A, &[1.0, 0.0, 0.0]);
    // Undecodable BLOB (not a multiple of four bytes).
    insert_raw_vector(&db, ITEM_B, 3, &[0x00, 0x00]);
    // Decodable BLOB of the wrong width for the query.
    insert_raw_vector(
        &db,
        ITEM_C,
        3,
        &inflow_storage::vectors::vector_to_blob(&[0.5, 0.5]),
    );
    // Decodable but non-finite components.
    insert_raw_vector(
        &db,
        ITEM_D,
        3,
        &inflow_storage::vectors::vector_to_blob(&[f32::NAN, 0.0, 0.0]),
    );

    let hits = nearest_items(&db, &query(vec![1.0, 0.0, 0.0])).expect("search");
    assert_eq!(ids(&hits), vec![ITEM_A]);

    // A single-row read reports the corruption instead of hiding it.
    let error = db
        .read(|connection| item_vector(connection, ITEM_B))
        .expect_err("undecodable row");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

#[test]
fn invalid_upserts_name_the_field() {
    let (_dir, db) = open_db();
    let long = "p".repeat(201);
    let cases = [
        (
            "short",
            HASH.to_owned(),
            PROVIDER,
            MODEL,
            3,
            vec![1.0, 0.0, 0.0],
            "item_id",
        ),
        (
            ITEM_A,
            "a".to_owned(),
            PROVIDER,
            MODEL,
            3,
            vec![1.0, 0.0, 0.0],
            "text_hash",
        ),
        (
            ITEM_A,
            HASH.to_owned(),
            "",
            MODEL,
            3,
            vec![1.0, 0.0, 0.0],
            "provider_id",
        ),
        (
            ITEM_A,
            HASH.to_owned(),
            PROVIDER,
            "",
            3,
            vec![1.0, 0.0, 0.0],
            "model",
        ),
        (
            ITEM_A,
            HASH.to_owned(),
            PROVIDER,
            MODEL,
            0,
            Vec::new(),
            "dimensions",
        ),
        (
            ITEM_A,
            HASH.to_owned(),
            PROVIDER,
            MODEL,
            3,
            vec![1.0, 0.0],
            "vector",
        ),
        (
            ITEM_A,
            HASH.to_owned(),
            PROVIDER,
            MODEL,
            3,
            vec![f32::NAN, 0.0, 0.0],
            "vector",
        ),
    ];
    for (item_id, text_hash, provider_id, model, dimensions, vector, field) in cases {
        let result = db.write(|transaction| {
            upsert_item_vector(
                transaction,
                item_id,
                1,
                &text_hash,
                provider_id,
                model,
                dimensions,
                &vector,
            )
        });
        assert_validation(result, field);
    }
    let result = db.write(|transaction| {
        upsert_item_vector(
            transaction,
            ITEM_A,
            0,
            HASH,
            PROVIDER,
            MODEL,
            3,
            &[1.0, 0.0, 0.0],
        )
    });
    assert_validation(result, "source_revision");
    let result = db.write(|transaction| {
        upsert_item_vector(
            transaction,
            ITEM_A,
            1,
            HASH,
            &long,
            MODEL,
            3,
            &[1.0, 0.0, 0.0],
        )
    });
    assert_validation(result, "provider_id");
}

#[test]
fn invalid_queries_name_the_field() {
    let (_dir, db) = open_db();
    let long = "m".repeat(201);

    let mut invalid = query(Vec::new());
    invalid.dimensions = 0;
    assert_validation(nearest_items(&db, &invalid), "dimensions");

    assert_validation(nearest_items(&db, &query(vec![1.0, 0.0])), "vector");

    let mut invalid = query(vec![f32::NAN, 0.0, 0.0]);
    invalid.min_similarity = -1.0;
    assert_validation(nearest_items(&db, &invalid), "vector");

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.limit = 0;
    assert_validation(nearest_items(&db, &invalid), "limit");

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.limit = MAX_ITEM_NEIGHBORS + 1;
    assert_validation(nearest_items(&db, &invalid), "limit");

    for min_similarity in [f64::NAN, f64::INFINITY, 1.5, -1.5] {
        let mut invalid = query(vec![1.0, 0.0, 0.0]);
        invalid.min_similarity = min_similarity;
        assert_validation(nearest_items(&db, &invalid), "min_similarity");
    }

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.provider_id = String::new();
    assert_validation(nearest_items(&db, &invalid), "provider_id");

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.provider_id = long.clone();
    assert_validation(nearest_items(&db, &invalid), "provider_id");

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.model = long;
    assert_validation(nearest_items(&db, &invalid), "model");

    let mut invalid = query(vec![1.0, 0.0, 0.0]);
    invalid.exclude_item_id = Some("not-a-uuid".to_owned());
    assert_validation(nearest_items(&db, &invalid), "item_id");
}

#[test]
fn mean_normalized_handles_degenerate_sets() {
    assert!(mean_normalized(&[]).is_none());
    assert!(mean_normalized(&[Vec::new()]).is_none());
    assert!(mean_normalized(&[vec![1.0, 0.0], vec![1.0, 0.0, 0.0]]).is_none());
    assert!(mean_normalized(&[vec![0.0, 0.0]]).is_none());
    assert!(mean_normalized(&[vec![1.0, 0.0], vec![-1.0, 0.0]]).is_none());
    assert!(mean_normalized(&[vec![f32::NAN, 0.0]]).is_none());
    assert!(mean_normalized(&[vec![f32::NEG_INFINITY, 0.0]]).is_none());
}

#[test]
fn mean_normalized_returns_a_unit_vector() {
    let mean = mean_normalized(&[vec![3.0, 4.0], vec![0.0, 1.0]]).expect("mean");
    let norm = mean
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-6, "norm must be 1, got {norm}");
    assert!((mean[0] / mean[1] - 1.0 / 3.0).abs() < 1e-5);
    assert!(mean.iter().all(|value| value.is_finite()));
}

#[test]
fn hard_deleting_an_item_cascades_to_its_vector() {
    let (_dir, db) = open_db();
    insert_item(&db, ITEM_A, "normal", None);
    store(&db, ITEM_A, &[1.0, 0.0, 0.0]);
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        1
    );

    db.write(|transaction| {
        transaction
            .execute("DELETE FROM items WHERE id = ?1", rusqlite::params![ITEM_A])
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("delete item");

    assert_eq!(
        db.read(|connection| item_vector(connection, ITEM_A))
            .expect("read after cascade"),
        None
    );
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        0
    );
    assert!(db.foreign_key_violations().expect("fk").is_empty());
}

#[test]
fn item_text_hash_is_order_independent_and_text_sensitive() {
    let first = (
        "11111111-1111-4111-8111-111111111111".to_owned(),
        "a".repeat(64),
    );
    let second = (
        "22222222-2222-4222-8222-222222222222".to_owned(),
        "b".repeat(64),
    );

    let forward = item_text_hash(&[first.clone(), second.clone()]);
    assert_eq!(
        forward,
        item_text_hash(&[second.clone(), first.clone()]),
        "the chunk order must not matter"
    );
    assert_eq!(forward.chars().count(), 64);
    assert!(
        forward
            .chars()
            .all(|character| character.is_ascii_hexdigit() && !character.is_ascii_uppercase()),
        "a stored text hash is lower-case hex: {forward}"
    );

    // Any chunk change (or a chunk appearing/disappearing) changes the hash.
    let edited = (
        "22222222-2222-4222-8222-222222222222".to_owned(),
        "c".repeat(64),
    );
    assert_ne!(forward, item_text_hash(&[first.clone(), edited]));
    assert_ne!(forward, item_text_hash(&[first]));
    assert_ne!(forward, item_text_hash(&[]));

    // The canonical text is one `chunk_id:content_hash` line per chunk, so an
    // empty set hashes the empty string (a known SHA-256 digest).
    assert_eq!(
        item_text_hash(&[]),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn usage_counts_match_per_key_usage_count() {
    let (_dir, db) = open_db();
    let narrative_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    insert_entity_item(
        &db,
        &entity_item_id(1),
        "预算管理",
        r#"["成本控制", "CostControl"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(2),
        "预算管理",
        r#"["成本控制"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(3),
        "其他分类",
        r#"["其他标签"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(4),
        "秘密分类",
        r#"["秘密标签"]"#,
        "secret",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(5),
        "已删除分类",
        r#"["已删除标签"]"#,
        "normal",
        Some(1),
    );
    insert_narrative(&db, narrative_id);
    link_narrative_item(&db, narrative_id, &entity_item_id(1));
    link_narrative_item(&db, narrative_id, &entity_item_id(2));

    let cases: [(EntityKind, &[&str]); 3] = [
        (
            EntityKind::Category,
            &[
                "预算管理",
                "其他分类",
                "秘密分类",
                "已删除分类",
                "不存在的分类",
            ],
        ),
        (
            EntityKind::Tag,
            &[
                "成本控制",
                "CostControl",
                "costcontrol",
                "秘密标签",
                "已删除标签",
                "不存在标签",
            ],
        ),
        (
            EntityKind::Narrative,
            &[narrative_id, "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"],
        ),
    ];
    for (kind, keys) in cases {
        let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        let batched = db
            .read(|connection| usage_counts(connection, kind, &keys))
            .expect("batched usage counts");
        let mut expected = BTreeMap::new();
        for key in &keys {
            let count = db
                .read(|connection| usage_count(connection, kind, key))
                .expect("single usage count");
            if count > 0 {
                expected.insert(key.clone(), count);
            }
        }
        assert_eq!(batched, expected, "kind {kind}");
    }

    // No keys is no query and an empty map.
    let empty = db
        .read(|connection| usage_counts(connection, EntityKind::Category, &[]))
        .expect("empty key list");
    assert!(empty.is_empty());
}

#[test]
fn usage_counts_chunk_more_keys_than_one_query() {
    let (_dir, db) = open_db();
    let keys: Vec<String> = (0..150).map(|index| format!("分类{index:03}")).collect();
    assert!(keys.len() > MAX_USAGE_COUNT_KEYS);
    let across_the_boundary = keys[MAX_USAGE_COUNT_KEYS].clone();
    // Seed both sides of a chunk boundary, one key used twice and the last key.
    insert_entity_item(&db, &entity_item_id(1), &keys[0], "[]", "normal", None);
    insert_entity_item(
        &db,
        &entity_item_id(2),
        &across_the_boundary,
        "[]",
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(3),
        &across_the_boundary,
        "[]",
        "normal",
        None,
    );
    insert_entity_item(&db, &entity_item_id(4), &keys[149], "[]", "normal", None);

    // A duplicate key does not add a second entry or a second count.
    let mut requested = keys.clone();
    requested.push(keys[0].clone());
    let counts = db
        .read(|connection| usage_counts(connection, EntityKind::Category, &requested))
        .expect("chunked usage counts");
    assert_eq!(counts.len(), 3, "{counts:?}");
    assert_eq!(counts.get(&keys[0]), Some(&1));
    assert_eq!(counts.get(&across_the_boundary), Some(&2));
    assert_eq!(counts.get(&keys[149]), Some(&1));
    for key in &keys {
        let single = db
            .read(|connection| usage_count(connection, EntityKind::Category, key))
            .expect("single usage count");
        assert_eq!(
            counts.get(key).copied().unwrap_or(0),
            single,
            "key {key} disagrees with usage_count"
        );
    }
}

#[test]
fn usage_counts_exclude_secret_and_soft_deleted_items() {
    let (_dir, db) = open_db();
    insert_entity_item(
        &db,
        &entity_item_id(1),
        "可见分类",
        r#"["可见标签"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(2),
        "可见分类",
        r#"["可见标签"]"#,
        "secret",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(3),
        "可见分类",
        r#"["可见标签"]"#,
        "normal",
        Some(1),
    );

    let categories = db
        .read(|connection| usage_counts(connection, EntityKind::Category, &["可见分类".to_owned()]))
        .expect("category counts");
    assert_eq!(categories.get("可见分类"), Some(&1));

    let tags = db
        .read(|connection| usage_counts(connection, EntityKind::Tag, &["可见标签".to_owned()]))
        .expect("tag counts");
    assert_eq!(tags.get("可见标签"), Some(&1));
}

#[test]
fn usage_counts_keep_the_caller_spelling_of_each_key() {
    let (_dir, db) = open_db();
    insert_entity_item(
        &db,
        &entity_item_id(1),
        "预算管理",
        r#"["CostControl"]"#,
        "normal",
        None,
    );

    // Tags match case-insensitively, but every requested spelling keeps its own
    // entry and receives the same count.
    let keys = vec![
        "CostControl".to_owned(),
        "costcontrol".to_owned(),
        "COSTCONTROL".to_owned(),
    ];
    let counts = db
        .read(|connection| usage_counts(connection, EntityKind::Tag, &keys))
        .expect("tag counts");
    assert_eq!(counts.len(), keys.len(), "{counts:?}");
    for key in &keys {
        assert_eq!(counts.get(key), Some(&1), "key {key}");
    }

    let categories = db
        .read(|connection| usage_counts(connection, EntityKind::Category, &["预算管理".to_owned()]))
        .expect("category counts");
    assert_eq!(categories.len(), 1);
    assert_eq!(categories.get("预算管理"), Some(&1));
}

// ----------------------------------------------------------------------
// M4 T4.3d: single-scan backfill and grouped live entity counts
// ----------------------------------------------------------------------

/// Deterministic provider: every text maps to the same unit vector, which is all
/// `index_entities` needs here (the counts under test never read a vector).
struct FixedEmbedder;

impl Embedder for FixedEmbedder {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn model(&self) -> &str {
        MODEL
    }

    fn dimensions(&self) -> u32 {
        3
    }

    fn embed(&self, texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0]).collect())
    }
}

fn entity_entry(kind: EntityKind, key: &str) -> EntityEntry {
    EntityEntry {
        kind,
        key: key.to_owned(),
        text: key.to_owned(),
    }
}

/// Fixture identities for the chunk-vector seeding below.
const EMBEDDING_GENERATION: i64 = 1;
const INDEX_GENERATION: i64 = 1;
const CHUNK_DIMENSIONS: usize = 4;

fn chunk_document_id(index: usize) -> String {
    format!("{index:08}-dddd-4ddd-8ddd-dddddddddddd")
}

fn chunk_id(seed: usize, index: usize) -> String {
    format!("{seed:04}{index:04}-cccc-4ccc-8ccc-cccccccccccc")
}

/// A distinct 64-character content hash per chunk.
fn chunk_content_hash(seed: usize, index: usize) -> String {
    format!("{seed:04x}{index:060x}")
}

/// Seed one item with a document, one chunk per blob and the matching
/// `chunk_embeddings` rows of the fixture generation.
fn seed_chunk_vectors(db: &Db, seed: usize, item_id: &str, document_id: &str, blobs: &[Vec<u8>]) {
    db.write(|transaction| {
        let to_storage =
            |error: rusqlite::Error| inflow_domain::IwError::storage(error.to_string());
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at)
                 VALUES (?1, 'fixture', 'note', 'normal', 'local_only', 1, 1, 1)",
                rusqlite::params![item_id],
            )
            .map_err(to_storage)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO index_generations(
                     generation, chunker_version, status, document_count, chunk_count, created_at)
                 VALUES (?1, 'v1', 'ready', 1, ?2, 1)",
                rusqlite::params![INDEX_GENERATION, blobs.len() as i64],
            )
            .map_err(to_storage)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO embedding_generations(
                     generation, index_generation, provider_id, model, dimensions, status,
                     chunk_count, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'building', 0, 1)",
                rusqlite::params![
                    EMBEDDING_GENERATION,
                    INDEX_GENERATION,
                    PROVIDER,
                    MODEL,
                    CHUNK_DIMENSIONS as i64
                ],
            )
            .map_err(to_storage)?;
        transaction
            .execute(
                "INSERT INTO documents(id, item_id, revision, canonical_text, parser_id,
                                       parser_version, content_hash, created_at)
                 VALUES (?1, ?2, 1, 'body', 'plain', 'v1', ?3, 1)",
                rusqlite::params![document_id, item_id, chunk_content_hash(seed, 0)],
            )
            .map_err(to_storage)?;
        for (index, blob) in blobs.iter().enumerate() {
            let chunk = chunk_id(seed, index);
            let hash = chunk_content_hash(seed, index);
            transaction
                .execute(
                    "INSERT INTO chunks(id, document_id, item_id, revision, generation, ordinal,
                                        content, content_hash, char_start, char_end,
                                        chunker_version, created_at)
                     VALUES (?1, ?2, ?3, 1, ?4, ?5, 'body', ?6, 0, 4, 'v1', 1)",
                    rusqlite::params![
                        chunk,
                        document_id,
                        item_id,
                        INDEX_GENERATION,
                        index as i64,
                        hash
                    ],
                )
                .map_err(to_storage)?;
            transaction
                .execute(
                    "INSERT INTO chunk_embeddings(chunk_id, generation, item_id, dimensions,
                                                  vector, content_hash, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                    rusqlite::params![
                        chunk,
                        EMBEDDING_GENERATION,
                        item_id,
                        CHUNK_DIMENSIONS as i64,
                        blob,
                        hash
                    ],
                )
                .map_err(to_storage)?;
        }
        Ok(())
    })
    .expect("seed chunk vectors");
}

#[test]
fn live_entity_count_matches_per_row_usage_counts() {
    let (_dir, db) = open_db();
    let narrative_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let missing_narrative = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    insert_entity_item(
        &db,
        &entity_item_id(1),
        "预算管理",
        r#"["成本控制", "CostControl"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(2),
        "预算管理",
        r#"["成本控制"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(3),
        "其他分类",
        r#"["costcontrol", "计划"]"#,
        "normal",
        None,
    );
    insert_entity_item(&db, &entity_item_id(4), "Alpha", "[]", "normal", None);
    insert_entity_item(
        &db,
        &entity_item_id(5),
        "alpha",
        r#"["COSTCONTROL"]"#,
        "normal",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(6),
        "秘密分类",
        r#"["秘密标签"]"#,
        "secret",
        None,
    );
    insert_entity_item(
        &db,
        &entity_item_id(7),
        "已删除分类",
        r#"["已删除标签"]"#,
        "normal",
        Some(1),
    );
    // A visible item without a category: its tags are live, its (absent)
    // category is not a label anyone can match.
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at, tags_json)
                 VALUES (?1, 'fixture', 'note', 'normal', 'local_only', 1, 1, 1, ?2)",
                rusqlite::params![entity_item_id(8), r#"["仅标签"]"#],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert an item without a category");
    insert_narrative(&db, narrative_id);
    link_narrative_item(&db, narrative_id, &entity_item_id(1));

    let categories = [
        "预算管理",
        "其他分类",
        "Alpha",
        "alpha",
        "秘密分类",
        "已删除分类",
        "已停用分类",
    ];
    let tags = [
        "成本控制",
        "CostControl",
        "costcontrol",
        "COSTCONTROL",
        "计划",
        "秘密标签",
        "已删除标签",
        "仅标签",
        "孤立标签",
    ];

    let mut entries: Vec<EntityEntry> = Vec::new();
    for key in categories {
        entries.push(entity_entry(EntityKind::Category, key));
    }
    for key in tags {
        entries.push(entity_entry(EntityKind::Tag, key));
    }
    entries.push(entity_entry(EntityKind::Narrative, narrative_id));
    entries.push(entity_entry(EntityKind::Narrative, missing_narrative));

    let embedder = FixedEmbedder;
    // No entity row yet, so nothing can be live even though items exist.
    for kind in EntityKind::ALL {
        assert_eq!(
            live_entity_count(&db, &embedder, kind).expect("empty live count"),
            0,
            "{kind}"
        );
    }
    assert_eq!(
        index_entities(&db, &embedder, &entries).expect("index entity vectors"),
        entries.len()
    );

    // The batched count agrees with the per-row counter on every stored row:
    // multi-category, multi-tag, case variants, a soft-deleted and a secret
    // item, and orphan labels no visible item uses.
    let cases: [(EntityKind, &[&str], u64, u64); 2] = [
        (
            EntityKind::Category,
            &categories,
            categories.len() as u64,
            4,
        ),
        (EntityKind::Tag, &tags, tags.len() as u64, 6),
    ];
    for (kind, keys, rows, live) in cases {
        assert_eq!(
            entity_count(&db, &embedder, kind).expect("entity rows"),
            rows,
            "{kind}"
        );
        let expected = keys
            .iter()
            .filter(|key| {
                db.read(|connection| usage_count(connection, kind, key))
                    .expect("single usage count")
                    > 0
            })
            .count() as u64;
        assert_eq!(
            live_entity_count(&db, &embedder, kind).expect("live"),
            expected,
            "{kind} must agree with the rows usage_count still reports"
        );
        assert_eq!(
            live_entity_count(&db, &embedder, kind).expect("live again"),
            live,
            "{kind}"
        );
    }
    assert_eq!(
        entity_count(&db, &embedder, EntityKind::Narrative).expect("narrative rows"),
        2
    );
    assert_eq!(
        live_entity_count(&db, &embedder, EntityKind::Narrative).expect("live narratives"),
        1,
        "only the narrative that still exists is live"
    );

    // The case variants all name the same lower-cased label, so each stored
    // spelling stays live and is counted once per stored row.
    for key in ["CostControl", "costcontrol", "COSTCONTROL"] {
        assert_eq!(
            db.read(|connection| usage_count(connection, EntityKind::Tag, key))
                .expect("tag usage"),
            3,
            "tag {key}"
        );
    }
}

#[test]
fn backfill_generation_averages_only_the_decodable_chunks() {
    let (_dir, db) = open_db();
    let first = entity_item_id(1);
    let second = entity_item_id(2);
    seed_chunk_vectors(
        &db,
        1,
        &first,
        &chunk_document_id(1),
        &[
            vector_to_blob(&[1.0, 0.0, 0.0, 0.0]),
            // Undecodable BLOB (not a multiple of four bytes).
            vec![0x00, 0x00],
            // Decodable BLOB of a width the identity does not use.
            vector_to_blob(&[0.5, 0.5]),
            vector_to_blob(&[0.0, 1.0, 0.0, 0.0]),
        ],
    );
    seed_chunk_vectors(
        &db,
        2,
        &second,
        &chunk_document_id(2),
        // Every row of this item is unusable, so its mean is undefined.
        &[vec![0x01, 0x02, 0x03]],
    );

    let written = db
        .write(|transaction| {
            backfill_generation(
                transaction,
                EMBEDDING_GENERATION,
                PROVIDER,
                MODEL,
                CHUNK_DIMENSIONS as u32,
            )
        })
        .expect("backfill the generation");
    assert_eq!(
        written, 1,
        "only the item with a decodable chunk gets a row"
    );

    let stored = db
        .read(|connection| item_vector(connection, &first))
        .expect("read the derived row")
        .expect("row");
    let expected =
        mean_normalized(&[vec![1.0, 0.0, 0.0, 0.0], vec![0.0, 1.0, 0.0, 0.0]]).expect("mean");
    assert_eq!(
        stored.vector, expected,
        "the mean covers exactly the decodable rows"
    );
    assert_eq!(
        stored.text_hash,
        item_text_hash(&[
            (chunk_id(1, 0), chunk_content_hash(1, 0)),
            (chunk_id(1, 3), chunk_content_hash(1, 3)),
        ]),
        "the text hash covers the same rows as the vector"
    );
    assert_eq!(stored.dimensions, CHUNK_DIMENSIONS as u32);
    assert_eq!(
        db.read(|connection| item_vector(connection, &second))
            .expect("read the undefined mean"),
        None
    );
    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, CHUNK_DIMENSIONS as u32).expect("count"),
        1
    );
}

#[test]
fn item_vectors_are_case_sensitive_per_item_id() {
    let (_dir, db) = open_db();
    // The item primary key and the item-vector primary key are both plain TEXT,
    // so two ids that only differ in case are two different items.
    let upper = "AAAAAAAA-1111-4111-8111-111111111111";
    let lower = "aaaaaaaa-1111-4111-8111-111111111111";
    assert_eq!(upper.chars().count(), lower.chars().count());
    assert_ne!(upper, lower);
    insert_item(&db, upper, "normal", None);
    insert_item(&db, lower, "normal", None);
    store(&db, upper, &[1.0, 0.0, 0.0]);
    store(&db, lower, &[0.0, 1.0, 0.0]);

    assert_eq!(
        item_vector_count(&db, PROVIDER, MODEL, 3).expect("count"),
        2,
        "the second id must not overwrite the first"
    );
    assert_eq!(
        db.read(|connection| item_vector(connection, upper))
            .expect("read upper")
            .expect("row")
            .vector,
        vec![1.0, 0.0, 0.0]
    );
    assert_eq!(
        db.read(|connection| item_vector(connection, lower))
            .expect("read lower")
            .expect("row")
            .vector,
        vec![0.0, 1.0, 0.0]
    );

    // Neighbour search also treats them as two candidates.
    let hits = nearest_items(&db, &query(vec![1.0, 0.0, 0.0])).expect("search");
    assert_eq!(ids(&hits), vec![upper, lower]);
    assert!((hits[0].similarity - 1.0).abs() < 1e-6);
    assert!(hits[1].similarity.abs() < 1e-6);
}

#[test]
fn nearest_items_excludes_stale_revision_vectors() {
    let (_dir, db) = open_db();
    insert_item(&db, ITEM_A, "normal", None);
    insert_item(&db, ITEM_B, "normal", None);
    store_revision(&db, ITEM_A, 1, &[1.0, 0.0, 0.0]);
    store_revision(&db, ITEM_B, 1, &[1.0, 0.0, 0.0]);

    db.write(|tx| {
        tx.execute(
            "UPDATE items SET current_revision = 2 WHERE id = ?1",
            rusqlite::params![ITEM_B],
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("bump ITEM_B revision");

    let hits = nearest_items(&db, &query(vec![1.0, 0.0, 0.0])).expect("search");
    assert_eq!(ids(&hits), vec![ITEM_A]);
}

#[test]
fn index_entities_with_guard_supports_skip_all_and_selective_writes() {
    let (_dir, db) = open_db();
    let embedder = FixedEmbedder;
    let entries = [
        entity_entry(EntityKind::Category, "cat-1"),
        entity_entry(EntityKind::Tag, "tag-1"),
        entity_entry(EntityKind::Narrative, "nar-1"),
    ];

    let skipped = index_entities_with_guard(&db, &embedder, &entries, |_, candidates| {
        assert_eq!(candidates.len(), 3);
        Ok(EntityGuardDecision::SkipAll)
    })
    .expect("skip all");
    assert_eq!(skipped.written, 0);
    assert!(skipped.skipped_all);
    assert_eq!(skipped.skipped_entries, 3);
    assert_eq!(
        entity_count(&db, &embedder, EntityKind::Category).expect("count"),
        0
    );

    let selected = index_entities_with_guard(&db, &embedder, &entries, |_, candidates| {
        assert_eq!(candidates[0].text_hash, text_hash("cat-1"));
        let mut keep = std::collections::BTreeSet::new();
        keep.insert((EntityKind::Category, "cat-1".to_owned()));
        keep.insert((EntityKind::Tag, "tag-1".to_owned()));
        Ok(EntityGuardDecision::ProceedSelected(keep))
    })
    .expect("proceed selected");
    assert_eq!(selected.written, 2);
    assert!(!selected.skipped_all);
    assert_eq!(selected.skipped_entries, 1);
    assert_eq!(
        entity_count(&db, &embedder, EntityKind::Category).expect("cat"),
        1
    );
    assert_eq!(
        entity_count(&db, &embedder, EntityKind::Tag).expect("tag"),
        1
    );
    assert_eq!(
        entity_count(&db, &embedder, EntityKind::Narrative).expect("narrative skipped"),
        0
    );
}
