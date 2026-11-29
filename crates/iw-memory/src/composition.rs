//! Metric one: what the library is made of (design §6).
//!
//! Every aggregate runs against the authoritative `items` / `assets` /
//! `sources` tables on the caller's read connection (normally
//! [`iw_storage::Db::snapshot`]): it never reads an object, never hashes a file,
//! never touches the memory projection tables and never degrades into one query
//! per item. Each dimension is computed by one or two batched aggregate
//! statements plus an independently computed total, so callers can run a whole
//! dashboard inside one consistent read snapshot.
//!
//! Security is fail closed and applied *before* aggregation:
//!
//! * the default range is `items.deleted_at IS NULL` and
//!   `items.security_level IN ('normal', 'private')`; `secret` and unknown
//!   security values never enter a JOIN, a bucket, a count or an error message;
//! * `audience = cloud` additionally requires `cloud_policy = 'cloud_allowed'`
//!   and drops `private` because this service cannot prove a separate private
//!   cloud grant, so a caller cannot widen its own scope by passing `cloud`;
//! * `include_deleted` only widens the deleted-item range; it never widens the
//!   security range;
//! * totals are recomputed from the same scope instead of summing buckets, and
//!   a bucket is only marked `additive_item_count` when its item counts
//!   provably partition the total.
//!
//! Metric semantics follow design §6.2. `logical_bytes` /
//! `managed_logical_bytes` / `referenced_bytes` are registered logical sizes,
//! never SQLite/WAL/cache/disk usage. `managed_unique_bytes` de-duplicates
//! managed assets by `sha256`; the same hash stored at two different sizes is an
//! integrity conflict, so the affected `managed_unique_bytes` becomes `null`
//! and `coverage` reports a `hash_size_conflict` count instead of inventing a
//! total or picking one size.
//!
//! Unknowns are explicit buckets, never silent zeros or guessed values: NULL,
//! empty strings, malformed tags and unknown enum values all land in the
//! `unknown` bucket. Those are classified values (the metrics of that bucket
//! are still exact), so they do not by themselves make `coverage` partial.
//! `coverage` only turns `partial` when a measurement is genuinely unknowable
//! (`hash_size_conflict`), in which case that measurement is `null`.
//!
//! `as_of` is the statistics watermark, not a time basis: a live call
//! aggregates the current rows and echoes the watermark, it does not pretend to
//! reconstruct a past state. Historical composition must be read from a ready
//! snapshot (`memory_snapshots`), never from this live service.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde::Serialize;
use serde_json::json;

use iw_domain::enums::{ItemType, SecurityLevel, SourceKind, StorageMode};
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros};

use crate::contracts::{MemoryAudience, COMPOSITION_ALGORITHM_VERSION};
use crate::outbox::storage_error;
use crate::settings::load_memory_settings;
use crate::timezones::{format_utc_micros, local_day, MemoryTimeZone};

/// Bucket key for NULL, empty, missing and unknown dimension values.
pub const UNKNOWN_BUCKET: &str = "unknown";

/// Coverage reason code for one hash stored at two different sizes.
pub const HASH_SIZE_CONFLICT: &str = "hash_size_conflict";

/// Metrics that cannot be attributed to a source bucket (stable order).
pub const SOURCE_NOT_APPLICABLE: [&str; 6] = [
    "asset_count",
    "inline_bytes",
    "logical_bytes",
    "managed_logical_bytes",
    "referenced_bytes",
    "managed_unique_bytes",
];

/// One safety reason attached to a `partial` coverage envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoverageReasonDto {
    pub code: String,
    pub count: i64,
}

/// Whether an aggregate could be computed completely (shared with completeness).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoverageDto {
    pub state: String,
    pub unknown_count: i64,
    pub stale: bool,
    pub reasons: Vec<CoverageReasonDto>,
}

impl CoverageDto {
    /// A fully known aggregate.
    #[must_use]
    pub fn full() -> Self {
        Self {
            state: "full".to_owned(),
            unknown_count: 0,
            stale: false,
            reasons: Vec::new(),
        }
    }
}

/// Supported composition dimensions (single- and multi-valued).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionDimension {
    PrimaryType,
    Category,
    SecurityLevel,
    CreatedMonth,
    Tag,
    SourceKind,
    SourceApp,
    StorageMode,
    MimeType,
}

impl CompositionDimension {
    /// Every supported dimension, in wire order.
    pub const ALL: [Self; 9] = [
        Self::PrimaryType,
        Self::Category,
        Self::SecurityLevel,
        Self::CreatedMonth,
        Self::Tag,
        Self::SourceKind,
        Self::SourceApp,
        Self::StorageMode,
        Self::MimeType,
    ];

    /// The persisted/wire string for this dimension.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrimaryType => "primary_type",
            Self::Category => "category",
            Self::SecurityLevel => "security_level",
            Self::CreatedMonth => "created_month",
            Self::Tag => "tag",
            Self::SourceKind => "source_kind",
            Self::SourceApp => "source_app",
            Self::StorageMode => "storage_mode",
            Self::MimeType => "mime_type",
        }
    }

    /// Parse one dimension or fail with a field-scoped `validation_error`.
    ///
    /// # Errors
    ///
    /// `validation_error` for any value outside [`Self::ALL`].
    pub fn parse(value: &str) -> Result<Self> {
        let candidate = value.trim().to_ascii_lowercase();
        if let Some(dimension) = Self::ALL
            .iter()
            .copied()
            .find(|dimension| dimension.as_str() == candidate)
        {
            return Ok(dimension);
        }
        let allowed: Vec<&str> = Self::ALL
            .iter()
            .map(|dimension| dimension.as_str())
            .collect();
        Err(IwError::validation(
            "dimension",
            format!("dimension must be one of: {}", allowed.join(", ")),
        )
        .with_detail("allowed", json!(allowed)))
    }

    /// Single-valued item dimensions whose item counts can partition the total.
    const fn is_single_value_item(self) -> bool {
        matches!(
            self,
            Self::PrimaryType | Self::Category | Self::SecurityLevel | Self::CreatedMonth
        )
    }

    /// Dimensions attributed through `sources` (asset/bytes metrics are N/A).
    const fn is_source(self) -> bool {
        matches!(self, Self::SourceKind | Self::SourceApp)
    }

    /// Dimensions attributed through assets only.
    const fn is_asset(self) -> bool {
        matches!(self, Self::StorageMode | Self::MimeType)
    }
}

/// The seven measurements of a composition total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompositionTotalsDto {
    pub item_count: i64,
    pub asset_count: i64,
    pub inline_bytes: i64,
    pub logical_bytes: i64,
    pub managed_logical_bytes: i64,
    pub referenced_bytes: i64,
    pub managed_unique_bytes: Option<i64>,
    pub additive: bool,
    pub not_applicable: Vec<String>,
}

/// One dimension bucket. `null` means either "not applicable to this dimension"
/// (see `not_applicable`) or an unknowable measurement (hash conflict).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompositionBucketDto {
    pub key: String,
    pub item_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_count: Option<i64>,
    pub asset_count: Option<i64>,
    pub inline_bytes: Option<i64>,
    pub logical_bytes: Option<i64>,
    pub managed_logical_bytes: Option<i64>,
    pub referenced_bytes: Option<i64>,
    pub managed_unique_bytes: Option<i64>,
    pub additive: bool,
    pub additive_item_count: bool,
    pub not_applicable: Vec<String>,
}

/// Requested timestamp range (`[from, to)` in UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompositionRangeDto {
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Result of [`CompositionService::composition`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompositionDto {
    pub dimension: String,
    pub buckets: Vec<CompositionBucketDto>,
    pub totals: CompositionTotalsDto,
    pub range: CompositionRangeDto,
    pub as_of: String,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub audience: String,
    pub coverage: CoverageDto,
    pub additive: bool,
}

/// Result of [`CompositionService::overview`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompositionOverviewDto {
    pub totals: CompositionTotalsDto,
    pub by_primary_type: Vec<CompositionBucketDto>,
    pub by_storage_mode: Vec<CompositionBucketDto>,
    pub as_of: String,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub audience: String,
    pub coverage: CoverageDto,
}

/// Filters for [`CompositionService::composition`].
#[derive(Debug, Clone)]
pub struct CompositionQuery {
    /// Wire dimension name, parsed and validated by the service.
    pub dimension: String,
    /// Statistics watermark echoed in the result.
    pub as_of: DateTime<Utc>,
    /// Zone used for `created_month` buckets and echoed in the result.
    pub time_zone: MemoryTimeZone,
    /// Inclusive lower bound on `items.created_at`.
    pub from_time: Option<DateTime<Utc>>,
    /// Exclusive upper bound on `items.created_at`.
    pub to_time: Option<DateTime<Utc>>,
    /// Visibility audience; cloud fails closed without a cloud grant.
    pub audience: MemoryAudience,
    /// Include soft-deleted items in the range (never widens security).
    pub include_deleted: bool,
}

impl CompositionQuery {
    /// Start from the safe local, active-only defaults.
    #[must_use]
    pub fn new(
        dimension: impl Into<String>,
        as_of: DateTime<Utc>,
        time_zone: MemoryTimeZone,
    ) -> Self {
        Self {
            dimension: dimension.into(),
            as_of,
            time_zone,
            from_time: None,
            to_time: None,
            audience: MemoryAudience::Local,
            include_deleted: false,
        }
    }
}

/// Filters for [`CompositionService::overview`].
#[derive(Debug, Clone)]
pub struct CompositionOverviewQuery {
    /// Statistics watermark echoed in the result.
    pub as_of: DateTime<Utc>,
    /// Zone used for the returned time-zone name.
    pub time_zone: MemoryTimeZone,
    /// Visibility audience; cloud fails closed without a cloud grant.
    pub audience: MemoryAudience,
}

impl CompositionOverviewQuery {
    /// Start from the safe local, active-only defaults.
    #[must_use]
    pub fn new(as_of: DateTime<Utc>, time_zone: MemoryTimeZone) -> Self {
        Self {
            as_of,
            time_zone,
            audience: MemoryAudience::Local,
        }
    }
}

/// Composition aggregates over the authoritative core tables.
///
/// The caller always supplies the connection so one request uses one
/// consistent read snapshot; this service never opens its own connection and
/// never writes.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompositionService;

impl CompositionService {
    /// A stateless service; construct once per process or per call.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Return the seven totals of the default (or deleted-inclusive) scope.
    ///
    /// This is exactly the `totals` block embedded in [`Self::composition`] and
    /// [`Self::overview`]. It deliberately carries no `as_of` / `time_zone`
    /// envelope because it returns only measurements.
    ///
    /// # Errors
    ///
    /// `storage_error` when SQLite reports a failure.
    pub fn totals(
        &self,
        conn: &Connection,
        audience: MemoryAudience,
        include_deleted: bool,
    ) -> Result<CompositionTotalsDto> {
        let scope = build_scope(audience, include_deleted, None, None);
        let (totals, _conflicts) = read_totals(conn, &scope)?;
        Ok(totals)
    }

    /// Return every bucket of one dimension plus independent totals.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown dimension, `memory_invalid_query` for
    /// an inverted range, and `storage_error` for SQLite failures.
    pub fn composition(
        &self,
        conn: &Connection,
        query: &CompositionQuery,
    ) -> Result<CompositionDto> {
        let dimension = CompositionDimension::parse(&query.dimension)?;
        if let (Some(start), Some(end)) = (query.from_time, query.to_time) {
            if start > end {
                return Err(IwError::new(
                    ErrorCode::MemoryInvalidQuery,
                    "from_time must not be after to_time",
                )
                .with_detail("field", "range"));
            }
        }
        let scope = build_scope(
            query.audience,
            query.include_deleted,
            query.from_time,
            query.to_time,
        );
        let settings = load_memory_settings(conn)?;
        let (totals, conflicts) = read_totals(conn, &scope)?;
        let buckets = dimension_buckets(conn, &scope, dimension, &query.time_zone, &totals)?;
        Ok(CompositionDto {
            dimension: dimension.as_str().to_owned(),
            buckets,
            totals,
            range: CompositionRangeDto {
                from: query.from_time.map(format_utc_micros),
                to: query.to_time.map(format_utc_micros),
            },
            as_of: format_utc_micros(query.as_of),
            time_zone: query.time_zone.name().to_owned(),
            algorithm_version: COMPOSITION_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            audience: query.audience.as_str().to_owned(),
            coverage: coverage_block(conflicts),
            additive: false,
        })
    }

    /// Return totals plus the two dashboard dimensions.
    ///
    /// Always the default active, non-secret scope: the overview deliberately
    /// has no `include_deleted` escape hatch, so a deleted/secret item can
    /// never leak into a dashboard summary by parameter mistake.
    ///
    /// # Errors
    ///
    /// `storage_error` when SQLite reports a failure.
    pub fn overview(
        &self,
        conn: &Connection,
        query: &CompositionOverviewQuery,
    ) -> Result<CompositionOverviewDto> {
        let scope = build_scope(query.audience, false, None, None);
        let settings = load_memory_settings(conn)?;
        let (totals, conflicts) = read_totals(conn, &scope)?;
        let by_primary_type = dimension_buckets(
            conn,
            &scope,
            CompositionDimension::PrimaryType,
            &query.time_zone,
            &totals,
        )?;
        let by_storage_mode = dimension_buckets(
            conn,
            &scope,
            CompositionDimension::StorageMode,
            &query.time_zone,
            &totals,
        )?;
        Ok(CompositionOverviewDto {
            totals,
            by_primary_type,
            by_storage_mode,
            as_of: format_utc_micros(query.as_of),
            time_zone: query.time_zone.name().to_owned(),
            algorithm_version: COMPOSITION_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            audience: query.audience.as_str().to_owned(),
            coverage: coverage_block(conflicts),
        })
    }
}

// ---------------------------------------------------------------------------
// Visibility scope
// ---------------------------------------------------------------------------

/// Visibility, audience and range predicates shared by all statements.
#[derive(Debug, Clone)]
struct Scope {
    where_sql: String,
    params: Vec<SqlValue>,
}

fn build_scope(
    audience: MemoryAudience,
    include_deleted: bool,
    from_time: Option<DateTime<Utc>>,
    to_time: Option<DateTime<Utc>>,
) -> Scope {
    let mut clauses: Vec<&str> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    if !include_deleted {
        clauses.push("i.deleted_at IS NULL");
    }
    match audience {
        MemoryAudience::Cloud => {
            // Unknown cloud policy and private content fail closed: this
            // service has no cloud grant to prove, so it cannot justify
            // sending them.
            clauses.push("i.security_level = 'normal'");
            clauses.push("i.cloud_policy = 'cloud_allowed'");
        }
        MemoryAudience::Local => {
            // Whitelist, never `<> 'secret'`: an unknown security value must be
            // excluded before it can influence any JOIN, bucket or count.
            clauses.push("i.security_level IN ('normal', 'private')");
        }
    }
    if let Some(from) = from_time {
        clauses.push("i.created_at >= ?");
        params.push(SqlValue::Integer(ts_to_micros(from)));
    }
    if let Some(to) = to_time {
        clauses.push("i.created_at < ?");
        params.push(SqlValue::Integer(ts_to_micros(to)));
    }
    Scope {
        where_sql: clauses.join(" AND "),
        params,
    }
}

fn scoped_where(scope: &Scope) -> String {
    format!(" WHERE {}", scope.where_sql)
}

fn coverage_block(conflict_count: i64) -> CoverageDto {
    if conflict_count > 0 {
        return CoverageDto {
            state: "partial".to_owned(),
            unknown_count: conflict_count,
            stale: false,
            reasons: vec![CoverageReasonDto {
                code: HASH_SIZE_CONFLICT.to_owned(),
                count: conflict_count,
            }],
        };
    }
    CoverageDto::full()
}

// ---------------------------------------------------------------------------
// Totals
// ---------------------------------------------------------------------------

const TOTALS_SQL: &str = "SELECT COUNT(DISTINCT i.id) AS item_count, \
     COUNT(DISTINCT a.id) AS asset_count, \
     COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' THEN a.size_bytes ELSE 0 END), 0) \
         AS inline_bytes, \
     COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, \
     COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' THEN a.size_bytes ELSE 0 END), 0) \
         AS managed_logical_bytes, \
     COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' THEN a.size_bytes ELSE 0 END), 0) \
         AS referenced_bytes \
     FROM items i LEFT JOIN assets a ON a.item_id = i.id WHERE {where}";

const MANAGED_TOTALS_SQL: &str = "SELECT \
     COALESCE(SUM(CASE WHEN size_count > 1 THEN 1 ELSE 0 END), 0) AS conflict_count, \
     COALESCE(SUM(CASE WHEN size_count = 1 THEN hash_size ELSE 0 END), 0) AS unique_bytes \
     FROM (SELECT a.sha256 AS sha256, COUNT(DISTINCT a.size_bytes) AS size_count, \
     MAX(a.size_bytes) AS hash_size \
     FROM items i JOIN assets a ON a.item_id = i.id \
     WHERE {where} AND a.storage_mode = 'managed' GROUP BY a.sha256)";

fn read_totals(conn: &Connection, scope: &Scope) -> Result<(CompositionTotalsDto, i64)> {
    let where_sql = scope.where_sql.as_str();
    let row = conn
        .query_row(
            &TOTALS_SQL.replace("{where}", where_sql),
            params_from_iter(scope.params.iter()),
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .map_err(|error| storage_error("failed to aggregate composition totals", &error))?;
    let managed = conn
        .query_row(
            &MANAGED_TOTALS_SQL.replace("{where}", where_sql),
            params_from_iter(scope.params.iter()),
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| storage_error("failed to aggregate managed composition totals", &error))?;
    let conflicts = managed.0;
    // One conflicting hash makes the whole-scope unique total unknowable:
    // never pick a size, never treat unknown as zero.
    let unique_bytes = if conflicts == 0 {
        Some(managed.1)
    } else {
        None
    };
    Ok((
        CompositionTotalsDto {
            item_count: row.0,
            asset_count: row.1,
            inline_bytes: row.2,
            logical_bytes: row.3,
            managed_logical_bytes: row.4,
            referenced_bytes: row.5,
            managed_unique_bytes: unique_bytes,
            additive: false,
            not_applicable: Vec::new(),
        },
        conflicts,
    ))
}

// ---------------------------------------------------------------------------
// Dimensions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct BucketMetrics {
    item_count: i64,
    asset_count: i64,
    inline_bytes: i64,
    logical_bytes: i64,
    managed_logical_bytes: i64,
    referenced_bytes: i64,
}

/// Bucket metrics keyed by bucket key.
type DimensionMetrics = BTreeMap<String, BucketMetrics>;
/// Managed unique bytes per bucket; `None` means a hash-size conflict.
type DimensionUnique = BTreeMap<String, Option<i64>>;

fn dimension_buckets(
    conn: &Connection,
    scope: &Scope,
    dimension: CompositionDimension,
    time_zone: &MemoryTimeZone,
    totals: &CompositionTotalsDto,
) -> Result<Vec<CompositionBucketDto>> {
    match dimension {
        CompositionDimension::CreatedMonth => {
            let (metrics, unique) = created_month_dimension(conn, scope, time_zone)?;
            Ok(item_bucket_list(
                dimension,
                &metrics,
                &unique,
                additive_item_count(dimension, &metrics, totals),
            ))
        }
        CompositionDimension::PrimaryType
        | CompositionDimension::Category
        | CompositionDimension::SecurityLevel => {
            let (key_sql, key_params) = item_key_sql(dimension)?;
            let (metrics, unique) = aggregate_dimension(
                conn,
                &AggregateInput {
                    cte_sql: "",
                    cte_params: &[],
                    from_sql: "items i LEFT JOIN assets a ON a.item_id = i.id",
                    item_id_sql: "i.id",
                    key_sql: &key_sql,
                    key_params: &key_params,
                    where_sql: &scoped_where(scope),
                    where_params: &scope.params,
                },
            )?;
            Ok(item_bucket_list(
                dimension,
                &metrics,
                &unique,
                additive_item_count(dimension, &metrics, totals),
            ))
        }
        CompositionDimension::Tag => {
            let (cte_sql, cte_params) = tag_map_cte(scope);
            let (metrics, unique) = aggregate_dimension(
                conn,
                &AggregateInput {
                    cte_sql: &cte_sql,
                    cte_params: &cte_params,
                    from_sql: "tag_map t LEFT JOIN assets a ON a.item_id = t.item_id",
                    item_id_sql: "t.item_id",
                    key_sql: "t.bucket_key",
                    key_params: &[],
                    // tag_map is already scoped; no second visibility predicate.
                    where_sql: "",
                    where_params: &[],
                },
            )?;
            Ok(item_bucket_list(
                dimension,
                &metrics,
                &unique,
                additive_item_count(dimension, &metrics, totals),
            ))
        }
        CompositionDimension::SourceKind | CompositionDimension::SourceApp => {
            let metrics = source_dimension(conn, scope, dimension)?;
            Ok(source_bucket_list(metrics))
        }
        CompositionDimension::StorageMode | CompositionDimension::MimeType => {
            let (key_sql, key_params) = asset_key_sql(dimension);
            let (metrics, unique) = aggregate_dimension(
                conn,
                &AggregateInput {
                    cte_sql: "",
                    cte_params: &[],
                    from_sql: "items i JOIN assets a ON a.item_id = i.id",
                    item_id_sql: "i.id",
                    key_sql: &key_sql,
                    key_params: &key_params,
                    where_sql: &scoped_where(scope),
                    where_params: &scope.params,
                },
            )?;
            debug_assert!(dimension.is_asset());
            Ok(item_bucket_list(dimension, &metrics, &unique, false))
        }
    }
}

fn additive_item_count(
    dimension: CompositionDimension,
    metrics: &BTreeMap<String, BucketMetrics>,
    totals: &CompositionTotalsDto,
) -> bool {
    if !dimension.is_single_value_item() {
        return false;
    }
    // Single-valued item dimensions partition the items, so their item counts
    // are additive only when the buckets really do add up to the independently
    // computed total (the unknown bucket included).
    metrics
        .values()
        .map(|values| values.item_count)
        .sum::<i64>()
        == totals.item_count
}

fn item_bucket_list(
    dimension: CompositionDimension,
    metrics: &BTreeMap<String, BucketMetrics>,
    unique_bytes: &BTreeMap<String, Option<i64>>,
    additive_item_count: bool,
) -> Vec<CompositionBucketDto> {
    let mut buckets: Vec<CompositionBucketDto> = metrics
        .iter()
        .map(|(key, values)| CompositionBucketDto {
            key: key.clone(),
            item_count: values.item_count,
            source_count: None,
            asset_count: Some(values.asset_count),
            inline_bytes: Some(values.inline_bytes),
            logical_bytes: Some(values.logical_bytes),
            managed_logical_bytes: Some(values.managed_logical_bytes),
            referenced_bytes: Some(values.referenced_bytes),
            managed_unique_bytes: unique_bytes.get(key).copied().flatten(),
            additive: false,
            additive_item_count,
            not_applicable: Vec::new(),
        })
        .collect();
    debug_assert!(!dimension.is_source());
    sort_buckets(&mut buckets);
    buckets
}

#[derive(Debug, Clone, Copy, Default)]
struct SourceMetrics {
    item_count: i64,
    source_count: i64,
}

fn source_bucket_list(metrics: BTreeMap<String, SourceMetrics>) -> Vec<CompositionBucketDto> {
    let not_applicable: Vec<String> = SOURCE_NOT_APPLICABLE
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let mut buckets: Vec<CompositionBucketDto> = metrics
        .into_iter()
        .map(|(key, values)| CompositionBucketDto {
            key,
            item_count: values.item_count,
            source_count: Some(values.source_count),
            // No asset -> source attribution exists: report N/A, never a
            // fabricated zero.
            asset_count: None,
            inline_bytes: None,
            logical_bytes: None,
            managed_logical_bytes: None,
            referenced_bytes: None,
            managed_unique_bytes: None,
            additive: false,
            additive_item_count: false,
            not_applicable: not_applicable.clone(),
        })
        .collect();
    sort_buckets(&mut buckets);
    buckets
}

fn sort_buckets(buckets: &mut [CompositionBucketDto]) {
    // Stable, presentation-friendly order: biggest item counts first, then the
    // bucket key so two runs over the same data never reorder.
    buckets.sort_by(|left, right| {
        right
            .item_count
            .cmp(&left.item_count)
            .then_with(|| left.key.cmp(&right.key))
    });
}

struct AggregateInput<'a> {
    cte_sql: &'a str,
    cte_params: &'a [SqlValue],
    from_sql: &'a str,
    item_id_sql: &'a str,
    key_sql: &'a str,
    key_params: &'a [SqlValue],
    where_sql: &'a str,
    where_params: &'a [SqlValue],
}

fn aggregate_dimension(
    conn: &Connection,
    input: &AggregateInput<'_>,
) -> Result<(DimensionMetrics, DimensionUnique)> {
    let mut params: Vec<SqlValue> = Vec::with_capacity(
        input.cte_params.len() + input.key_params.len() + input.where_params.len(),
    );
    params.extend_from_slice(input.cte_params);
    params.extend_from_slice(input.key_params);
    params.extend_from_slice(input.where_params);

    let base_sql = format!(
        "{cte}SELECT {key} AS bucket_key, \
         COUNT(DISTINCT {item_id}) AS item_count, \
         COUNT(DISTINCT a.id) AS asset_count, \
         COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' THEN a.size_bytes ELSE 0 END), 0) \
             AS inline_bytes, \
         COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, \
         COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' THEN a.size_bytes ELSE 0 END), 0) \
             AS managed_logical_bytes, \
         COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' THEN a.size_bytes ELSE 0 END), 0) \
             AS referenced_bytes \
         FROM {from}{where_sql} GROUP BY bucket_key",
        cte = input.cte_sql,
        key = input.key_sql,
        item_id = input.item_id_sql,
        from = input.from_sql,
        where_sql = input.where_sql,
    );
    let mut metrics: BTreeMap<String, BucketMetrics> = BTreeMap::new();
    let mut statement = conn
        .prepare(&base_sql)
        .map_err(|error| storage_error("failed to prepare a composition dimension", &error))?;
    let rows = statement
        .query_map(params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                BucketMetrics {
                    item_count: row.get(1)?,
                    asset_count: row.get(2)?,
                    inline_bytes: row.get(3)?,
                    logical_bytes: row.get(4)?,
                    managed_logical_bytes: row.get(5)?,
                    referenced_bytes: row.get(6)?,
                },
            ))
        })
        .map_err(|error| storage_error("failed to aggregate a composition dimension", &error))?;
    for row in rows {
        let (key, values) =
            row.map_err(|error| storage_error("failed to read a composition bucket", &error))?;
        metrics.insert(key, values);
    }

    let managed_where = if input.where_sql.is_empty() {
        " WHERE a.storage_mode = 'managed'".to_owned()
    } else {
        format!("{} AND a.storage_mode = 'managed'", input.where_sql)
    };
    let managed_sql = format!(
        "{cte}SELECT bucket_key, \
         COALESCE(SUM(CASE WHEN size_count > 1 THEN 1 ELSE 0 END), 0) AS conflict_count, \
         COALESCE(SUM(CASE WHEN size_count = 1 THEN hash_size ELSE 0 END), 0) AS unique_bytes \
         FROM (SELECT {key} AS bucket_key, a.sha256 AS sha256, \
         COUNT(DISTINCT a.size_bytes) AS size_count, MAX(a.size_bytes) AS hash_size \
         FROM {from}{managed_where} GROUP BY bucket_key, a.sha256) GROUP BY bucket_key",
        cte = input.cte_sql,
        key = input.key_sql,
        from = input.from_sql,
    );
    // A bucket without managed assets has a known unique total of zero.
    let mut unique: BTreeMap<String, Option<i64>> =
        metrics.keys().map(|key| (key.clone(), Some(0))).collect();
    let mut statement = conn.prepare(&managed_sql).map_err(|error| {
        storage_error("failed to prepare a managed composition dimension", &error)
    })?;
    let rows = statement
        .query_map(params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| {
            storage_error("failed to aggregate managed composition buckets", &error)
        })?;
    for row in rows {
        let (key, conflicts, bytes) =
            row.map_err(|error| storage_error("failed to read a managed bucket", &error))?;
        unique.insert(key, if conflicts == 0 { Some(bytes) } else { None });
    }
    Ok((metrics, unique))
}

fn item_key_sql(dimension: CompositionDimension) -> Result<(String, Vec<SqlValue>)> {
    match dimension {
        CompositionDimension::PrimaryType => {
            let values: Vec<&str> = ItemType::ALL.iter().map(|value| value.as_str()).collect();
            Ok(enum_key_sql("i.primary_type", &values))
        }
        CompositionDimension::Category => Ok((text_key_sql("i.category", false), Vec::new())),
        CompositionDimension::SecurityLevel => {
            let values = [
                SecurityLevel::Normal.as_str(),
                SecurityLevel::Private.as_str(),
            ];
            Ok(enum_key_sql("i.security_level", &values))
        }
        _ => Err(IwError::new(
            ErrorCode::MemoryError,
            "dimension is not a single-valued item dimension",
        )),
    }
}

fn asset_key_sql(dimension: CompositionDimension) -> (String, Vec<SqlValue>) {
    match dimension {
        CompositionDimension::StorageMode => {
            let values: Vec<&str> = StorageMode::ALL
                .iter()
                .map(|value| value.as_str())
                .collect();
            enum_key_sql("a.storage_mode", &values)
        }
        _ => (text_key_sql("a.mime_type", true), Vec::new()),
    }
}

fn source_key_sql(dimension: CompositionDimension) -> Result<(String, Vec<SqlValue>)> {
    match dimension {
        CompositionDimension::SourceKind => {
            let values: Vec<&str> = SourceKind::ALL.iter().map(|value| value.as_str()).collect();
            Ok(enum_key_sql("s.kind", &values))
        }
        CompositionDimension::SourceApp => Ok((text_key_sql("s.source_app", false), Vec::new())),
        _ => Err(IwError::new(
            ErrorCode::MemoryError,
            "dimension is not a source dimension",
        )),
    }
}

/// A bucket-key expression that maps NULL/blank text to `unknown`.
fn text_key_sql(column: &str, lowercase: bool) -> String {
    let mut trimmed = format!("TRIM({column})");
    if lowercase {
        trimmed = format!("LOWER({trimmed})");
    }
    format!(
        "CASE WHEN {trimmed} IS NULL OR {trimmed} = '' \
         THEN '{UNKNOWN_BUCKET}' ELSE {trimmed} END"
    )
}

/// A whitelist bucket-key expression; unknown enum values fall into `unknown`.
///
/// Every whitelisted value is bound, so a stored value can never become SQL
/// syntax.
fn enum_key_sql(column: &str, values: &[&str]) -> (String, Vec<SqlValue>) {
    let normalized = format!("LOWER(TRIM({column}))");
    let placeholders = vec!["?"; values.len()].join(", ");
    let sql = format!(
        "CASE WHEN {normalized} IN ({placeholders}) THEN {normalized} \
         ELSE '{UNKNOWN_BUCKET}' END"
    );
    let params = values
        .iter()
        .map(|value| SqlValue::Text((*value).to_owned()))
        .collect();
    (sql, params)
}

/// Return `WITH tag_map(item_id, bucket_key)` for `items.tags_json`.
///
/// `tags_json` must be a JSON array. Non-text elements, blank tags, malformed
/// JSON and non-array JSON are all `unknown`; items with no tags at all simply
/// do not appear in a tag bucket (a tag dimension only lists tag values).
fn tag_map_cte(scope: &Scope) -> (String, Vec<SqlValue>) {
    let tag_expression = "CASE WHEN j.type = 'text' \
         THEN COALESCE(NULLIF(TRIM(j.value), ''), 'unknown') \
         ELSE 'unknown' END";
    let is_tag_array = "json_valid(i.tags_json) AND json_type(i.tags_json) = 'array'";
    let where_sql = scope.where_sql.as_str();
    let sql = format!(
        "WITH tag_map AS (\
         SELECT DISTINCT item_id, bucket_key FROM (\
         SELECT i.id AS item_id, {tag_expression} AS bucket_key \
         FROM items i JOIN json_each(CASE WHEN {is_tag_array} THEN i.tags_json ELSE '[]' END) \
         AS j WHERE {where_sql} \
         UNION ALL \
         SELECT i.id AS item_id, '{UNKNOWN_BUCKET}' AS bucket_key \
         FROM items i WHERE {where_sql} AND NOT ({is_tag_array})\
         )) "
    );
    // The scoped predicate occurs twice (one branch per tag-storage shape).
    let mut params = scope.params.clone();
    params.extend(scope.params.iter().cloned());
    (sql, params)
}

fn source_dimension(
    conn: &Connection,
    scope: &Scope,
    dimension: CompositionDimension,
) -> Result<BTreeMap<String, SourceMetrics>> {
    let (key_sql, key_params) = source_key_sql(dimension)?;
    let where_sql = scoped_where(scope);
    let sql = format!(
        "SELECT {key_sql} AS bucket_key, \
         COUNT(DISTINCT s.item_id) AS item_count, \
         COUNT(DISTINCT s.id) AS source_count \
         FROM items i JOIN sources s ON s.item_id = i.id{where_sql} GROUP BY bucket_key"
    );
    let mut params = key_params;
    params.extend_from_slice(&scope.params);
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare a source dimension", &error))?;
    let rows = statement
        .query_map(params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                SourceMetrics {
                    item_count: row.get(1)?,
                    source_count: row.get(2)?,
                },
            ))
        })
        .map_err(|error| storage_error("failed to aggregate a source dimension", &error))?;
    let mut metrics: BTreeMap<String, SourceMetrics> = BTreeMap::new();
    for row in rows {
        let (key, values) =
            row.map_err(|error| storage_error("failed to read a source bucket", &error))?;
        metrics.insert(key, values);
    }
    Ok(metrics)
}

fn created_month_dimension(
    conn: &Connection,
    scope: &Scope,
    time_zone: &MemoryTimeZone,
) -> Result<(DimensionMetrics, DimensionUnique)> {
    // SQLite does not know IANA time zones, so the item -> local month map is
    // computed once in Rust from one scoped item statement; the asset metrics
    // come from two per-item grouped statements. Still a fixed number of
    // statements: no per-item round trip.
    let where_sql = scoped_where(scope);
    let mut metrics: BTreeMap<String, BucketMetrics> = BTreeMap::new();
    let mut month_by_item: BTreeMap<String, String> = BTreeMap::new();
    {
        let sql =
            format!("SELECT i.id AS item_id, i.created_at AS created_at FROM items i{where_sql}");
        let mut statement = conn.prepare(&sql).map_err(|error| {
            storage_error(
                "failed to prepare the created-month item projection",
                &error,
            )
        })?;
        let rows = statement
            .query_map(params_from_iter(scope.params.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, SqlValue>(1)?))
            })
            .map_err(|error| {
                storage_error("failed to read the created-month item projection", &error)
            })?;
        for row in rows {
            let (item_id, created_at) =
                row.map_err(|error| storage_error("failed to read an item month", &error))?;
            let key = match created_at {
                SqlValue::Integer(micros) => match ts_from_micros(micros) {
                    Ok(instant) => {
                        let date = local_day(instant, time_zone);
                        format!("{:04}-{:02}", date.year(), date.month())
                    }
                    Err(_) => UNKNOWN_BUCKET.to_owned(),
                },
                // An unparsable stored timestamp is classified as unknown in
                // Rust, never silently treated as Unix epoch or as "now".
                _ => UNKNOWN_BUCKET.to_owned(),
            };
            month_by_item.insert(item_id, key.clone());
            let bucket = metrics.entry(key).or_default();
            bucket.item_count += 1;
        }
    }
    {
        let sql = format!(
            "SELECT i.id AS item_id, COUNT(DISTINCT a.id) AS asset_count, \
             COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' THEN a.size_bytes ELSE 0 END), 0) \
                 AS inline_bytes, \
             COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, \
             COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' THEN a.size_bytes ELSE 0 END), 0) \
                 AS managed_logical_bytes, \
             COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' THEN a.size_bytes ELSE 0 END), 0) \
                 AS referenced_bytes \
             FROM items i JOIN assets a ON a.item_id = i.id{where_sql} GROUP BY i.id"
        );
        let mut statement = conn.prepare(&sql).map_err(|error| {
            storage_error(
                "failed to prepare the created-month asset projection",
                &error,
            )
        })?;
        let rows = statement
            .query_map(params_from_iter(scope.params.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    BucketMetrics {
                        item_count: 0,
                        asset_count: row.get(1)?,
                        inline_bytes: row.get(2)?,
                        logical_bytes: row.get(3)?,
                        managed_logical_bytes: row.get(4)?,
                        referenced_bytes: row.get(5)?,
                    },
                ))
            })
            .map_err(|error| {
                storage_error("failed to read the created-month asset projection", &error)
            })?;
        for row in rows {
            let (item_id, values) =
                row.map_err(|error| storage_error("failed to read an asset month row", &error))?;
            if let Some(key) = month_by_item.get(&item_id) {
                if let Some(bucket) = metrics.get_mut(key) {
                    bucket.asset_count += values.asset_count;
                    bucket.inline_bytes += values.inline_bytes;
                    bucket.logical_bytes += values.logical_bytes;
                    bucket.managed_logical_bytes += values.managed_logical_bytes;
                    bucket.referenced_bytes += values.referenced_bytes;
                }
            }
        }
    }
    let mut sizes_by_bucket: BTreeMap<String, BTreeMap<String, BTreeSet<i64>>> = metrics
        .keys()
        .map(|key| (key.clone(), BTreeMap::new()))
        .collect();
    {
        let sql = format!(
            "SELECT i.id AS item_id, a.sha256 AS sha256, a.size_bytes AS size_bytes \
             FROM items i JOIN assets a ON a.item_id = i.id \
             WHERE {scope_where} AND a.storage_mode = 'managed'",
            scope_where = scope.where_sql
        );
        let mut statement = conn.prepare(&sql).map_err(|error| {
            storage_error(
                "failed to prepare the created-month managed projection",
                &error,
            )
        })?;
        let rows = statement
            .query_map(params_from_iter(scope.params.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|error| {
                storage_error(
                    "failed to read the created-month managed projection",
                    &error,
                )
            })?;
        for row in rows {
            let (item_id, sha256, size_bytes) =
                row.map_err(|error| storage_error("failed to read a managed month row", &error))?;
            if let Some(key) = month_by_item.get(&item_id) {
                if let Some(hashes) = sizes_by_bucket.get_mut(key) {
                    hashes.entry(sha256).or_default().insert(size_bytes);
                }
            }
        }
    }
    let mut unique: BTreeMap<String, Option<i64>> = BTreeMap::new();
    for (key, hashes) in &sizes_by_bucket {
        if hashes.values().any(|sizes| sizes.len() > 1) {
            unique.insert(key.clone(), None);
        } else {
            let bytes = hashes
                .values()
                .map(|sizes| sizes.iter().next().copied().unwrap_or(0))
                .sum();
            unique.insert(key.clone(), Some(bytes));
        }
    }
    Ok((metrics, unique))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_parse_and_list_every_value() {
        assert_eq!(
            CompositionDimension::parse(" Primary_Type ").expect("parse"),
            CompositionDimension::PrimaryType
        );
        let error = CompositionDimension::parse("bogus").expect_err("must reject");
        assert_eq!(error.details()["field"], "dimension");
        assert_eq!(
            error.details()["allowed"],
            json!([
                "primary_type",
                "category",
                "security_level",
                "created_month",
                "tag",
                "source_kind",
                "source_app",
                "storage_mode",
                "mime_type"
            ])
        );
        let mut seen = BTreeSet::new();
        for dimension in CompositionDimension::ALL {
            assert!(seen.insert(dimension.as_str()));
        }
        assert_eq!(seen.len(), 9);
    }

    #[test]
    fn hash_conflict_coverage_is_partial_and_counted() {
        let coverage = coverage_block(2);
        assert_eq!(coverage.state, "partial");
        assert_eq!(coverage.unknown_count, 2);
        assert_eq!(coverage.reasons[0].code, HASH_SIZE_CONFLICT);
        assert_eq!(coverage.reasons[0].count, 2);
        assert_eq!(coverage_block(0), CoverageDto::full());
    }
}
