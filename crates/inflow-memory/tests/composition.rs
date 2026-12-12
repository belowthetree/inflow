//! M6 T3 composition tests: seven measurements, dimension buckets, unknown and
//! hash-conflict handling and read-only snapshot semantics.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`]
//! and runs the service through [`Db::snapshot`], so this is the same consistent
//! read path the dashboard will use.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rusqlite::{params, OptionalExtension, Transaction};

use inflow_domain::{ErrorCode, IwError};
use inflow_memory::{
    resolve_time_zone, save_memory_settings, CompositionBucketDto, CompositionDto,
    CompositionOverviewDto, CompositionOverviewQuery, CompositionQuery, CompositionService,
    CompositionTotalsDto, MemoryAudience, MemorySettings, HASH_SIZE_CONFLICT,
    SOURCE_NOT_APPLICABLE, UNKNOWN_BUCKET,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

const AS_OF_YEAR: i32 = 2026;

fn as_of() -> DateTime<Utc> {
    ts(AS_OF_YEAR, 11, 27, 12, 0)
}

fn ts(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, 0))
        .map(|naive| Utc.from_utc_datetime(&naive))
        .expect("valid test timestamp")
}

fn tz_utc() -> inflow_memory::MemoryTimeZone {
    resolve_time_zone("UTC").expect("UTC zone")
}

fn tz_shanghai() -> inflow_memory::MemoryTimeZone {
    resolve_time_zone("Asia/Shanghai").expect("Shanghai zone")
}

fn open(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a fresh database")
}

fn item_id(value: u128) -> String {
    uuid::Uuid::from_u128(value).to_string()
}

fn asset_id(value: u128) -> String {
    uuid::Uuid::from_u128(value).to_string()
}

fn source_id(value: u128) -> String {
    uuid::Uuid::from_u128(value).to_string()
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

fn zero_totals() -> CompositionTotalsDto {
    CompositionTotalsDto {
        item_count: 0,
        asset_count: 0,
        inline_bytes: 0,
        logical_bytes: 0,
        managed_logical_bytes: 0,
        referenced_bytes: 0,
        managed_unique_bytes: Some(0),
        additive: false,
        not_applicable: Vec::new(),
    }
}

#[derive(Clone)]
struct ItemSpec {
    id: String,
    primary_type: String,
    security_level: String,
    cloud_policy: String,
    revision: i64,
    created_at: DateTime<Utc>,
    deleted_at: Option<DateTime<Utc>>,
    category: Option<String>,
    tags_json: Option<String>,
}

impl ItemSpec {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            primary_type: "note".to_owned(),
            security_level: "normal".to_owned(),
            cloud_policy: "local_only".to_owned(),
            revision: 1,
            created_at: as_of(),
            deleted_at: None,
            category: None,
            tags_json: None,
        }
    }

    fn tags(mut self, tags: &[&str]) -> Self {
        self.tags_json = Some(serde_json::to_string(tags).expect("serialise tags"));
        self
    }

    fn tags_json_override(mut self, tags_json: &str) -> Self {
        self.tags_json = Some(tags_json.to_owned());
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
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11)",
        params![
            spec.id,
            "Item",
            spec.primary_type,
            spec.security_level,
            spec.cloud_policy,
            spec.revision,
            ts_to_micros(spec.created_at),
            ts_to_micros(spec.created_at),
            spec.deleted_at.map(ts_to_micros),
            spec.category,
            spec.tags_json.as_deref().unwrap_or("[]"),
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
    sha256: Option<String>,
    mime_type: String,
    created_at: DateTime<Utc>,
}

impl AssetSpec {
    fn new(id: &str, item: &str) -> Self {
        Self {
            id: id.to_owned(),
            item_id: item.to_owned(),
            storage_mode: "inline".to_owned(),
            size_bytes: 0,
            sha256: None,
            mime_type: "text/plain".to_owned(),
            created_at: as_of(),
        }
    }

    fn mode(mut self, storage_mode: &str) -> Self {
        self.storage_mode = storage_mode.to_owned();
        self
    }

    fn size(mut self, size_bytes: i64) -> Self {
        self.size_bytes = size_bytes;
        self
    }

    fn sha256(mut self, sha256: &str) -> Self {
        self.sha256 = Some(sha256.to_owned());
        self
    }

    fn mime(mut self, mime_type: &str) -> Self {
        self.mime_type = mime_type.to_owned();
        self
    }
}

fn insert_asset(tx: &Transaction<'_>, spec: &AssetSpec) {
    let digest = spec
        .sha256
        .clone()
        .unwrap_or_else(|| digest(spec.id.as_str()));
    let object_key = if spec.storage_mode == "managed" {
        Some(format!("ab/cd/{digest}"))
    } else {
        None
    };
    tx.execute(
        "INSERT INTO assets (id, item_id, storage_mode, object_key, original_name, \
         mime_type, size_bytes, sha256, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            spec.id,
            spec.item_id,
            spec.storage_mode,
            object_key,
            "original.bin",
            spec.mime_type,
            spec.size_bytes,
            digest,
            ts_to_micros(spec.created_at),
        ],
    )
    .expect("insert asset");
}

#[derive(Clone)]
struct SourceSpec {
    id: String,
    item_id: String,
    kind: String,
    source_app: Option<String>,
}

impl SourceSpec {
    fn new(id: &str, item: &str) -> Self {
        Self {
            id: id.to_owned(),
            item_id: item.to_owned(),
            kind: "text".to_owned(),
            source_app: None,
        }
    }

    fn kind(mut self, kind: &str) -> Self {
        self.kind = kind.to_owned();
        self
    }

    fn app(mut self, source_app: &str) -> Self {
        self.source_app = Some(source_app.to_owned());
        self
    }
}

fn insert_source(tx: &Transaction<'_>, spec: &SourceSpec) {
    tx.execute(
        "INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at, source_app, \
         metadata_json) VALUES (?1, ?2, ?3, 'mem://test', ?4, ?5, '{}')",
        params![
            spec.id,
            spec.item_id,
            spec.kind,
            ts_to_micros(as_of()),
            spec.source_app,
        ],
    )
    .expect("insert source");
}

fn seed_design_example(db: &Db) -> (String, String) {
    let alpha = item_id(1);
    let beta = item_id(2);
    let shared = digest("shared-managed");
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&alpha).tags(&["work", "personal"]));
        insert_item(tx, &ItemSpec::new(&beta).tags(&["work"]));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &alpha)
                .mode("managed")
                .size(100)
                .sha256(&shared),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &alpha)
                .mode("managed")
                .size(100)
                .sha256(&shared),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(103), &alpha)
                .mode("reference")
                .size(50)
                .sha256(&digest("reference")),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(104), &beta)
                .size(20)
                .sha256(&digest("inline")),
        );
        Ok(())
    })
    .expect("seed the design example");
    (alpha, beta)
}

fn composition(db: &Db, query: &CompositionQuery) -> CompositionDto {
    db.snapshot(|conn| CompositionService::new().composition(conn, query))
        .expect("composition")
}

fn overview(db: &Db, query: &CompositionOverviewQuery) -> CompositionOverviewDto {
    db.snapshot(|conn| CompositionService::new().overview(conn, query))
        .expect("overview")
}

fn totals(db: &Db, audience: MemoryAudience, include_deleted: bool) -> CompositionTotalsDto {
    db.snapshot(|conn| CompositionService::new().totals(conn, audience, include_deleted))
        .expect("totals")
}

fn bucket<'a>(result: &'a CompositionDto, key: &str) -> &'a CompositionBucketDto {
    result
        .buckets
        .iter()
        .find(|bucket| bucket.key == key)
        .unwrap_or_else(|| panic!("missing bucket {key}"))
}

fn buckets_by_key(buckets: &[CompositionBucketDto]) -> HashMap<String, &CompositionBucketDto> {
    buckets
        .iter()
        .map(|bucket| (bucket.key.clone(), bucket))
        .collect()
}

fn source_na() -> Vec<String> {
    SOURCE_NOT_APPLICABLE
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// Empty library and the design example
// ---------------------------------------------------------------------------

#[test]
fn empty_database_returns_zero_totals_and_full_coverage() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let query = CompositionQuery::new("primary_type", as_of(), tz_utc());
    let result = composition(&db, &query);
    assert!(result.buckets.is_empty());
    assert_eq!(result.totals, zero_totals());
    assert_eq!(result.coverage.state, "full");
    assert_eq!(result.coverage.unknown_count, 0);
    assert_eq!(result.range.from, None);
    assert_eq!(result.range.to, None);

    let overview = overview(&db, &CompositionOverviewQuery::new(as_of(), tz_utc()));
    assert_eq!(overview.totals, zero_totals());
    assert!(overview.by_primary_type.is_empty());
    assert!(overview.by_storage_mode.is_empty());
    assert_eq!(overview.coverage.state, "full");
    assert_eq!(totals(&db, MemoryAudience::Local, false), zero_totals());
}

#[test]
fn design_example_reports_the_seven_measurements() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_design_example(&db);
    let result = composition(&db, &CompositionQuery::new("tag", as_of(), tz_utc()));

    assert_eq!(result.dimension, "tag");
    let expected = CompositionTotalsDto {
        item_count: 2,
        asset_count: 4,
        inline_bytes: 20,
        logical_bytes: 270,
        managed_logical_bytes: 200,
        referenced_bytes: 50,
        // Two managed assets share one hash and are counted once.
        managed_unique_bytes: Some(100),
        additive: false,
        not_applicable: Vec::new(),
    };
    assert_eq!(result.totals, expected);
    assert_eq!(result.range.from, None);
    assert_eq!(result.range.to, None);

    assert_eq!(result.buckets.len(), 2);
    let work = bucket(&result, "work");
    assert_eq!(work.item_count, 2);
    assert_eq!(work.asset_count, Some(4));
    assert_eq!(work.inline_bytes, Some(20));
    assert_eq!(work.logical_bytes, Some(270));
    assert_eq!(work.managed_logical_bytes, Some(200));
    assert_eq!(work.referenced_bytes, Some(50));
    assert_eq!(work.managed_unique_bytes, Some(100));
    let personal = bucket(&result, "personal");
    assert_eq!(personal.item_count, 1);
    assert_eq!(personal.asset_count, Some(3));
    assert_eq!(personal.logical_bytes, Some(250));
    assert_eq!(personal.managed_unique_bytes, Some(100));

    // A tag is multi-valued: the buckets add up to 3, the library has 2 items.
    assert_eq!(
        result
            .buckets
            .iter()
            .map(|bucket| bucket.item_count)
            .sum::<i64>(),
        3
    );
    assert_eq!(result.totals.item_count, 2);
    for bucket in &result.buckets {
        assert!(!bucket.additive);
        assert!(!bucket.additive_item_count);
        assert!(bucket.not_applicable.is_empty());
    }
    assert!(!result.additive);
    assert_eq!(result.coverage.state, "full");
    assert_eq!(result.totals, totals(&db, MemoryAudience::Local, false));
}

#[test]
fn single_value_dimensions_partition_items() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    let third = item_id(3);
    db.write(|tx| {
        insert_item(
            tx,
            &ItemSpec::new(&first).primary_type("note").category("Work"),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &first)
                .size(1)
                .sha256(&digest("one")),
        );
        insert_item(
            tx,
            &ItemSpec::new(&second)
                .primary_type("document")
                .security("private")
                .category("   "),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &second)
                .mode("managed")
                .size(4)
                .sha256(&digest("two")),
        );
        insert_item(tx, &ItemSpec::new(&third).primary_type("webpage"));
        Ok(())
    })
    .expect("seed items");

    let by_type = composition(
        &db,
        &CompositionQuery::new("primary_type", as_of(), tz_utc()),
    );
    assert_eq!(buckets_by_key(&by_type.buckets).len(), 3);
    assert_eq!(bucket(&by_type, "note").item_count, 1);
    assert_eq!(bucket(&by_type, "note").inline_bytes, Some(1));
    assert_eq!(bucket(&by_type, "document").asset_count, Some(1));
    assert_eq!(bucket(&by_type, "document").managed_unique_bytes, Some(4));
    assert_eq!(bucket(&by_type, "webpage").logical_bytes, Some(0));
    for bucket in &by_type.buckets {
        // Every item lands in exactly one bucket, so item_count partitions.
        assert!(bucket.additive_item_count);
        assert!(!bucket.additive);
    }

    let by_category = composition(&db, &CompositionQuery::new("category", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&by_category.buckets).len(), 2);
    assert_eq!(bucket(&by_category, "Work").item_count, 1);
    assert_eq!(bucket(&by_category, UNKNOWN_BUCKET).item_count, 2);
    assert!(bucket(&by_category, UNKNOWN_BUCKET).additive_item_count);

    let by_security = composition(
        &db,
        &CompositionQuery::new("security_level", as_of(), tz_utc()),
    );
    assert_eq!(bucket(&by_security, "normal").item_count, 2);
    assert_eq!(bucket(&by_security, "private").item_count, 1);
    assert_eq!(
        by_security
            .buckets
            .iter()
            .map(|bucket| bucket.item_count)
            .sum::<i64>(),
        3
    );

    let assets = composition(
        &db,
        &CompositionQuery::new("storage_mode", as_of(), tz_utc()),
    );
    assert_eq!(bucket(&assets, "managed").asset_count, Some(1));
    assert_eq!(bucket(&assets, "managed").managed_unique_bytes, Some(4));
    assert_eq!(bucket(&assets, "inline").managed_unique_bytes, Some(0));
}

#[test]
fn unknown_bucket_classifies_null_blank_and_malformed_values() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    let third = item_id(3);
    let fourth = item_id(4);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first).tags(&["work", "", "work"]));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &first)
                .size(5)
                .sha256(&digest("first")),
        );
        // Valid JSON, but not a tag array: unclassified instead of a tag value.
        insert_item(
            tx,
            &ItemSpec::new(&second)
                .primary_type("mystery")
                .tags_json_override(r#"{"tag": "work"}"#),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &second)
                .size(7)
                .mime("")
                .sha256(&digest("second")),
        );
        insert_item(tx, &ItemSpec::new(&third).tags(&[]));
        insert_item(tx, &ItemSpec::new(&fourth).tags_json_override("not json"));
        // An unparsable stored timestamp is classified as unknown, never
        // dropped and never treated as year 1 or as "now".
        tx.execute(
            "UPDATE items SET created_at = 'not-a-timestamp' WHERE id = ?1",
            [&second],
        )
        .expect("corrupt timestamp");
        Ok(())
    })
    .expect("seed unknown values");

    let by_type = composition(
        &db,
        &CompositionQuery::new("primary_type", as_of(), tz_utc()),
    );
    assert_eq!(buckets_by_key(&by_type.buckets).len(), 2);
    assert_eq!(bucket(&by_type, "note").item_count, 3);
    assert_eq!(bucket(&by_type, UNKNOWN_BUCKET).item_count, 1);
    assert!(bucket(&by_type, UNKNOWN_BUCKET).additive_item_count);

    let by_category = composition(&db, &CompositionQuery::new("category", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&by_category.buckets).len(), 1);
    assert_eq!(bucket(&by_category, UNKNOWN_BUCKET).item_count, 4);

    let by_tag = composition(&db, &CompositionQuery::new("tag", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&by_tag.buckets).len(), 2);
    assert_eq!(bucket(&by_tag, "work").item_count, 1);
    // The blank tag element, the non-array JSON and the malformed JSON are all
    // unknown; the untagged item simply has no tag value.
    assert_eq!(bucket(&by_tag, UNKNOWN_BUCKET).item_count, 3);
    assert_eq!(
        bucket(&by_tag, "work").item_count + bucket(&by_tag, UNKNOWN_BUCKET).item_count,
        4
    );
    // A multi-valued tag dimension stays non-additive even here, where the
    // buckets happen to add up to the item total.
    assert!(!bucket(&by_tag, "work").additive_item_count);
    assert!(!bucket(&by_tag, UNKNOWN_BUCKET).additive_item_count);

    let by_month = composition(
        &db,
        &CompositionQuery::new("created_month", as_of(), tz_utc()),
    );
    assert_eq!(buckets_by_key(&by_month.buckets).len(), 2);
    assert_eq!(bucket(&by_month, "2026-11").item_count, 3);
    assert_eq!(bucket(&by_month, UNKNOWN_BUCKET).item_count, 1);

    let by_mime = composition(&db, &CompositionQuery::new("mime_type", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&by_mime.buckets).len(), 2);
    assert_eq!(bucket(&by_mime, "text/plain").item_count, 1);
    assert_eq!(bucket(&by_mime, UNKNOWN_BUCKET).item_count, 1);

    let totals = totals(&db, MemoryAudience::Local, false);
    assert_eq!(totals.item_count, 4);
    assert_eq!(totals.inline_bytes, 12);
    // Unknown buckets are classified values, not undeterminable metrics: the
    // result is still complete.
    for dimension in ["primary_type", "category", "tag", "created_month"] {
        let result = composition(&db, &CompositionQuery::new(dimension, as_of(), tz_utc()));
        assert_eq!(result.coverage.state, "full");
        assert_eq!(result.coverage.unknown_count, 0);
    }
}

#[test]
fn mime_type_is_normalised_and_blank_is_unknown() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &first)
                .size(3)
                .mime("Application/PDF"),
        );
        insert_item(tx, &ItemSpec::new(&second));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &second).size(5).mime(""),
        );
        Ok(())
    })
    .expect("seed mime types");

    let result = composition(&db, &CompositionQuery::new("mime_type", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&result.buckets).len(), 2);
    assert_eq!(bucket(&result, "application/pdf").item_count, 1);
    assert_eq!(bucket(&result, UNKNOWN_BUCKET).item_count, 1);
    assert!(!bucket(&result, UNKNOWN_BUCKET).additive_item_count);
}

// ---------------------------------------------------------------------------
// Fail-closed visibility
// ---------------------------------------------------------------------------

fn seed_visibility_mix(db: &Db) {
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&item_id(1)).tags(&["keep"]));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &item_id(1))
                .size(10)
                .sha256(&digest("visible")),
        );
        insert_source(
            tx,
            &SourceSpec::new(&source_id(201), &item_id(1))
                .kind("text")
                .app("chrome"),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(2))
                .primary_type("image")
                .tags(&["gone"])
                .deleted_at(ts(2026, 11, 26, 12, 0)),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &item_id(2))
                .mode("managed")
                .size(999)
                .sha256(&digest("deleted")),
        );
        insert_source(
            tx,
            &SourceSpec::new(&source_id(202), &item_id(2)).kind("file"),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(3))
                .primary_type("video")
                .tags(&["secret-tag"])
                .security("secret"),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(103), &item_id(3))
                .size(500)
                .sha256(&digest("secret")),
        );
        insert_source(
            tx,
            &SourceSpec::new(&source_id(203), &item_id(3)).kind("url"),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(4))
                .primary_type("audio")
                .tags(&["unknown-security-tag"])
                .security("weird"),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(104), &item_id(4))
                .size(700)
                .sha256(&digest("unknown")),
        );
        insert_source(
            tx,
            &SourceSpec::new(&source_id(204), &item_id(4)).kind("url"),
        );
        Ok(())
    })
    .expect("seed visibility mix");
}

#[test]
fn deleted_secret_and_unknown_security_are_excluded_before_aggregation() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_visibility_mix(&db);

    let expected = CompositionTotalsDto {
        item_count: 1,
        asset_count: 1,
        inline_bytes: 10,
        logical_bytes: 10,
        managed_logical_bytes: 0,
        referenced_bytes: 0,
        managed_unique_bytes: Some(0),
        additive: false,
        // Totals are dimension-independent, so every metric applies.
        not_applicable: Vec::new(),
    };
    for dimension in [
        "primary_type",
        "tag",
        "storage_mode",
        "source_kind",
        "source_app",
        "category",
        "security_level",
    ] {
        let result = composition(&db, &CompositionQuery::new(dimension, as_of(), tz_utc()));
        let keys: Vec<&str> = result
            .buckets
            .iter()
            .map(|bucket| bucket.key.as_str())
            .collect();
        let allowed = [
            "note", "keep", "inline", "text", "chrome", "normal", "unknown",
        ];
        assert!(
            keys.iter().all(|key| allowed.contains(key)),
            "{dimension} leaked a bucket: {keys:?}"
        );
        assert_eq!(result.totals, expected);
        // No totals, bucket, reason or error may reveal the excluded rows.
        let serialised = serde_json::to_string(&result).expect("serialise");
        for leaked in [
            "secret",
            "video",
            "audio",
            "image",
            "gone",
            "secret-tag",
            "unknown-security-tag",
        ] {
            assert!(
                !serialised.contains(leaked),
                "{dimension} leaked {leaked}: {serialised}"
            );
        }
    }

    let security = composition(
        &db,
        &CompositionQuery::new("security_level", as_of(), tz_utc()),
    );
    // Unknown security values fail closed: they do not even form an unknown
    // bucket that would admit they exist.
    assert_eq!(buckets_by_key(&security.buckets).len(), 1);
    assert_eq!(bucket(&security, "normal").item_count, 1);
    assert_eq!(security.coverage.state, "full");
}

#[test]
fn include_deleted_widens_only_the_deleted_range() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_visibility_mix(&db);

    let default = composition(
        &db,
        &CompositionQuery::new("primary_type", as_of(), tz_utc()),
    );
    assert_eq!(default.totals.item_count, 1);

    let mut widened_query = CompositionQuery::new("primary_type", as_of(), tz_utc());
    widened_query.include_deleted = true;
    let widened = composition(&db, &widened_query);
    assert_eq!(widened.totals.item_count, 2);
    assert_eq!(widened.totals.managed_logical_bytes, 999);
    assert_eq!(widened.totals.managed_unique_bytes, Some(999));
    assert_eq!(
        buckets_by_key(&widened.buckets)
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from(["image".to_owned(), "note".to_owned()])
    );
    let serialised = serde_json::to_string(&widened).expect("serialise");
    assert!(!serialised.contains("video"));
    assert!(!serialised.contains("audio"));
    assert!(!serialised.contains("secret-tag"));
    assert_eq!(totals(&db, MemoryAudience::Local, true).item_count, 2);
}

#[test]
fn cloud_audience_requires_cloud_allowed_and_normal_security() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&item_id(1)).cloud("cloud_allowed"));
        insert_asset(tx, &AssetSpec::new(&asset_id(101), &item_id(1)).size(3));
        insert_item(
            tx,
            &ItemSpec::new(&item_id(2))
                .security("private")
                .cloud("cloud_allowed"),
        );
        insert_asset(tx, &AssetSpec::new(&asset_id(102), &item_id(2)).size(5));
        insert_item(tx, &ItemSpec::new(&item_id(3)));
        insert_asset(tx, &AssetSpec::new(&asset_id(103), &item_id(3)).size(7));
        insert_item(tx, &ItemSpec::new(&item_id(4)).security("private"));
        insert_asset(tx, &AssetSpec::new(&asset_id(104), &item_id(4)).size(11));
        Ok(())
    })
    .expect("seed cloud mix");

    let local = totals(&db, MemoryAudience::Local, false);
    assert_eq!(local.item_count, 4);
    assert_eq!(local.inline_bytes, 26);

    let mut cloud_query = CompositionQuery::new("primary_type", as_of(), tz_utc());
    cloud_query.audience = MemoryAudience::Cloud;
    let cloud = composition(&db, &cloud_query);
    assert_eq!(cloud.audience, "cloud");
    assert_eq!(cloud.totals.item_count, 1);
    assert_eq!(cloud.totals.inline_bytes, 3);
    assert_eq!(buckets_by_key(&cloud.buckets).len(), 1);
    assert_eq!(bucket(&cloud, "note").item_count, 1);
    assert_eq!(totals(&db, MemoryAudience::Cloud, false).item_count, 1);
}

// ---------------------------------------------------------------------------
// Integrity: same hash, different size
// ---------------------------------------------------------------------------

#[test]
fn same_hash_different_size_makes_managed_unique_unknown() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let shared = digest("conflicting-hash");
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&item_id(1)).primary_type("note"));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &item_id(1))
                .mode("managed")
                .size(100)
                .sha256(&shared),
        );
        insert_item(tx, &ItemSpec::new(&item_id(2)).primary_type("note"));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &item_id(2))
                .mode("managed")
                .size(250)
                .sha256(&shared),
        );
        insert_item(tx, &ItemSpec::new(&item_id(3)).primary_type("document"));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(103), &item_id(3))
                .mode("managed")
                .size(40)
                .sha256(&digest("healthy-hash")),
        );
        insert_item(tx, &ItemSpec::new(&item_id(4)).primary_type("webpage"));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(104), &item_id(4))
                .size(5)
                .sha256(&digest("inline")),
        );
        Ok(())
    })
    .expect("seed conflict");

    let result = composition(
        &db,
        &CompositionQuery::new("primary_type", as_of(), tz_utc()),
    );
    // The determinable measurements are still reported exactly...
    assert_eq!(result.totals.item_count, 4);
    assert_eq!(result.totals.asset_count, 4);
    assert_eq!(result.totals.inline_bytes, 5);
    assert_eq!(result.totals.logical_bytes, 395);
    assert_eq!(result.totals.managed_logical_bytes, 390);
    assert_eq!(result.totals.referenced_bytes, 0);
    // ...but the unique managed size cannot be invented.
    assert_eq!(result.totals.managed_unique_bytes, None);
    assert_eq!(result.coverage.state, "partial");
    assert_eq!(result.coverage.unknown_count, 1);
    assert_eq!(result.coverage.reasons.len(), 1);
    assert_eq!(result.coverage.reasons[0].code, HASH_SIZE_CONFLICT);
    assert_eq!(result.coverage.reasons[0].count, 1);

    assert_eq!(bucket(&result, "note").managed_unique_bytes, None);
    assert_eq!(bucket(&result, "note").managed_logical_bytes, Some(350));
    // The conflict is scoped: unaffected buckets keep their exact value.
    assert_eq!(bucket(&result, "document").managed_unique_bytes, Some(40));
    assert_eq!(bucket(&result, "webpage").managed_unique_bytes, Some(0));
    assert!(bucket(&result, "webpage").not_applicable.is_empty());

    let by_storage = composition(
        &db,
        &CompositionQuery::new("storage_mode", as_of(), tz_utc()),
    );
    assert_eq!(bucket(&by_storage, "managed").managed_unique_bytes, None);
    assert_eq!(bucket(&by_storage, "inline").managed_unique_bytes, Some(0));

    let overview = overview(&db, &CompositionOverviewQuery::new(as_of(), tz_utc()));
    assert_eq!(overview.totals.managed_unique_bytes, None);
    assert_eq!(overview.coverage, result.coverage);
}

#[test]
fn same_managed_hash_is_counted_once_across_items() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let shared = digest("cross-item-shared");
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&item_id(1)));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &item_id(1))
                .mode("managed")
                .size(100)
                .sha256(&shared),
        );
        insert_item(tx, &ItemSpec::new(&item_id(2)));
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &item_id(2))
                .mode("managed")
                .size(100)
                .sha256(&shared),
        );
        Ok(())
    })
    .expect("seed cross-item duplicate");

    let result = composition(
        &db,
        &CompositionQuery::new("storage_mode", as_of(), tz_utc()),
    );
    assert_eq!(result.totals.item_count, 2);
    assert_eq!(result.totals.asset_count, 2);
    assert_eq!(result.totals.managed_logical_bytes, 200);
    // The same managed object stored for two items is counted once.
    assert_eq!(result.totals.managed_unique_bytes, Some(100));
    assert_eq!(bucket(&result, "managed").asset_count, Some(2));
    assert_eq!(bucket(&result, "managed").managed_unique_bytes, Some(100));
    assert_eq!(result.coverage.state, "full");
}

// ---------------------------------------------------------------------------
// Source dimensions
// ---------------------------------------------------------------------------
#[test]
fn source_dimensions_report_counts_and_na_bytes() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let first = item_id(1);
    let second = item_id(2);
    db.write(|tx| {
        insert_item(tx, &ItemSpec::new(&first));
        insert_source(tx, &SourceSpec::new(&source_id(201), &first).app("chrome"));
        insert_source(tx, &SourceSpec::new(&source_id(202), &first).kind("file"));
        insert_asset(tx, &AssetSpec::new(&asset_id(101), &first).size(10));
        insert_item(tx, &ItemSpec::new(&second));
        insert_source(tx, &SourceSpec::new(&source_id(203), &second).app("chrome"));
        Ok(())
    })
    .expect("seed sources");

    let by_kind = composition(
        &db,
        &CompositionQuery::new("source_kind", as_of(), tz_utc()),
    );
    assert_eq!(buckets_by_key(&by_kind.buckets).len(), 2);
    assert_eq!(bucket(&by_kind, "text").item_count, 2);
    assert_eq!(bucket(&by_kind, "text").source_count, Some(2));
    assert_eq!(bucket(&by_kind, "file").item_count, 1);
    assert_eq!(bucket(&by_kind, "file").source_count, Some(1));
    for bucket in &by_kind.buckets {
        // v4 has no asset -> source attribution: N/A, never a fabricated zero.
        assert_eq!(bucket.asset_count, None);
        assert_eq!(bucket.inline_bytes, None);
        assert_eq!(bucket.logical_bytes, None);
        assert_eq!(bucket.managed_logical_bytes, None);
        assert_eq!(bucket.referenced_bytes, None);
        assert_eq!(bucket.managed_unique_bytes, None);
        assert_eq!(bucket.not_applicable, source_na());
        assert!(!bucket.additive);
        assert!(!bucket.additive_item_count);
    }

    let by_app = composition(&db, &CompositionQuery::new("source_app", as_of(), tz_utc()));
    assert_eq!(buckets_by_key(&by_app.buckets).len(), 2);
    assert_eq!(bucket(&by_app, "chrome").item_count, 2);
    assert_eq!(bucket(&by_app, "chrome").source_count, Some(2));
    assert_eq!(bucket(&by_app, UNKNOWN_BUCKET).item_count, 1);
    assert_eq!(bucket(&by_app, UNKNOWN_BUCKET).source_count, Some(1));

    // Totals stay dimension-independent and still measure the real assets.
    let totals = totals(&db, MemoryAudience::Local, false);
    assert_eq!(totals.item_count, 2);
    assert_eq!(totals.asset_count, 1);
    assert_eq!(totals.inline_bytes, 10);
    // Only source dimensions expose a source count.
    let tags = composition(&db, &CompositionQuery::new("tag", as_of(), tz_utc()));
    assert!(tags.buckets.is_empty());
}

// ---------------------------------------------------------------------------
// Time zones and ranges
// ---------------------------------------------------------------------------

#[test]
fn created_month_uses_the_request_time_zone() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    db.write(|tx| {
        // 2025-12-31T16:30Z == 2026-01-01 00:30 Asia/Shanghai.
        insert_item(
            tx,
            &ItemSpec::new(&item_id(1)).created_at(ts(2025, 12, 31, 16, 30)),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(101), &item_id(1))
                .size(7)
                .sha256(&digest("jan")),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(2)).created_at(ts(2025, 12, 15, 0, 0)),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(102), &item_id(2))
                .mode("managed")
                .size(30)
                .sha256(&digest("dec")),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(3)).created_at(ts(2026, 1, 1, 0, 0)),
        );
        insert_asset(
            tx,
            &AssetSpec::new(&asset_id(103), &item_id(3))
                .mode("reference")
                .size(5)
                .sha256(&digest("ref")),
        );
        Ok(())
    })
    .expect("seed months");

    let shanghai = composition(
        &db,
        &CompositionQuery::new("created_month", as_of(), tz_shanghai()),
    );
    assert_eq!(shanghai.time_zone, "Asia/Shanghai");
    assert_eq!(buckets_by_key(&shanghai.buckets).len(), 2);
    assert_eq!(bucket(&shanghai, "2026-01").item_count, 2);
    assert_eq!(bucket(&shanghai, "2026-01").inline_bytes, Some(7));
    assert_eq!(bucket(&shanghai, "2026-01").referenced_bytes, Some(5));
    assert_eq!(bucket(&shanghai, "2026-01").managed_unique_bytes, Some(0));
    assert_eq!(bucket(&shanghai, "2025-12").item_count, 1);
    assert_eq!(bucket(&shanghai, "2025-12").managed_logical_bytes, Some(30));
    assert_eq!(bucket(&shanghai, "2025-12").managed_unique_bytes, Some(30));

    let utc = composition(
        &db,
        &CompositionQuery::new("created_month", as_of(), tz_utc()),
    );
    assert_eq!(bucket(&utc, "2025-12").item_count, 2);
    assert_eq!(bucket(&utc, "2025-12").logical_bytes, Some(37));
    assert_eq!(bucket(&utc, "2026-01").item_count, 1);
    assert_eq!(bucket(&utc, "2026-01").referenced_bytes, Some(5));

    // Month buckets partition the items in both zones.
    for result in [&shanghai, &utc] {
        assert_eq!(
            result
                .buckets
                .iter()
                .map(|bucket| bucket.item_count)
                .sum::<i64>(),
            3
        );
        assert!(result
            .buckets
            .iter()
            .all(|bucket| bucket.additive_item_count));
    }
}

#[test]
fn range_is_left_closed_and_right_open() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    db.write(|tx| {
        insert_item(
            tx,
            &ItemSpec::new(&item_id(1)).created_at(ts(2026, 1, 1, 0, 0)),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(2)).created_at(ts(2026, 2, 1, 0, 0)),
        );
        insert_item(
            tx,
            &ItemSpec::new(&item_id(3)).created_at(ts(2026, 3, 1, 0, 0)),
        );
        Ok(())
    })
    .expect("seed range items");

    let start = ts(2026, 1, 1, 0, 0);
    let end = ts(2026, 3, 1, 0, 0);
    let mut query = CompositionQuery::new("created_month", as_of(), tz_utc());
    query.from_time = Some(start);
    query.to_time = Some(end);
    let result = composition(&db, &query);
    assert_eq!(
        result.range.from,
        Some(inflow_memory::format_utc_micros(start))
    );
    assert_eq!(result.range.to, Some(inflow_memory::format_utc_micros(end)));
    // The lower bound is included, the upper bound is not.
    assert_eq!(result.totals.item_count, 2);
    assert_eq!(buckets_by_key(&result.buckets).len(), 2);
    assert_eq!(totals(&db, MemoryAudience::Local, false).item_count, 3);

    let mut empty_query = CompositionQuery::new("created_month", as_of(), tz_utc());
    empty_query.from_time = Some(ts(2026, 5, 1, 0, 0));
    empty_query.to_time = Some(ts(2026, 5, 1, 0, 0));
    let empty = composition(&db, &empty_query);
    assert_eq!(empty.totals, zero_totals());
    assert!(empty.buckets.is_empty());
    assert_eq!(empty.coverage.state, "full");

    let mut inverted = CompositionQuery::new("created_month", as_of(), tz_utc());
    inverted.from_time = Some(ts(2026, 3, 1, 0, 0));
    inverted.to_time = Some(ts(2026, 1, 1, 0, 0));
    let error = db
        .snapshot(|conn| CompositionService::new().composition(conn, &inverted))
        .expect_err("inverted range must fail");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "range");
}

// ---------------------------------------------------------------------------
// Overview, metadata and validation
// ---------------------------------------------------------------------------

#[test]
fn overview_returns_totals_and_two_dashboard_dimensions() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_design_example(&db);
    let result = overview(&db, &CompositionOverviewQuery::new(as_of(), tz_utc()));

    assert_eq!(
        result.totals,
        composition(&db, &CompositionQuery::new("tag", as_of(), tz_utc())).totals
    );
    let by_type = buckets_by_key(&result.by_primary_type);
    assert_eq!(by_type.len(), 1);
    assert_eq!(by_type["note"].item_count, 2);
    assert_eq!(by_type["note"].asset_count, Some(4));
    assert!(by_type["note"].additive_item_count);
    let by_storage = buckets_by_key(&result.by_storage_mode);
    assert_eq!(by_storage["managed"].managed_unique_bytes, Some(100));
    assert_eq!(by_storage["inline"].inline_bytes, Some(20));
    assert_eq!(by_storage["reference"].referenced_bytes, Some(50));
    assert_eq!(
        result
            .by_storage_mode
            .iter()
            .map(|bucket| bucket.asset_count.unwrap_or_default())
            .sum::<i64>(),
        4
    );
    assert_eq!(result.audience, "local");
    assert_eq!(result.coverage.state, "full");
}

#[test]
fn metadata_fields_are_stable_and_track_settings() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_design_example(&db);
    let query = CompositionQuery::new("tag", as_of(), tz_utc());
    let first = composition(&db, &query);
    let second = composition(&db, &query);
    assert_eq!(first, second);
    assert_eq!(first.as_of, inflow_memory::format_utc_micros(as_of()));
    assert_eq!(first.time_zone, "UTC");
    assert_eq!(first.algorithm_version, "composition-v1");
    assert_eq!(first.audience, "local");
    assert_eq!(
        first.settings_hash,
        MemorySettings::default().settings_hash()
    );
    assert_eq!(
        overview(&db, &CompositionOverviewQuery::new(as_of(), tz_utc())).settings_hash,
        first.settings_hash
    );

    db.write(|tx| {
        save_memory_settings(
            tx,
            &MemorySettings {
                settings_revision: 2,
                ..MemorySettings::default()
            },
        )
    })
    .expect("save settings");
    let changed = composition(&db, &query);
    assert_ne!(changed.settings_hash, first.settings_hash);
    assert_eq!(
        changed.settings_hash,
        MemorySettings {
            settings_revision: 2,
            ..MemorySettings::default()
        }
        .settings_hash()
    );
    // Only the provenance changed; the measurements did not.
    assert_eq!(changed.totals, first.totals);
}

#[test]
fn invalid_dimension_is_rejected_with_a_stable_field() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let error = db
        .snapshot(|conn| {
            CompositionService::new()
                .composition(conn, &CompositionQuery::new("bogus", as_of(), tz_utc()))
        })
        .expect_err("unknown dimension must fail");
    assert_eq!(error.details()["field"], "dimension");
    assert!(error.details()["allowed"]
        .as_array()
        .expect("allowed list")
        .iter()
        .any(|value| value == "primary_type"));
}

#[test]
fn composition_is_read_only_and_survives_reopen() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_design_example(&db);
    let query = CompositionQuery::new("tag", as_of(), tz_utc());
    let before = composition(&db, &query);
    let metadata_count = |db: &Db| -> i64 {
        db.read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM app_metadata", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("count metadata")
    };
    let head_count = metadata_count(&db);
    for _ in 0..3 {
        let _ = composition(&db, &query);
        let _ = overview(&db, &CompositionOverviewQuery::new(as_of(), tz_utc()));
        let _ = totals(&db, MemoryAudience::Local, false);
    }
    assert_eq!(metadata_count(&db), head_count);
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
    assert!(stored.is_none(), "composition must not persist settings");
    assert!(db.integrity_check().expect("integrity check").is_empty());

    drop(db);
    let reopened = Db::open(dir.join("infoworld.db")).expect("reopen database");
    assert_eq!(composition(&reopened, &query), before);
}

#[test]
fn asset_dimensions_measure_matching_assets_only() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_design_example(&db);
    let result = composition(
        &db,
        &CompositionQuery::new("storage_mode", as_of(), tz_utc()),
    );
    let by_mode = buckets_by_key(&result.buckets);
    assert_eq!(by_mode.len(), 3);
    assert_eq!(by_mode["managed"].item_count, 1);
    assert_eq!(by_mode["managed"].asset_count, Some(2));
    assert_eq!(by_mode["managed"].managed_logical_bytes, Some(200));
    assert_eq!(by_mode["managed"].managed_unique_bytes, Some(100));
    assert_eq!(by_mode["reference"].asset_count, Some(1));
    assert_eq!(by_mode["reference"].referenced_bytes, Some(50));
    // A reference asset never counts as managed local usage.
    assert_eq!(by_mode["reference"].managed_unique_bytes, Some(0));
    assert_eq!(by_mode["inline"].inline_bytes, Some(20));
    assert_eq!(by_mode["inline"].managed_unique_bytes, Some(0));
    // The three storage modes partition the assets, but the flags stay false:
    // only single-valued item counts may be additive.
    for bucket in &result.buckets {
        assert!(!bucket.additive);
        assert!(!bucket.additive_item_count);
    }
    assert_eq!(
        result
            .buckets
            .iter()
            .map(|bucket| bucket.asset_count.unwrap_or_default())
            .sum::<i64>(),
        4
    );
}
