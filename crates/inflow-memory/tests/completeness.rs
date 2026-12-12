//! M6 T3 completeness tests: item × five capabilities, revision/generation/task
//! binding, unknown/N/A handling and the recorded integrity observations.
//!
//! Every test builds its own temporary SQLite database, so no test touches the
//! real data directory and the rows are the authoritative `items` / `documents`
//! / `chunks` / `jobs` rows instead of service fixtures.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rusqlite::{params, OptionalExtension, Transaction};

use inflow_domain::{ErrorCode, IwError};
use inflow_memory::{
    latest_checks, record_check, resolve_time_zone, CompletenessDto, CompletenessItemDto,
    CompletenessQuery, CompletenessService, MemoryAudience, MemorySettings, DEFAULT_ITEM_LIMIT,
    MAX_ITEM_LIMIT,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    ts(2026, 6, 1, 12, 0)
}

fn ts(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, 0))
        .map(|naive| Utc.from_utc_datetime(&naive))
        .expect("valid test timestamp")
}

fn minutes_before(minutes: i64) -> DateTime<Utc> {
    now() - chrono::TimeDelta::minutes(minutes)
}

fn tz_utc() -> inflow_memory::MemoryTimeZone {
    resolve_time_zone("UTC").expect("UTC zone")
}

fn open(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a fresh database")
}

fn uuid(value: u128) -> String {
    uuid::Uuid::from_u128(value).to_string()
}

fn item_id(value: u128) -> String {
    uuid(value)
}

fn digest(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut output = String::with_capacity(64);
    for byte in Sha256::digest(seed.as_bytes()) {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[derive(Clone)]
struct ItemSpec {
    id: String,
    primary_type: String,
    category: Option<String>,
    revision: i64,
    security_level: String,
    cloud_policy: String,
    created_at: DateTime<Utc>,
    deleted_at: Option<DateTime<Utc>>,
}

impl ItemSpec {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            primary_type: "note".to_owned(),
            category: Some("笔记".to_owned()),
            revision: 1,
            security_level: "normal".to_owned(),
            cloud_policy: "local_only".to_owned(),
            created_at: now(),
            deleted_at: None,
        }
    }

    fn no_category(mut self) -> Self {
        self.category = None;
        self
    }

    fn category(mut self, category: &str) -> Self {
        self.category = Some(category.to_owned());
        self
    }

    fn primary_type(mut self, primary_type: &str) -> Self {
        self.primary_type = primary_type.to_owned();
        self
    }

    fn revision(mut self, revision: i64) -> Self {
        self.revision = revision;
        self
    }

    fn security(mut self, security_level: &str) -> Self {
        self.security_level = security_level.to_owned();
        self
    }

    fn cloud(mut self, cloud_policy: &str) -> Self {
        self.cloud_policy = cloud_policy.to_owned();
        self
    }

    fn created_at(mut self, created_at: DateTime<Utc>) -> Self {
        self.created_at = created_at;
        self
    }

    fn deleted_at(mut self, deleted_at: DateTime<Utc>) -> Self {
        self.deleted_at = Some(deleted_at);
        self
    }
}

fn insert_item(tx: &Transaction<'_>, spec: &ItemSpec) {
    tx.execute(
        "INSERT INTO items (id, title, primary_type, security_level, cloud_policy, \
         current_revision, created_at, updated_at, summary, deleted_at, category, tags_json) \
         VALUES (?1, 'item', ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, '[]')",
        params![
            spec.id,
            spec.primary_type,
            spec.security_level,
            spec.cloud_policy,
            spec.revision,
            ts_to_micros(spec.created_at),
            ts_to_micros(spec.created_at),
            spec.deleted_at.map(ts_to_micros),
            spec.category,
        ],
    )
    .expect("insert item");
}

#[derive(Clone)]
struct AssetSpec {
    id: String,
    item_id: String,
    storage_mode: String,
    size_bytes: i64,
}

impl AssetSpec {
    fn new(id: &str, item: &str) -> Self {
        Self {
            id: id.to_owned(),
            item_id: item.to_owned(),
            storage_mode: "inline".to_owned(),
            size_bytes: 10,
        }
    }

    fn mode(mut self, storage_mode: &str) -> Self {
        self.storage_mode = storage_mode.to_owned();
        self
    }
}

fn insert_asset(tx: &Transaction<'_>, spec: &AssetSpec) {
    let digest = digest(spec.id.as_str());
    let object_key = if spec.storage_mode == "managed" {
        Some(format!("aa/bb/{digest}"))
    } else {
        None
    };
    tx.execute(
        "INSERT INTO assets (id, item_id, storage_mode, object_key, original_name, \
         mime_type, size_bytes, sha256, created_at) \
         VALUES (?1, ?2, ?3, ?4, 'source.bin', 'application/octet-stream', ?5, ?6, ?7)",
        params![
            spec.id,
            spec.item_id,
            spec.storage_mode,
            object_key,
            spec.size_bytes,
            digest,
            ts_to_micros(now()),
        ],
    )
    .expect("insert asset");
}

#[derive(Clone)]
struct SourceSpec {
    id: String,
    item_id: String,
    kind: String,
}

impl SourceSpec {
    fn new(id: &str, item: &str) -> Self {
        Self {
            id: id.to_owned(),
            item_id: item.to_owned(),
            kind: "text".to_owned(),
        }
    }

    fn kind(mut self, kind: &str) -> Self {
        self.kind = kind.to_owned();
        self
    }
}

fn insert_source(tx: &Transaction<'_>, spec: &SourceSpec) {
    tx.execute(
        "INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at, source_app, \
         metadata_json) VALUES (?1, ?2, ?3, ?4, ?5, NULL, '{}')",
        params![
            spec.id,
            spec.item_id,
            spec.kind,
            format!("inline:{}", spec.item_id),
            ts_to_micros(now()),
        ],
    )
    .expect("insert source");
}

fn insert_document(
    tx: &Transaction<'_>,
    item_id: &str,
    revision: i64,
    text: &str,
    with_fts: bool,
) -> String {
    let document_id = uuid::Uuid::now_v7().to_string();
    tx.execute(
        "INSERT INTO documents (id, item_id, revision, canonical_text, parser_id, \
         parser_version, content_hash, created_at) VALUES (?1, ?2, ?3, ?4, 'test.parser', '1', ?5, ?6)",
        params![
            document_id,
            item_id,
            revision,
            text,
            digest(text),
            ts_to_micros(now()),
        ],
    )
    .expect("insert document");
    if with_fts {
        tx.execute(
            "INSERT INTO documents_fts (document_id, item_id, title, body) \
             VALUES (?1, ?2, 'item', ?3)",
            params![document_id, item_id, text],
        )
        .expect("insert document FTS row");
    }
    document_id
}

fn insert_chunks(
    tx: &Transaction<'_>,
    item_id: &str,
    document_id: &str,
    generation: i64,
    revision: i64,
    count: usize,
) -> Vec<String> {
    let mut ids = Vec::with_capacity(count);
    for ordinal in 0..count {
        let chunk_id = uuid::Uuid::now_v7().to_string();
        let content = format!("chunk {ordinal}");
        tx.execute(
            "INSERT INTO chunks (id, document_id, item_id, revision, generation, ordinal, \
             heading, content, content_hash, char_start, char_end, chunker_version, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?6, ?9, 'test-chunker', ?10)",
            params![
                chunk_id,
                document_id,
                item_id,
                revision,
                generation,
                ordinal as i64,
                content,
                digest(&content),
                ordinal as i64 + 1,
                ts_to_micros(now()),
            ],
        )
        .expect("insert chunk");
        ids.push(chunk_id);
    }
    ids
}

fn insert_embedding(tx: &Transaction<'_>, chunk_id: &str, item_id: &str, generation: i64) {
    let vector: Vec<u8> = [0.1_f32, 0.2, 0.3, 0.4]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    tx.execute(
        "INSERT INTO chunk_embeddings (chunk_id, generation, item_id, dimensions, vector, \
         content_hash, created_at) VALUES (?1, ?2, ?3, 4, ?4, ?5, ?6)",
        params![
            chunk_id,
            generation,
            item_id,
            vector,
            digest(chunk_id),
            ts_to_micros(now()),
        ],
    )
    .expect("insert embedding");
}

fn setup_index_generation(tx: &Transaction<'_>, generation: i64, status: &str) {
    tx.execute(
        "INSERT INTO index_generations (generation, chunker_version, status, document_count, \
         chunk_count, created_at, completed_at) VALUES (?1, 'test-chunker', ?2, 0, 0, ?3, ?4)",
        params![
            generation,
            status,
            ts_to_micros(now()),
            if status == "ready" {
                Some(ts_to_micros(now()))
            } else {
                None
            },
        ],
    )
    .expect("insert index generation");
}

fn setup_embedding_generation(
    tx: &Transaction<'_>,
    generation: i64,
    index_generation: i64,
    status: &str,
) {
    tx.execute(
        "INSERT INTO embedding_generations (generation, index_generation, provider_id, model, \
         dimensions, status, chunk_count, created_at, completed_at) \
         VALUES (?1, ?2, 'local_hashing', 'test-model', 4, ?3, 0, ?4, ?5)",
        params![
            generation,
            index_generation,
            status,
            ts_to_micros(now()),
            if status == "ready" {
                Some(ts_to_micros(now()))
            } else {
                None
            },
        ],
    )
    .expect("insert embedding generation");
    tx.execute(
        "INSERT INTO app_metadata(key, value) VALUES ('active_embedding_generation', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [generation.to_string()],
    )
    .expect("set active embedding generation");
}

struct JobSpec {
    item_id: String,
    job_type: String,
    status: String,
    revision: Option<i64>,
    stored_revision: Option<i64>,
    error_code: Option<String>,
    key: Option<String>,
    index_generation: Option<i64>,
    embedding_generation: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl JobSpec {
    fn new(item_id: &str, job_type: &str, status: &str) -> Self {
        Self {
            item_id: item_id.to_owned(),
            job_type: job_type.to_owned(),
            status: status.to_owned(),
            revision: Some(1),
            stored_revision: Some(1),
            error_code: None,
            key: None,
            index_generation: None,
            embedding_generation: None,
            created_at: now(),
            updated_at: now(),
        }
    }

    fn revision(mut self, revision: Option<i64>) -> Self {
        self.revision = revision;
        self.stored_revision = revision;
        self
    }

    fn stored_revision_none(mut self) -> Self {
        self.stored_revision = None;
        self
    }

    fn error_code(mut self, error_code: &str) -> Self {
        self.error_code = Some(error_code.to_owned());
        self
    }

    fn key(mut self, key: &str) -> Self {
        self.key = Some(key.to_owned());
        self
    }

    fn embedding_generation(mut self, generation: i64) -> Self {
        self.embedding_generation = Some(generation);
        self
    }
}

fn insert_job(tx: &Transaction<'_>, spec: &JobSpec) {
    let job_id = uuid::Uuid::now_v7().to_string();
    let idempotency_key = spec.key.clone().unwrap_or_else(|| match spec.revision {
        Some(revision) => format!("{}:{}:r{revision}", spec.job_type, spec.item_id),
        None => format!("{}:{}:custom", spec.job_type, spec.item_id),
    });
    tx.execute(
        "INSERT INTO jobs (id, item_id, type, status, priority, idempotency_key, attempts, \
         max_attempts, subject_type, subject_id, item_revision, index_generation, \
         embedding_generation, progress, error_code, created_at, updated_at, started_at, \
         finished_at) \
         VALUES (?1, ?2, ?3, ?4, 0, ?5, 0, 3, 'item', ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?11, NULL)",
        params![
            job_id,
            spec.item_id,
            spec.job_type,
            spec.status,
            idempotency_key,
            spec.item_id,
            spec.stored_revision,
            spec.index_generation,
            spec.embedding_generation,
            spec.error_code,
            ts_to_micros(spec.created_at),
            ts_to_micros(spec.updated_at),
        ],
    )
    .expect("insert job");
}

fn record(
    db: &Db,
    item: &str,
    asset: Option<&str>,
    result: &str,
    checked_at: DateTime<Utc>,
) -> String {
    db.write(|tx| record_check(tx, item, asset, result, checked_at, Some(now())))
        .expect("record integrity check")
}

fn completeness(db: &Db, query: &CompletenessQuery) -> CompletenessDto {
    db.snapshot(|conn| CompletenessService::new().completeness(conn, query))
        .expect("completeness")
}

fn query() -> CompletenessQuery {
    CompletenessQuery::new(now(), tz_utc())
}

fn items_by_id(result: &CompletenessDto) -> HashMap<String, &CompletenessItemDto> {
    result
        .items
        .iter()
        .map(|item| (item.item_id.clone(), item))
        .collect()
}

// ---------------------------------------------------------------------------
// Empty library and the all-N/A case
// ---------------------------------------------------------------------------

#[test]
fn empty_database_is_not_applicable() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let result = completeness(&db, &query());

    assert_eq!(result.units.succeeded, 0);
    assert_eq!(result.units.pending, 0);
    assert_eq!(result.units.failed, 0);
    assert_eq!(result.units.unsupported, 0);
    assert_eq!(result.units.unknown, 0);
    assert_eq!(result.units.not_applicable, 0);
    assert_eq!(result.applicable_count, 0);
    assert_eq!(result.known_success_rate, None);
    assert!(!result.complete);
    assert_eq!(result.completion_state, "not_applicable");
    assert_eq!(result.complete_item_count, 0);
    assert_eq!(result.eligible_item_count, 0);
    assert!(result.items.is_empty());
    assert_eq!(result.metadata_coverage.score, None);
    assert_eq!(result.metadata_coverage.applicable_required_fields, 0);
    assert_eq!(result.metadata_coverage.present_required_fields, 0);
    assert_eq!(result.metadata_coverage.state, "no_schema");
    assert_eq!(result.business_plan_completion, None);
    assert_eq!(result.expected_completion, None);
    assert_eq!(result.coverage.state, "full");
    assert_eq!(result.coverage.unknown_count, 0);
    assert!(!result.coverage.stale);
    assert!(result.coverage.reasons.is_empty());
    assert_eq!(result.algorithm_version, "completeness-v1");
    assert_eq!(result.audience, "local");
    assert_eq!(result.time_zone, "UTC");
    assert!(result.settings_hash.starts_with("sha256:"));
}

#[test]
fn vector_disabled_text_note_is_complete() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_document(tx, &first, 1, "note body", true);
        Ok(())
    })
    .expect("seed complete note");

    let result = completeness(&db, &query());
    assert_eq!(result.units.succeeded, 4);
    assert_eq!(result.units.not_applicable, 1);
    assert_eq!(result.units.unknown, 0);
    assert_eq!(result.applicable_count, 4);
    assert_eq!(result.known_success_rate, Some(1.0));
    assert!(result.complete);
    assert_eq!(result.completion_state, "complete");
    assert_eq!(result.complete_item_count, 1);
    assert_eq!(result.eligible_item_count, 1);
    assert_eq!(result.coverage.state, "full");

    let item = items_by_id(&result)[&first];
    assert!(item.item_complete);
    assert_eq!(item.units.vector, "not_applicable");
    assert_eq!(
        item.unit_details.vector.reason.as_deref(),
        Some("vector_disabled")
    );
    assert_eq!(item.unit_details.source_persisted.freshness, "fresh");
}

#[test]
fn archive_only_expectation_is_not_applicable() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_document(tx, &first, 1, "kept archive", true);
        Ok(())
    })
    .expect("seed archive item");

    let mut request = query();
    request.expectation = "archive_only".to_owned();
    let result = completeness(&db, &request);
    let item = items_by_id(&result)[&first];
    assert_eq!(item.expectation, "archive_only");
    assert_eq!(item.units.source_persisted, "succeeded");
    assert_eq!(item.units.canonical_text, "not_applicable");
    assert_eq!(item.units.classification, "not_applicable");
    assert_eq!(item.units.fts, "not_applicable");
    assert_eq!(item.units.vector, "not_applicable");
    assert!(item.item_complete);
    assert_eq!(result.units.succeeded, 1);
    assert_eq!(result.units.not_applicable, 4);
    assert_eq!(result.applicable_count, 1);
    assert!(result.complete);
    assert_eq!(result.complete_item_count, 1);
}

// ---------------------------------------------------------------------------
// Design §7.6 worked example and source persistence
// ---------------------------------------------------------------------------

#[test]
fn design_sample_micro_aggregation() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let item_a = item_id(1);
    let item_b = item_id(2);
    let item_c = item_id(3);
    let asset_b = uuid(102);
    let asset_c = uuid(103);
    db.write(|tx| {
        // A: inline note, fully processed, vector policy off.
        insert_item(tx, &ItemSpec::new(&item_a).created_at(minutes_before(3)));
        insert_source(tx, &SourceSpec::new(&uuid(201), &item_a));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &item_a));
        insert_document(tx, &item_a, 1, "alpha", true);
        // B: managed PDF whose only physical check is stale; FTS rebuild is
        // queued for the current revision.
        insert_item(
            tx,
            &ItemSpec::new(&item_b)
                .primary_type("document")
                .category("文档")
                .created_at(minutes_before(2)),
        );
        insert_source(tx, &SourceSpec::new(&uuid(202), &item_b).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset_b, &item_b).mode("managed"));
        insert_document(tx, &item_b, 1, "beta", false);
        insert_job(tx, &JobSpec::new(&item_b, "parse_document", "queued"));
        // C: unknown binary the user explicitly keeps archive_only; the
        // physical check is fresh.
        insert_item(
            tx,
            &ItemSpec::new(&item_c)
                .primary_type("other")
                .no_category()
                .created_at(minutes_before(1)),
        );
        insert_source(tx, &SourceSpec::new(&uuid(203), &item_c).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset_c, &item_c).mode("managed"));
        Ok(())
    })
    .expect("seed design sample");
    record(&db, &item_b, Some(&asset_b), "ok", ts(2026, 5, 2, 12, 0));
    record(&db, &item_c, Some(&asset_c), "ok", ts(2026, 5, 31, 12, 0));

    let mut request = query();
    request
        .expectations
        .insert(item_c.clone(), "archive_only".to_owned());
    let result = completeness(&db, &request);

    assert_eq!(result.units.succeeded, 7);
    assert_eq!(result.units.pending, 1);
    assert_eq!(result.units.failed, 0);
    assert_eq!(result.units.unsupported, 0);
    assert_eq!(result.units.unknown, 1);
    assert_eq!(result.units.not_applicable, 6);
    assert_eq!(result.applicable_count, 8);
    assert_eq!(result.known_success_rate, Some(0.875));
    assert!(!result.complete);
    assert_eq!(result.completion_state, "incomplete");
    assert_eq!(result.complete_item_count, 2);
    assert_eq!(result.eligible_item_count, 3);
    assert_eq!(result.coverage.state, "partial");
    assert_eq!(result.coverage.unknown_count, 1);
    assert!(result.coverage.stale);
    assert_eq!(result.coverage.reasons.len(), 1);
    assert_eq!(result.coverage.reasons[0].code, "stale_check");
    assert_eq!(result.coverage.reasons[0].count, 1);

    let items = items_by_id(&result);
    assert!(items[&item_a].item_complete);
    assert!(!items[&item_b].item_complete);
    assert_eq!(items[&item_b].units.fts, "pending");
    assert_eq!(
        items[&item_b].unit_details.source_persisted.freshness,
        "stale_check"
    );
    assert!(items[&item_c].item_complete);
    assert_eq!(items[&item_c].expectation, "archive_only");
    assert_eq!(items[&item_c].units.canonical_text, "not_applicable");
    // Items are ordered newest first by created_at.
    assert_eq!(result.items[0].item_id, item_c);
}

#[test]
fn managed_asset_without_check_is_unknown_not_failed() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first).kind("file"));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first).mode("managed"));
        insert_document(tx, &first, 1, "canonical text", true);
        Ok(())
    })
    .expect("seed managed asset");

    let result = completeness(&db, &query());
    assert_eq!(result.units.succeeded, 3);
    assert_eq!(result.units.unknown, 1);
    assert_eq!(result.units.not_applicable, 1);
    assert_eq!(result.applicable_count, 3);
    // A 100% known success rate is still not "complete" while a unit is unknown.
    assert_eq!(result.known_success_rate, Some(1.0));
    assert!(!result.complete);
    assert_eq!(result.completion_state, "incomplete");
    assert_eq!(result.coverage.state, "partial");
    assert_eq!(result.coverage.reasons[0].code, "never_checked");

    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.source_persisted, "unknown");
    let detail = &item.unit_details.source_persisted;
    assert!(detail.record_exists);
    assert_eq!(detail.availability_state, "unknown");
    assert_eq!(detail.checked_at, None);
    assert_eq!(detail.freshness, "never");
    assert_eq!(detail.reason.as_deref(), Some("never_checked"));
}

#[test]
fn source_persisted_freshness_and_failures() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let fresh = item_id(1);
    let stale = item_id(2);
    let never = item_id(3);
    let missing = item_id(4);
    let mismatch = item_id(5);
    let fresh_asset = uuid(101);
    let stale_asset = uuid(102);
    let missing_asset = uuid(104);
    let mismatch_asset = uuid(105);
    db.write(|tx| {
        for (item, created, kind, asset_mode) in [
            (
                &fresh,
                minutes_before(5),
                "file",
                Some(("managed", &fresh_asset)),
            ),
            (
                &stale,
                minutes_before(4),
                "file",
                Some(("reference", &stale_asset)),
            ),
            (
                &never,
                minutes_before(3),
                "file",
                Some(("managed", &uuid(103))),
            ),
            (
                &missing,
                minutes_before(2),
                "file",
                Some(("managed", &missing_asset)),
            ),
            (
                &mismatch,
                minutes_before(1),
                "file",
                Some(("managed", &mismatch_asset)),
            ),
        ] {
            insert_item(tx, &ItemSpec::new(item).created_at(created));
            insert_source(
                tx,
                &SourceSpec::new(&uuid::Uuid::now_v7().to_string(), item).kind(kind),
            );
            if let Some((mode, asset)) = asset_mode {
                insert_asset(tx, &AssetSpec::new(asset, item).mode(mode));
            }
            insert_document(tx, item, 1, "canonical text", true);
        }
        Ok(())
    })
    .expect("seed freshness items");
    record(
        &db,
        &fresh,
        Some(&fresh_asset),
        "ok",
        ts(2026, 5, 31, 12, 0),
    );
    record(
        &db,
        &stale,
        Some(&stale_asset),
        "ok",
        ts(2026, 5, 22, 12, 0),
    );
    record(
        &db,
        &missing,
        Some(&missing_asset),
        "missing",
        ts(2026, 6, 1, 10, 0),
    );
    record(
        &db,
        &mismatch,
        Some(&mismatch_asset),
        "hash_mismatch",
        ts(2026, 6, 1, 10, 0),
    );

    let result = completeness(&db, &query());
    let items = items_by_id(&result);
    assert_eq!(items[&fresh].units.source_persisted, "succeeded");
    assert_eq!(
        items[&fresh].unit_details.source_persisted.freshness,
        "fresh"
    );

    assert_eq!(items[&stale].units.source_persisted, "unknown");
    assert_eq!(
        items[&stale].unit_details.source_persisted.freshness,
        "stale_check"
    );
    assert!(items[&stale]
        .unit_details
        .source_persisted
        .checked_at
        .is_some());

    assert_eq!(items[&never].units.source_persisted, "unknown");
    assert_eq!(
        items[&never].unit_details.source_persisted.freshness,
        "never"
    );

    assert_eq!(items[&missing].units.source_persisted, "failed");
    assert_eq!(
        items[&missing]
            .unit_details
            .source_persisted
            .availability_state,
        "failed"
    );
    assert_eq!(
        items[&missing].unit_details.source_persisted.freshness,
        "fresh"
    );
    assert_eq!(
        items[&missing]
            .unit_details
            .source_persisted
            .reason
            .as_deref(),
        Some("missing")
    );

    assert_eq!(items[&mismatch].units.source_persisted, "failed");
    assert_eq!(
        items[&mismatch]
            .unit_details
            .source_persisted
            .reason
            .as_deref(),
        Some("hash_mismatch")
    );

    assert_eq!(result.units.succeeded, 16);
    assert_eq!(result.units.failed, 2);
    assert_eq!(result.units.unknown, 2);
    assert_eq!(result.coverage.state, "partial");
    assert_eq!(result.coverage.unknown_count, 2);
    assert!(result.coverage.stale);
    assert_eq!(
        result
            .coverage
            .reasons
            .iter()
            .map(|reason| (reason.code.as_str(), reason.count))
            .collect::<Vec<_>>(),
        vec![("never_checked", 1), ("stale_check", 1)]
    );
}

#[test]
fn verifier_error_is_unknown_but_fresh() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let asset = uuid(101);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset, &first).mode("managed"));
        insert_document(tx, &first, 1, "canonical text", true);
        Ok(())
    })
    .expect("seed verifier error item");
    record(&db, &first, Some(&asset), "error", ts(2026, 6, 1, 10, 0));

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.source_persisted, "unknown");
    let detail = &item.unit_details.source_persisted;
    assert_eq!(detail.freshness, "fresh");
    assert_eq!(detail.reason.as_deref(), Some("check_error"));
    assert_eq!(result.coverage.reasons[0].code, "check_error");
}

#[test]
fn reference_asset_without_source_and_item_without_source_are_unknown() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let reference = item_id(1);
    let bare = item_id(2);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&reference));
        // A reference asset resolves its path through the source row, so a
        // missing source means the record cannot be claimed as persisted.
        insert_asset(
            tx,
            &AssetSpec::new(&uuid(101), &reference).mode("reference"),
        );
        insert_document(tx, &reference, 1, "canonical text", true);
        insert_item(tx, &ItemSpec::new(&bare));
        Ok(())
    })
    .expect("seed sourceless items");

    let result = completeness(&db, &query());
    let items = items_by_id(&result);
    for item in [&items[&reference], &items[&bare]] {
        assert_eq!(item.units.source_persisted, "unknown");
        let detail = &item.unit_details.source_persisted;
        assert!(!detail.record_exists);
        assert_eq!(detail.reason.as_deref(), Some("no_source_record"));
        assert_eq!(detail.freshness, "never");
    }
    // A bare item keeps its source row state unknown and does not fabricate a
    // physical failure.
    assert_eq!(items[&bare].units.canonical_text, "unknown");
    assert_eq!(items[&bare].units.fts, "unknown");
    assert_eq!(result.units.failed, 0);
}

// ---------------------------------------------------------------------------
// Revision, job and generation binding
// ---------------------------------------------------------------------------

#[test]
fn historical_revision_success_does_not_mask_current_failure() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).revision(2));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        // Revision 1 succeeded historically (document, FTS row, job).
        insert_document(tx, &first, 1, "old text", true);
        insert_job(tx, &JobSpec::new(&first, "parse_document", "succeeded"));
        // Revision 2 failed: no document, failed parse job.
        insert_job(
            tx,
            &JobSpec::new(&first, "parse_document", "failed")
                .revision(Some(2))
                .error_code("parse_failed"),
        );
        Ok(())
    })
    .expect("seed revision history");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.canonical_text, "failed");
    assert_eq!(item.units.fts, "failed");
    // Classification is independent and already recorded.
    assert_eq!(item.units.classification, "succeeded");
    assert_eq!(item.units.source_persisted, "succeeded");
    assert_eq!(result.units.succeeded, 2);
    assert_eq!(result.units.failed, 2);
    assert_eq!(result.applicable_count, 4);
    assert_eq!(result.known_success_rate, Some(0.5));
    assert_eq!(
        item.unit_details.canonical_text.job_status.as_deref(),
        Some("failed")
    );
    assert_eq!(
        item.unit_details.canonical_text.reason.as_deref(),
        Some("job_failed")
    );
}

#[test]
fn cancelled_job_is_pending_with_blocked_reason() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).no_category());
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_job(tx, &JobSpec::new(&first, "parse_document", "cancelled"));
        Ok(())
    })
    .expect("seed cancelled job");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.source_persisted, "succeeded");
    assert_eq!(item.units.canonical_text, "pending");
    assert_eq!(item.units.fts, "pending");
    assert_eq!(item.units.classification, "unknown");
    assert_eq!(
        item.unit_details.canonical_text.blocked_reason.as_deref(),
        Some("cancelled")
    );
    assert_eq!(
        item.unit_details.fts.blocked_reason.as_deref(),
        Some("cancelled")
    );
    assert_eq!(result.units.pending, 2);
    assert_eq!(result.units.succeeded, 1);
    assert_eq!(result.units.unknown, 1);
}

#[test]
fn legacy_unbound_job_is_unknown() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_job(
            tx,
            &JobSpec::new(&first, "parse_document", "failed")
                .revision(None)
                .key("custom-key-without-revision")
                .error_code("parse_failed"),
        );
        Ok(())
    })
    .expect("seed legacy job");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    // An unbound legacy job cannot prove the current revision failed.
    assert_eq!(item.units.canonical_text, "unknown");
    assert_eq!(item.units.fts, "unknown");
    assert_eq!(
        item.unit_details.canonical_text.reason.as_deref(),
        Some("legacy_job_unbound")
    );
    assert_eq!(result.coverage.state, "partial");
}

#[test]
fn default_idempotency_key_binds_a_legacy_job() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).no_category());
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        // A row written before jobs v2 has no item_revision value, but the
        // documented default key still proves the revision.
        insert_job(
            tx,
            &JobSpec::new(&first, "parse_document", "queued").stored_revision_none(),
        );
        Ok(())
    })
    .expect("seed legacy keyed job");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.canonical_text, "pending");
    assert_eq!(item.units.fts, "pending");
    assert_eq!(
        item.unit_details.canonical_text.job_status.as_deref(),
        Some("queued")
    );
}

#[test]
fn unknown_category_is_unknown_not_succeeded() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).category("not-a-known-category"));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_document(tx, &first, 1, "canonical text", true);
        Ok(())
    })
    .expect("seed unknown category");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.classification, "unknown");
    assert_eq!(
        item.unit_details.classification.reason.as_deref(),
        Some("unknown_category")
    );
    assert_eq!(result.coverage.reasons.len(), 1);
    assert_eq!(result.coverage.reasons[0].code, "unknown_category");
    assert_eq!(result.coverage.reasons[0].count, 1);
}

#[test]
fn embed_success_does_not_mask_parse_failure() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let asset = uuid(101);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).no_category());
        insert_source(tx, &SourceSpec::new(&uuid(201), &first).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset, &first).mode("managed"));
        insert_job(
            tx,
            &JobSpec::new(&first, "parse_document", "failed").error_code("parse_failed"),
        );
        insert_job(tx, &JobSpec::new(&first, "embed_document", "succeeded"));
        Ok(())
    })
    .expect("seed capability jobs");
    record(&db, &first, Some(&asset), "ok", ts(2026, 6, 1, 11, 0));

    let mut request = query();
    request.embedding_available = true;
    let result = completeness(&db, &request);
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.source_persisted, "succeeded");
    assert_eq!(item.units.canonical_text, "failed");
    assert_eq!(item.units.fts, "failed");
    assert_eq!(item.units.classification, "unknown");
    // Vector evidence comes from its own job/generation, never from parse.
    assert_eq!(item.units.vector, "pending");
    assert_eq!(
        item.unit_details.vector.reason.as_deref(),
        Some("vector_index_not_built")
    );
    assert_eq!(result.units.succeeded, 1);
    assert_eq!(result.units.failed, 2);
    assert_eq!(result.units.pending, 1);
    assert_eq!(result.units.unknown, 1);
}

#[test]
fn cancelled_parse_job_keeps_vector_independent() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).no_category());
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_job(tx, &JobSpec::new(&first, "parse_document", "cancelled"));
        Ok(())
    })
    .expect("seed independent capabilities");
    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.vector, "not_applicable");
    assert_eq!(result.units.succeeded, 1);
    assert_eq!(result.units.pending, 2);
}

#[test]
fn unsupported_counts_in_the_semantic_denominator() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).no_category());
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_job(
            tx,
            &JobSpec::new(&first, "parse_document", "failed").error_code("unsupported_format"),
        );
        Ok(())
    })
    .expect("seed unsupported format");

    let result = completeness(&db, &query());
    let item = items_by_id(&result)[&first];
    assert_eq!(result.units.succeeded, 1);
    assert_eq!(result.units.unsupported, 2);
    assert_eq!(result.units.unknown, 1);
    assert_eq!(result.applicable_count, 3);
    assert_eq!(result.known_success_rate, Some(0.333_333));
    assert_eq!(item.units.source_persisted, "succeeded");
    assert_eq!(item.units.canonical_text, "unsupported");
    assert_eq!(item.units.fts, "unsupported");
    assert_eq!(item.units.classification, "unknown");
    assert_eq!(
        item.unit_details.canonical_text.error_code.as_deref(),
        Some("unsupported_format")
    );
    assert_eq!(
        item.unit_details.canonical_text.reason.as_deref(),
        Some("unsupported_format")
    );
}

// ---------------------------------------------------------------------------
// Vector capability
// ---------------------------------------------------------------------------

#[test]
fn vector_enabled_requires_full_chunk_coverage() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let partial = item_id(1);
    let pending = item_id(2);
    let covered = item_id(3);
    db.write(|tx| {
        setup_index_generation(tx, 1, "ready");
        setup_embedding_generation(tx, 1, 1, "ready");

        insert_item(tx, &ItemSpec::new(&partial).created_at(minutes_before(3)));
        insert_source(tx, &SourceSpec::new(&uuid(201), &partial));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &partial));
        let document = insert_document(tx, &partial, 1, "a", true);
        let chunks = insert_chunks(tx, &partial, &document, 1, 1, 2);
        insert_embedding(tx, &chunks[0], &partial, 1);
        insert_job(
            tx,
            &JobSpec::new(&partial, "embed_document", "failed")
                .error_code("embedding_provider_error"),
        );

        insert_item(tx, &ItemSpec::new(&pending).created_at(minutes_before(2)));
        insert_source(tx, &SourceSpec::new(&uuid(202), &pending));
        insert_asset(tx, &AssetSpec::new(&uuid(102), &pending));
        let document = insert_document(tx, &pending, 1, "b", true);
        insert_chunks(tx, &pending, &document, 1, 1, 2);
        insert_job(tx, &JobSpec::new(&pending, "embed_document", "queued"));

        insert_item(tx, &ItemSpec::new(&covered).created_at(minutes_before(1)));
        insert_source(tx, &SourceSpec::new(&uuid(203), &covered));
        insert_asset(tx, &AssetSpec::new(&uuid(103), &covered));
        let document = insert_document(tx, &covered, 1, "c", true);
        let chunks = insert_chunks(tx, &covered, &document, 1, 1, 2);
        for chunk in &chunks {
            insert_embedding(tx, chunk, &covered, 1);
        }
        Ok(())
    })
    .expect("seed vector coverage");

    let mut request = query();
    request.embedding_available = true;
    let result = completeness(&db, &request);
    let items = items_by_id(&result);
    assert_eq!(items[&partial].units.vector, "failed");
    assert_eq!(items[&partial].unit_details.vector.chunk_count, 2);
    assert_eq!(items[&partial].unit_details.vector.embedded_chunk_count, 1);
    assert_eq!(items[&pending].units.vector, "pending");
    assert_eq!(items[&covered].units.vector, "succeeded");
    assert!(items[&covered].item_complete);
    assert_eq!(result.units.succeeded, 13);
    assert_eq!(result.units.failed, 1);
    assert_eq!(result.units.pending, 1);
    assert_eq!(result.applicable_count, 15);
    assert_eq!(result.known_success_rate, Some(0.866_667));
    assert!(!result.complete);
    assert_eq!(result.complete_item_count, 1);
    assert_eq!(result.eligible_item_count, 3);
}

#[test]
fn vector_generation_from_old_chunk_generation_is_pending() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        setup_index_generation(tx, 2, "ready");
        setup_embedding_generation(tx, 1, 1, "ready");
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        insert_document(tx, &first, 1, "canonical text", true);
        Ok(())
    })
    .expect("seed stale generation");

    let mut request = query();
    request.embedding_available = true;
    let result = completeness(&db, &request);
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.vector, "pending");
    assert_eq!(
        item.unit_details.vector.reason.as_deref(),
        Some("embedding_generation_stale")
    );
}

#[test]
fn failed_embedding_generation_marks_vector_failed() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        setup_index_generation(tx, 1, "ready");
        setup_embedding_generation(tx, 1, 1, "failed");
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        let document = insert_document(tx, &first, 1, "canonical text", true);
        insert_chunks(tx, &first, &document, 1, 1, 2);
        Ok(())
    })
    .expect("seed failed generation");

    let mut request = query();
    request.embedding_available = true;
    let result = completeness(&db, &request);
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.vector, "failed");
    assert_eq!(
        item.unit_details.vector.reason.as_deref(),
        Some("embedding_generation_failed")
    );
    assert_eq!(
        item.unit_details
            .vector
            .embedding_generation_status
            .as_deref(),
        Some("failed")
    );
}

#[test]
fn embed_job_from_another_generation_is_ignored() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        setup_index_generation(tx, 1, "ready");
        setup_embedding_generation(tx, 1, 1, "ready");
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &first));
        let document = insert_document(tx, &first, 1, "canonical text", true);
        insert_chunks(tx, &first, &document, 1, 1, 2);
        // A failed job for a different embedding generation must not supply
        // evidence for the active one.
        insert_job(
            tx,
            &JobSpec::new(&first, "embed_document", "failed")
                .embedding_generation(2)
                .error_code("embedding_provider_error"),
        );
        Ok(())
    })
    .expect("seed foreign generation job");

    let mut request = query();
    request.embedding_available = true;
    let result = completeness(&db, &request);
    let item = items_by_id(&result)[&first];
    assert_eq!(item.units.vector, "pending");
    assert_eq!(
        item.unit_details.vector.reason.as_deref(),
        Some("chunks_pending")
    );
    assert_eq!(item.unit_details.vector.job_status, None);
}

#[test]
fn cloud_audience_recomputes_scope() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let normal_local = item_id(1);
    let cloud_allowed = item_id(2);
    let private_local = item_id(3);
    let private_cloud = item_id(4);
    let secret = item_id(5);
    let deleted = item_id(6);
    let weird_security = item_id(7);
    db.write(|tx| {
        for (item, security, cloud, deleted_at) in [
            (&normal_local, "normal", "local_only", None),
            (&cloud_allowed, "normal", "cloud_allowed", None),
            (&private_local, "private", "local_only", None),
            (&private_cloud, "private", "cloud_allowed", None),
            (&secret, "secret", "cloud_allowed", None),
            (&deleted, "normal", "cloud_allowed", Some(now())),
            (&weird_security, "weird", "cloud_allowed", None),
        ] {
            let mut spec = ItemSpec::new(item)
                .security(security)
                .cloud(cloud)
                .created_at(minutes_before(7));
            if let Some(deleted_at) = deleted_at {
                spec = spec.deleted_at(deleted_at);
            }
            insert_item(tx, &spec);
            insert_source(
                tx,
                &SourceSpec::new(&uuid::Uuid::now_v7().to_string(), item),
            );
            insert_asset(tx, &AssetSpec::new(&uuid::Uuid::now_v7().to_string(), item));
            insert_document(tx, item, 1, "note", true);
        }
        Ok(())
    })
    .expect("seed audience items");

    let local = completeness(&db, &query());
    let local_ids: std::collections::BTreeSet<&str> = local
        .items
        .iter()
        .map(|item| item.item_id.as_str())
        .collect();
    assert_eq!(
        local_ids,
        std::collections::BTreeSet::from([
            normal_local.as_str(),
            cloud_allowed.as_str(),
            private_local.as_str(),
            private_cloud.as_str(),
        ])
    );
    assert_eq!(local.units.succeeded, 16);
    assert_eq!(local.complete_item_count, 4);

    let mut cloud_request = query();
    cloud_request.audience = MemoryAudience::Cloud;
    let cloud = completeness(&db, &cloud_request);
    let cloud_ids: std::collections::BTreeSet<&str> = cloud
        .items
        .iter()
        .map(|item| item.item_id.as_str())
        .collect();
    // Private content needs a separate cloud grant this service cannot prove,
    // so it stays out of the cloud range even when cloud_allowed.
    assert_eq!(
        cloud_ids,
        std::collections::BTreeSet::from([cloud_allowed.as_str()])
    );
    assert_eq!(cloud.audience, "cloud");
    assert_eq!(cloud.units.succeeded, 4);
    assert_eq!(cloud.complete_item_count, 1);
}

#[test]
fn limit_only_bounds_details_not_aggregates() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let mut ids = Vec::new();
    db.write(|tx| {
        for index in 0..5_u128 {
            let item = item_id(index + 1);
            insert_item(
                tx,
                &ItemSpec::new(&item).created_at(minutes_before(5 - index as i64)),
            );
            insert_source(tx, &SourceSpec::new(&uuid(200 + index), &item));
            insert_asset(tx, &AssetSpec::new(&uuid(300 + index), &item));
            insert_document(tx, &item, 1, "note", true);
            ids.push(item);
        }
        Ok(())
    })
    .expect("seed limited items");

    let mut limited = query();
    limited.limit = 2;
    let limited = completeness(&db, &limited);
    let mut disabled = query();
    disabled.include_items = false;
    let disabled = completeness(&db, &disabled);
    let mut zero = query();
    zero.limit = 0;
    let zero = completeness(&db, &zero);
    let default_limit = completeness(&db, &query());

    let expected_first_two: Vec<String> = ids.iter().rev().take(2).cloned().collect();
    assert_eq!(
        limited
            .items
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<Vec<_>>(),
        expected_first_two
    );
    for result in [&limited, &disabled, &zero] {
        assert_eq!(result.units.succeeded, 20);
        assert_eq!(result.units.not_applicable, 5);
        assert_eq!(result.applicable_count, 20);
        assert_eq!(result.known_success_rate, Some(1.0));
        assert!(result.complete);
        assert_eq!(result.complete_item_count, 5);
        assert_eq!(result.eligible_item_count, 5);
    }
    assert!(disabled.items.is_empty());
    assert!(zero.items.is_empty());
    assert_eq!(default_limit.items.len(), 5);
    assert_eq!(DEFAULT_ITEM_LIMIT, 200);
    assert_eq!(MAX_ITEM_LIMIT, 1_000);
}

#[test]
fn arguments_are_validated() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let mut invalid_expectation = query();
    invalid_expectation.expectation = "everything".to_owned();
    let error = db
        .snapshot(|conn| CompletenessService::new().completeness(conn, &invalid_expectation))
        .expect_err("unknown expectation must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "expectation");

    let mut too_many = query();
    too_many.limit = MAX_ITEM_LIMIT + 1;
    let error = db
        .snapshot(|conn| CompletenessService::new().completeness(conn, &too_many))
        .expect_err("limit above maximum must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "limit");

    let mut bad_override = query();
    bad_override
        .expectations
        .insert("not-a-uuid".to_owned(), "semantic".to_owned());
    let error = db
        .snapshot(|conn| CompletenessService::new().completeness(conn, &bad_override))
        .expect_err("non-UUID override key must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "expectations");
}

// ---------------------------------------------------------------------------
// Integrity helpers and reopen
// ---------------------------------------------------------------------------

#[test]
fn record_check_and_latest_checks_return_the_newest_observation() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    let first_asset = uuid(101);
    let newer_asset = uuid(102);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_item(tx, &ItemSpec::new(&second));
        insert_asset(tx, &AssetSpec::new(&first_asset, &first).mode("managed"));
        insert_asset(tx, &AssetSpec::new(&newer_asset, &first).mode("reference"));
        Ok(())
    })
    .expect("seed integrity items");
    record(
        &db,
        &first,
        Some(&first_asset),
        "ok",
        ts(2026, 5, 30, 12, 0),
    );
    let newest = record(
        &db,
        &first,
        Some(&newer_asset),
        "missing",
        ts(2026, 6, 1, 11, 0),
    );

    let checks = db
        .snapshot(|conn| latest_checks(conn, &[first.clone(), second.clone(), first.clone()]))
        .expect("latest checks");
    assert_eq!(checks.len(), 1);
    let check = &checks[&first];
    assert_eq!(check.result, "missing");
    assert_eq!(check.asset_id.as_deref(), Some(newer_asset.as_str()));
    assert_eq!(check.checked_at, Some(ts(2026, 6, 1, 11, 0)));

    let (stored_result, stored_checked_at): (String, i64) = db
        .read(|conn| {
            conn.query_row(
                "SELECT result, checked_at FROM memory_integrity_checks WHERE id = ?1",
                [&newest],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("read stored check");
    assert_eq!(stored_result, "missing");
    assert_eq!(stored_checked_at, ts_to_micros(ts(2026, 6, 1, 11, 0)));

    // A reopened database keeps the observation.
    drop(db);
    let reopened = Db::open(dir.join("infoworld.db")).expect("reopen database");
    let checks = reopened
        .snapshot(|conn| latest_checks(conn, std::slice::from_ref(&first)))
        .expect("latest checks after reopen");
    assert_eq!(checks[&first].result, "missing");
}

#[test]
fn record_check_rejects_invalid_input() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    let other_asset = uuid(102);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_item(tx, &ItemSpec::new(&second));
        insert_asset(tx, &AssetSpec::new(&other_asset, &second).mode("managed"));
        Ok(())
    })
    .expect("seed validation items");

    let error = db
        .write(|tx| record_check(tx, &first, None, "perfect", now(), Some(now())))
        .expect_err("unknown result must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "result");

    let error = db
        .write(|tx| record_check(tx, &first, Some(&other_asset), "ok", now(), Some(now())))
        .expect_err("asset ownership must be enforced");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "asset_id");

    let error = db
        .write(|tx| record_check(tx, "not-a-uuid", None, "ok", now(), Some(now())))
        .expect_err("invalid item id must fail");
    assert_eq!(error.details()["field"], "item_id");

    let error = db
        .read(|conn| latest_checks(conn, &["not-a-uuid".to_owned()]))
        .expect_err("invalid item id must fail");
    assert_eq!(error.details()["field"], "item_ids");
    assert!(db
        .read(|conn| latest_checks(conn, &[]))
        .expect("empty checks")
        .is_empty());
}

#[test]
fn latest_checks_batches_large_item_sets() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let mut ids: Vec<String> = Vec::with_capacity(905);
    db.write(|tx| {
        for index in 0..905_u128 {
            let item = item_id(index + 1);
            insert_item(tx, &ItemSpec::new(&item));
            ids.push(item);
        }
        Ok(())
    })
    .expect("seed many items");
    record(&db, &ids[0], None, "ok", now());
    record(&db, &ids[900], None, "missing", now());

    let checks = db
        .snapshot(|conn| latest_checks(conn, &ids))
        .expect("batched latest checks");
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[&ids[0]].result, "ok");
    assert_eq!(checks[&ids[900]].result, "missing");
}

#[test]
fn completeness_survives_reopen_and_never_writes() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let complete = item_id(1);
    let checked = item_id(2);
    let asset = uuid(102);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&complete).created_at(minutes_before(2)));
        insert_source(tx, &SourceSpec::new(&uuid(201), &complete));
        insert_asset(tx, &AssetSpec::new(&uuid(101), &complete));
        insert_document(tx, &complete, 1, "note", true);
        insert_item(tx, &ItemSpec::new(&checked).created_at(minutes_before(1)));
        insert_source(tx, &SourceSpec::new(&uuid(202), &checked).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset, &checked).mode("managed"));
        insert_document(tx, &checked, 1, "checked", true);
        Ok(())
    })
    .expect("seed reopen items");
    record(&db, &checked, Some(&asset), "ok", ts(2026, 5, 31, 12, 0));

    let before = completeness(&db, &query());
    let metadata_count = |db: &Db| -> i64 {
        db.read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM app_metadata", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("count metadata")
    };
    let metadata_before = metadata_count(&db);
    let check_rows = |db: &Db| -> i64 {
        db.read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM memory_integrity_checks", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("count integrity rows")
    };
    let checks_before = check_rows(&db);
    for _ in 0..3 {
        let _ = completeness(&db, &query());
    }
    assert_eq!(metadata_count(&db), metadata_before);
    assert_eq!(check_rows(&db), checks_before);

    drop(db);
    let reopened = Db::open(dir.join("infoworld.db")).expect("reopen database");
    let after = completeness(&reopened, &query());
    assert_eq!(after.units, before.units);
    assert_eq!(after.coverage, before.coverage);
    assert_eq!(after.complete_item_count, before.complete_item_count);
    assert_eq!(after.items.len(), before.items.len());
    let checks = reopened
        .snapshot(|conn| latest_checks(conn, std::slice::from_ref(&checked)))
        .expect("latest checks after reopen");
    assert_eq!(checks[&checked].result, "ok");
}

#[test]
fn completeness_uses_one_consistent_read_snapshot() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&uuid(201), &first));
        insert_document(tx, &first, 1, "note", true);
        Ok(())
    })
    .expect("seed snapshot item");

    // The service is a pure reader; the caller pins the snapshot and every
    // statement must run inside it (a writer on another connection cannot be
    // observed between statements).
    let inside = db
        .snapshot(|conn| {
            let service = CompletenessService::new();
            let first = service.completeness(conn, &query())?;
            let second = service.completeness(conn, &query())?;
            assert_eq!(first, second);
            Ok(first)
        })
        .expect("snapshot completeness");
    assert_eq!(inside.complete_item_count, 1);
    assert!(
        db.read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM items", [], |row| row.get::<_, i64>(0))
                .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("count items")
            >= 1
    );
    // Settings fall back to the safe defaults when nothing was persisted.
    let stored: Option<String> = db
        .read(|conn| {
            conn.query_row(
                "SELECT value FROM app_metadata WHERE key = 'memory_settings'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("read settings");
    assert!(stored.is_none());
    assert_eq!(
        MemorySettings::default().settings_hash(),
        completeness(&db, &query()).settings_hash
    );
}
