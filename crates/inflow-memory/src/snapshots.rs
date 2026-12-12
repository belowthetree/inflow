//! Persisted day/month memory snapshots: building → ready switch, exact-key
//! reads and retention.
//!
//! A snapshot row is addressed by a **full key**:
//! `(scope_hash, snapshot_kind, granularity, period_start, period_end, as_of,
//! algorithm_version, settings_hash, permission_epoch, audience)`. The schema's
//! partial unique index (`uq_memory_snapshots_ready`, `WHERE state = 'ready'`)
//! makes "at most one readable row per key" a database invariant instead of a
//! convention.
//!
//! * [`SnapshotService::begin`] only writes a `building` row. A building row is
//!   never readable.
//! * [`SnapshotService::mark_ready`] demotes every previous `ready` row of the
//!   same key to `stale` (reason `superseded`, payload untouched) and then
//!   publishes the new row inside one savepoint, so a failure can never leave
//!   two readable rows or a half-published payload.
//! * [`SnapshotService::mark_failed`] keeps the previous payload readable as
//!   `stale` + `partial` (reason is the stable error code) and writes the failed
//!   row's own partial coverage. The previous payload is never overwritten.
//! * [`SnapshotService::find_ready`] matches the whole key and only returns
//!   `ready`; `stale`/`failed`/`building` rows are never substituted.
//! * [`SnapshotService::cleanup`] applies the configured day/month retention
//!   while always keeping the newest `ready` row per scope; `building` rows and
//!   every non-snapshot table are untouched.
//!
//! Snapshot payloads are aggregates only: composition totals/buckets,
//! completeness counters and the demand projection, plus row counts. They never
//! contain query text, source paths or authoritative document content. This
//! module never probes the filesystem and never hashes content.

use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Datelike, TimeDelta, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::{storage_error, ts_from_micros, ts_to_micros};
use inflow_storage::{index, vectors};

use crate::completeness::CompletenessDto;
use crate::composition::{CompositionOverviewDto, CoverageDto, CoverageReasonDto};
use crate::contracts::{
    canonical_json, sha256_hex, MemoryAudience, MemoryGranularity, MemorySnapshotState,
    SNAPSHOT_ALGORITHM_VERSION,
};
use crate::demands::DemandListDto;
use crate::entries::permission_epoch;
use crate::outbox::MemoryOutbox;
use crate::settings::MemorySettings;
use crate::timezones::{
    format_utc_micros, local_day, local_to_utc, resolve_time_zone, truncate_micros,
    utc_subtract_days, MemoryTimeZone,
};

/// Hard cap on one stored `payload_json` (design §13.3: bounded DTOs).
pub const MAX_SNAPSHOT_PAYLOAD_BYTES: usize = 262_144;
/// Stable coverage reason recorded when a newer `ready` row replaces an older one.
pub const SUPERSEDED_REASON: &str = "superseded";
/// Stable coverage reason written when a build fails.
pub const SNAPSHOT_BUILD_FAILED_CODE: &str = "snapshot_build_failed";
/// Default number of rows returned by [`SnapshotService::latest`].
pub const DEFAULT_LATEST_LIMIT: u32 = 10;
/// Largest accepted `latest`/`find_latest` page.
pub const MAX_SNAPSHOT_LIMIT: u32 = 100;

const OVERVIEW_SCOPE_JSON: &str = "{}";
const MAX_ALGORITHM_VERSION_CHARS: usize = 64;
const MIN_SETTINGS_HASH_CHARS: usize = 8;
const MAX_SETTINGS_HASH_CHARS: usize = 80;
const MAX_REASON_CODE_CHARS: usize = 64;

static SAVEPOINT_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The three persisted snapshot kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemorySnapshotKind {
    Overview,
    Composition,
    Completeness,
}

impl MemorySnapshotKind {
    /// Every supported kind, in wire order.
    pub const ALL: [Self; 3] = [Self::Overview, Self::Composition, Self::Completeness];

    /// Wire value stored in `memory_snapshots.snapshot_kind`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Composition => "composition",
            Self::Completeness => "completeness",
        }
    }

    /// Parse a wire value; unknown values are a stable validation error.
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "overview" => Ok(Self::Overview),
            "composition" => Ok(Self::Composition),
            "completeness" => Ok(Self::Completeness),
            _ => Err(IwError::validation(
                "snapshot_kind",
                "invalid snapshot kind; expected overview, composition or completeness",
            )),
        }
    }
}

impl std::fmt::Display for MemorySnapshotKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Public snapshot DTO; JSON columns are decoded objects, never JSON text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapshotDto {
    pub snapshot_id: String,
    pub snapshot_kind: String,
    pub granularity: String,
    pub state: String,
    pub read_mode: String,
    pub scope: Value,
    pub scope_hash: String,
    pub period_start: String,
    pub period_end: String,
    pub as_of: String,
    pub time_zone: String,
    pub audience: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub permission_epoch: i64,
    pub source_watermark: Value,
    pub coverage: Value,
    pub payload: Value,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub stale_at: Option<String>,
}

/// Full read key. Every field except the optional period/as_of filter must match
/// the stored row exactly; a mismatching key never falls back to another row.
#[derive(Debug, Clone)]
pub struct SnapshotKey<'a> {
    pub kind: MemorySnapshotKind,
    pub granularity: MemoryGranularity,
    pub scope_hash: &'a str,
    pub audience: MemoryAudience,
    pub settings_hash: &'a str,
    pub algorithm_version: &'a str,
    pub permission_epoch: i64,
    /// Only return the row for this exact `period_start`, when set.
    pub period_start: Option<DateTime<Utc>>,
    /// Only return the row for this exact `as_of`, when set.
    pub as_of: Option<DateTime<Utc>>,
}

/// Input for one `building` row.
pub struct SnapshotBegin<'a> {
    pub kind: MemorySnapshotKind,
    pub granularity: MemoryGranularity,
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    pub as_of: DateTime<Utc>,
    pub time_zone: &'a MemoryTimeZone,
    pub scope: &'a Map<String, Value>,
    pub settings: &'a MemorySettings,
    pub audience: MemoryAudience,
    pub permission_epoch: i64,
    pub source_watermark: &'a Map<String, Value>,
    pub algorithm_version: &'a str,
    pub payload: &'a Map<String, Value>,
    pub coverage: Option<&'a CoverageDto>,
    pub now: DateTime<Utc>,
}

/// The three already-computed aggregates embedded in an overview snapshot.
pub struct OverviewAggregates<'a> {
    pub composition: &'a CompositionOverviewDto,
    pub completeness: &'a CompletenessDto,
    pub demands: &'a DemandListDto,
}

/// Input for [`SnapshotService::build_overview`].
pub struct OverviewBuild<'a> {
    pub settings: &'a MemorySettings,
    pub audience: MemoryAudience,
    pub granularity: MemoryGranularity,
    pub time_zone: &'a MemoryTimeZone,
    pub scope: &'a Map<String, Value>,
    pub aggregates: OverviewAggregates<'a>,
    pub now: DateTime<Utc>,
}

/// Persist, publish, read and expire memory snapshots.
///
/// The service is stateless: every method takes the caller's connection or
/// transaction, so a snapshot build and its publication can share one
/// consistent write transaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct SnapshotService;

impl SnapshotService {
    /// A stateless service; construct once per call site.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    // ------------------------------------------------------------------
    // Write
    // ------------------------------------------------------------------

    /// Insert one `building` row and return its id.
    ///
    /// The caller's transaction owns the commit. Nothing becomes readable until
    /// [`Self::mark_ready`] succeeds.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown enum value, an inverted window, a
    /// negative permission epoch, a malformed settings hash/algorithm version or
    /// an oversized payload; `storage_error` when SQLite reports a failure.
    pub fn begin(&self, tx: &Transaction<'_>, input: &SnapshotBegin<'_>) -> Result<String> {
        let scope_json = canonical_json(&Value::Object(input.scope.clone()))?;
        let scope_hash = sha256_hex(&scope_json);
        let payload_json = encode_payload(input.payload)?;
        let watermark_json = canonical_json(&Value::Object(input.source_watermark.clone()))?;
        let coverage_json = coverage_json(input.coverage)?;
        let settings_hash = validate_settings_hash(&input.settings.settings_hash())?;
        let algorithm_version = validate_algorithm_version(input.algorithm_version)?;
        let epoch = validate_permission_epoch(input.permission_epoch)?;
        let time_zone = validate_time_zone(input.time_zone.name())?;
        let period_start = truncate_micros(input.period_start);
        let period_end = truncate_micros(input.period_end);
        if period_start >= period_end {
            return Err(IwError::validation(
                "period_start",
                "period_start must be earlier than period_end",
            ));
        }
        let as_of = truncate_micros(input.as_of);
        let now = truncate_micros(input.now);
        let snapshot_id = Uuid::now_v7().to_string();
        let kind = input.kind.as_str();
        let granularity = input.granularity.as_str();
        let audience = input.audience.as_str();
        let state = MemorySnapshotState::Building.as_str();
        let (created, completed, stale): (i64, Option<i64>, Option<i64>) =
            (ts_to_micros(now), None, None);

        self.savepoint(tx, |tx| {
            tx.execute(
                "INSERT INTO memory_snapshots(\
                 id, snapshot_kind, granularity, scope_json, scope_hash, period_start, \
                 period_end, as_of, time_zone, state, payload_json, algorithm_version, \
                 source_watermark, settings_hash, permission_epoch, audience, coverage_json, \
                 created_at, completed_at, stale_at\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
                 ?16, ?17, ?18, ?19, ?20)",
                params![
                    snapshot_id,
                    kind,
                    granularity,
                    scope_json,
                    scope_hash,
                    ts_to_micros(period_start),
                    ts_to_micros(period_end),
                    ts_to_micros(as_of),
                    time_zone,
                    state,
                    payload_json,
                    algorithm_version,
                    watermark_json,
                    settings_hash,
                    epoch,
                    audience,
                    coverage_json,
                    created,
                    completed,
                    stale,
                ],
            )
            .map_err(|error| storage_error("failed to insert a memory snapshot", &error))?;
            Ok(())
        })?;
        Ok(snapshot_id)
    }

    /// Atomically publish `snapshot_id` as the readable row of its key.
    ///
    /// The previous `ready` row for the exact same key is demoted to `stale` with
    /// reason [`SUPERSEDED_REASON`] first; its payload is left untouched. Calling
    /// this twice for the same id is idempotent and returns the ready DTO.
    ///
    /// # Errors
    ///
    /// `memory_snapshot_not_found` when the id does not exist; `validation_error`
    /// when a `failed` or `ready`-with-other-id state cannot be published or the
    /// payload/coverage is invalid; `storage_error` for SQLite failures.
    pub fn mark_ready(
        &self,
        tx: &Transaction<'_>,
        snapshot_id: &str,
        payload: Option<&Map<String, Value>>,
        coverage: Option<&CoverageDto>,
        now: DateTime<Utc>,
    ) -> Result<SnapshotDto> {
        let now = truncate_micros(now);
        let row = self.require_row(tx, snapshot_id)?;
        if row.state == MemorySnapshotState::Ready.as_str() {
            return row.into_dto();
        }
        if row.state == MemorySnapshotState::Failed.as_str() {
            return Err(IwError::validation(
                "snapshot_id",
                "a failed snapshot cannot be published as ready",
            ));
        }
        let payload_json = match payload {
            Some(value) => encode_payload(value)?,
            None => row.payload_text.clone(),
        };
        let coverage_json = match coverage {
            Some(value) => coverage_json(Some(value))?,
            None => row.coverage_text.clone(),
        };
        let stamp = ts_to_micros(now);
        let id = row.snapshot_id.clone();
        self.savepoint(tx, |tx| {
            demote_previous_ready(tx, &row, SUPERSEDED_REASON, stamp)?;
            let changed = tx
                .execute(
                    "UPDATE memory_snapshots SET state = ?1, payload_json = ?2, \
                     coverage_json = ?3, completed_at = ?4, stale_at = NULL \
                     WHERE id = ?5 AND state <> ?6",
                    params![
                        MemorySnapshotState::Ready.as_str(),
                        payload_json,
                        coverage_json,
                        stamp,
                        id,
                        MemorySnapshotState::Ready.as_str(),
                    ],
                )
                .map_err(|error| storage_error("failed to publish a memory snapshot", &error))?;
            if changed == 0 {
                return Err(IwError::new(
                    ErrorCode::MemorySnapshotNotFound,
                    "memory snapshot not found",
                ));
            }
            Ok(())
        })?;
        let updated = self.require_row(tx, snapshot_id)?;
        updated.into_dto()
    }

    /// Mark one build as failed without touching the previous readable payload.
    ///
    /// The previous `ready` row of the key is demoted to `stale` + `partial` with
    /// `error_code` as an extra reason, but its payload is preserved. The failed
    /// row itself carries the same stable reason and is never readable.
    ///
    /// # Errors
    ///
    /// `memory_snapshot_not_found` for an unknown id; `validation_error` when the
    /// row is `ready` or the error code is not a stable identifier.
    pub fn mark_failed(
        &self,
        tx: &Transaction<'_>,
        snapshot_id: &str,
        error_code: &str,
        now: DateTime<Utc>,
    ) -> Result<SnapshotDto> {
        let code = validate_stable_code(error_code)?;
        let stamp = ts_to_micros(truncate_micros(now));
        let row = self.require_row(tx, snapshot_id)?;
        if row.state == MemorySnapshotState::Ready.as_str() {
            return Err(IwError::validation(
                "snapshot_id",
                "a ready snapshot cannot be marked failed",
            ));
        }
        let failed_coverage = coverage_json(Some(&CoverageDto {
            state: "partial".to_owned(),
            unknown_count: 0,
            stale: false,
            reasons: vec![CoverageReasonDto {
                code: code.clone(),
                count: 1,
            }],
        }))?;
        let id = row.snapshot_id.clone();
        self.savepoint(tx, |tx| {
            tx.execute(
                "UPDATE memory_snapshots SET state = ?1, coverage_json = ?2, \
                 completed_at = NULL WHERE id = ?3",
                params![MemorySnapshotState::Failed.as_str(), failed_coverage, id],
            )
            .map_err(|error| storage_error("failed to mark a memory snapshot failed", &error))?;
            demote_previous_ready(tx, &row, &code, stamp)?;
            Ok(())
        })?;
        self.require_row(tx, snapshot_id)?.into_dto()
    }

    /// Demote every matching `ready` row to `stale` + `partial`.
    ///
    /// Without filters every readable snapshot is invalidated (the right answer
    /// to a forgetting request or a security tightening). Payloads are
    /// preserved. Returns how many rows changed; already-stale rows are not
    /// touched again.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed scope hash or reason code.
    pub fn mark_stale(
        &self,
        tx: &Transaction<'_>,
        scope_hash: Option<&str>,
        kind: Option<MemorySnapshotKind>,
        reason_code: &str,
        now: DateTime<Utc>,
    ) -> Result<usize> {
        let code = validate_stable_code(reason_code)?;
        let stamp = ts_to_micros(truncate_micros(now));
        let mut sql =
            String::from("SELECT id, coverage_json FROM memory_snapshots WHERE state = 'ready'");
        let mut values: Vec<SqlValue> = Vec::new();
        if let Some(value) = scope_hash {
            sql.push_str(" AND scope_hash = ?");
            values.push(SqlValue::Text(validate_scope_hash(value)?));
        }
        if let Some(value) = kind {
            sql.push_str(" AND snapshot_kind = ?");
            values.push(SqlValue::Text(value.as_str().to_owned()));
        }
        self.savepoint(tx, |tx| {
            let rows = select_rows(tx, &sql, values)?;
            let mut changed = 0_usize;
            for (id, coverage) in rows {
                let demoted = stale_coverage(&coverage, &code)?;
                changed += tx
                    .execute(
                        "UPDATE memory_snapshots SET state = ?1, stale_at = ?2, \
                         coverage_json = ?3 WHERE id = ?4 AND state = ?5",
                        params![
                            MemorySnapshotState::Stale.as_str(),
                            stamp,
                            demoted,
                            id,
                            MemorySnapshotState::Ready.as_str(),
                        ],
                    )
                    .map_err(|error| {
                        storage_error("failed to invalidate a memory snapshot", &error)
                    })?;
            }
            Ok(changed)
        })
    }

    // ------------------------------------------------------------------
    // Read
    // ------------------------------------------------------------------

    /// Return the newest `ready` row whose full key equals `key`.
    ///
    /// `stale`, `failed` and `building` rows are never returned, and a row
    /// produced under another settings hash, permission epoch, audience,
    /// algorithm version or scope is never substituted.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid key; `storage_error` for SQLite
    /// failures.
    pub fn find_ready(
        &self,
        conn: &Connection,
        key: &SnapshotKey<'_>,
    ) -> Result<Option<SnapshotDto>> {
        let values = key_values(key)?;
        let mut params = values;
        let mut sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM memory_snapshots WHERE state = 'ready' \
             AND snapshot_kind = ? AND granularity = ? AND scope_hash = ? AND audience = ? \
             AND settings_hash = ? AND algorithm_version = ? AND permission_epoch = ?"
        );
        if let Some(period_start) = key.period_start {
            sql.push_str(" AND period_start = ?");
            params.push(SqlValue::Integer(ts_to_micros(truncate_micros(
                period_start,
            ))));
        }
        if let Some(as_of) = key.as_of {
            sql.push_str(" AND as_of = ?");
            params.push(SqlValue::Integer(ts_to_micros(truncate_micros(as_of))));
        }
        sql.push_str(" ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT 1");
        let row = query_optional_row(conn, &sql, params)?;
        row.map(SnapshotRow::into_dto).transpose()
    }

    /// Return the newest rows of one scope in **any** state.
    ///
    /// This is the explicit "show the last result and say it is stale" read
    /// path; the row's own `state`/`coverage` decides whether it is current.
    ///
    /// # Errors
    ///
    /// `validation_error` for invalid arguments or an out-of-range limit.
    pub fn find_latest(
        &self,
        conn: &Connection,
        kind: MemorySnapshotKind,
        granularity: MemoryGranularity,
        scope_hash: &str,
        audience: MemoryAudience,
        limit: u32,
    ) -> Result<Vec<SnapshotDto>> {
        let limit = validate_limit(limit, MAX_SNAPSHOT_LIMIT)?;
        let scope_hash = validate_scope_hash(scope_hash)?;
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM memory_snapshots \
             WHERE snapshot_kind = ? AND granularity = ? AND scope_hash = ? AND audience = ? \
             ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT ?"
        );
        let values = vec![
            SqlValue::Text(kind.as_str().to_owned()),
            SqlValue::Text(granularity.as_str().to_owned()),
            SqlValue::Text(scope_hash),
            SqlValue::Text(audience.as_str().to_owned()),
            SqlValue::Integer(i64::from(limit)),
        ];
        query_rows(conn, &sql, values)?
            .into_iter()
            .map(SnapshotRow::into_dto)
            .collect()
    }

    /// Return the most recent snapshots of one kind (or every kind).
    ///
    /// # Errors
    ///
    /// `validation_error` for an out-of-range limit.
    pub fn latest(
        &self,
        conn: &Connection,
        kind: Option<MemorySnapshotKind>,
        limit: u32,
    ) -> Result<Vec<SnapshotDto>> {
        let limit = validate_limit(limit, MAX_SNAPSHOT_LIMIT)?;
        let (sql, values) = match kind {
            Some(kind) => (
                format!(
                    "SELECT {SNAPSHOT_COLUMNS} FROM memory_snapshots \
                     WHERE snapshot_kind = ? ORDER BY as_of DESC, created_at DESC, rowid DESC \
                     LIMIT ?"
                ),
                vec![
                    SqlValue::Text(kind.as_str().to_owned()),
                    SqlValue::Integer(i64::from(limit)),
                ],
            ),
            None => (
                format!(
                    "SELECT {SNAPSHOT_COLUMNS} FROM memory_snapshots \
                     ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT ?"
                ),
                vec![SqlValue::Integer(i64::from(limit))],
            ),
        };
        query_rows(conn, &sql, values)?
            .into_iter()
            .map(SnapshotRow::into_dto)
            .collect()
    }

    // ------------------------------------------------------------------
    // Overview build
    // ------------------------------------------------------------------

    /// Persist the already-computed overview aggregates and publish them.
    ///
    /// `payload` is `{"composition", "completeness", "demands", "counts"}`; the
    /// snapshot coverage is the union of the composition and completeness
    /// coverage blocks (partial inputs make the snapshot partial). The rolling
    /// day/month window is derived from `now` in the user's time zone, and the
    /// durable source watermark is captured inside the same transaction.
    ///
    /// A publication failure marks the fresh row `failed` and is re-raised, so a
    /// caller can retry the job while the previous payload stays readable as
    /// `stale`.
    ///
    /// # Errors
    ///
    /// Propagates validation/storage errors and the publication failure.
    pub fn build_overview(
        &self,
        tx: &Transaction<'_>,
        build: &OverviewBuild<'_>,
    ) -> Result<SnapshotDto> {
        let settings = build.settings;
        settings.validate()?;
        let now = truncate_micros(build.now);
        let (period_start, period_end) = period_bounds(now, build.granularity, build.time_zone)?;
        let mut payload = Map::new();
        payload.insert(
            "composition".to_owned(),
            serde_json::to_value(build.aggregates.composition)
                .map_err(|_| IwError::internal("composition overview is not JSON-serialisable"))?,
        );
        payload.insert(
            "completeness".to_owned(),
            serde_json::to_value(build.aggregates.completeness)
                .map_err(|_| IwError::internal("completeness payload is not JSON-serialisable"))?,
        );
        payload.insert(
            "demands".to_owned(),
            serde_json::to_value(build.aggregates.demands)
                .map_err(|_| IwError::internal("demand payload is not JSON-serialisable"))?,
        );
        let mut counts = Map::new();
        for (key, table) in COUNTED_TABLES {
            let total: i64 = tx
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .map_err(|error| storage_error("failed to read memory row counts", &error))?;
            counts.insert((*key).to_owned(), json!(total));
        }
        payload.insert("counts".to_owned(), Value::Object(counts));
        let coverage = merge_coverage(&[
            &build.aggregates.composition.coverage,
            &build.aggregates.completeness.coverage,
        ]);
        let watermark = self.source_watermark(tx)?;
        let epoch = permission_epoch(tx)?;
        let begin = SnapshotBegin {
            kind: MemorySnapshotKind::Overview,
            granularity: build.granularity,
            period_start,
            period_end,
            as_of: now,
            time_zone: build.time_zone,
            scope: build.scope,
            settings,
            audience: build.audience,
            permission_epoch: epoch,
            source_watermark: &watermark,
            algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
            payload: &payload,
            coverage: Some(&coverage),
            now,
        };
        let snapshot_id = self.begin(tx, &begin)?;
        match self.mark_ready(tx, &snapshot_id, None, None, now) {
            Ok(dto) => Ok(dto),
            Err(error) => {
                // The failed marker is best effort; the publication error is the
                // one the caller must see.
                let _ = self.mark_failed(tx, &snapshot_id, SNAPSHOT_BUILD_FAILED_CODE, now);
                Err(error)
            }
        }
    }

    /// Return the durable watermark a snapshot is declared complete for.
    ///
    /// `outbox_sequence` is the current change-feed head; the index and
    /// embedding generations are the active storage generations (`null` when
    /// none has ever been recorded, never a guessed number).
    ///
    /// # Errors
    ///
    /// `storage_error` when SQLite reports a failure.
    pub fn source_watermark(&self, conn: &Connection) -> Result<Map<String, Value>> {
        let head = MemoryOutbox.stats(conn)?.head_sequence;
        let index_generation = index::active_generation(conn)?;
        let embedding_generation = vectors::active_generation(conn)?;
        let mut watermark = Map::new();
        watermark.insert("outbox_sequence".to_owned(), json!(head));
        watermark.insert(
            "index_generation".to_owned(),
            if index_generation > 0 {
                json!(index_generation)
            } else {
                Value::Null
            },
        );
        watermark.insert(
            "embedding_generation".to_owned(),
            if embedding_generation > 0 {
                json!(embedding_generation)
            } else {
                Value::Null
            },
        );
        Ok(watermark)
    }

    /// Read the ready overview snapshot for the current settings/permission
    /// epoch, or return an explicit `bootstrap` marker.
    ///
    /// The result never silently switches to a live computation: with no
    /// matching ready row the payload is `state=bootstrap`,
    /// `read_mode=snapshot`, empty aggregates and
    /// `coverage=partial(no_ready_snapshot)`. A stale/failed/building row is
    /// reported by [`crate::status`], not substituted here.
    ///
    /// # Errors
    ///
    /// Propagates settings/storage failures.
    pub fn read_overview(
        &self,
        conn: &Connection,
        settings: &MemorySettings,
        audience: MemoryAudience,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        settings.validate()?;
        let epoch = permission_epoch(conn)?;
        let algorithm_version = SNAPSHOT_ALGORITHM_VERSION;
        let scope_hash = sha256_hex(OVERVIEW_SCOPE_JSON);
        let settings_hash = settings.settings_hash();
        let key = SnapshotKey {
            kind: MemorySnapshotKind::Overview,
            granularity: MemoryGranularity::Day,
            scope_hash: &scope_hash,
            audience,
            settings_hash: &settings_hash,
            algorithm_version,
            permission_epoch: epoch,
            period_start: None,
            as_of: None,
        };
        if let Some(row) = self.find_ready(conn, &key)? {
            let mut payload = Map::new();
            payload.insert("read_mode".to_owned(), json!("snapshot"));
            payload.insert("state".to_owned(), json!(row.state));
            payload.insert("snapshot_id".to_owned(), json!(row.snapshot_id));
            payload.insert("as_of".to_owned(), json!(row.as_of));
            payload.insert("period_start".to_owned(), json!(row.period_start));
            payload.insert("period_end".to_owned(), json!(row.period_end));
            payload.insert("granularity".to_owned(), json!(row.granularity));
            payload.insert("time_zone".to_owned(), json!(row.time_zone));
            payload.insert("audience".to_owned(), json!(row.audience));
            payload.insert("algorithm_version".to_owned(), json!(row.algorithm_version));
            payload.insert("settings_hash".to_owned(), json!(row.settings_hash));
            payload.insert("permission_epoch".to_owned(), json!(row.permission_epoch));
            payload.insert("source_watermark".to_owned(), row.source_watermark.clone());
            for field in ["composition", "completeness", "demands", "counts"] {
                payload.insert(
                    field.to_owned(),
                    row.payload.get(field).cloned().unwrap_or(Value::Null),
                );
            }
            payload.insert("coverage".to_owned(), row.coverage.clone());
            return Ok(Value::Object(payload));
        }
        let time_zone = resolve_time_zone(&settings.time_zone)?;
        let mut payload = Map::new();
        payload.insert("read_mode".to_owned(), json!("snapshot"));
        payload.insert("state".to_owned(), json!("bootstrap"));
        payload.insert("snapshot_id".to_owned(), Value::Null);
        payload.insert("as_of".to_owned(), json!(format_utc_micros(now)));
        payload.insert("period_start".to_owned(), Value::Null);
        payload.insert("period_end".to_owned(), Value::Null);
        payload.insert("granularity".to_owned(), Value::Null);
        payload.insert("time_zone".to_owned(), json!(time_zone.name()));
        payload.insert("audience".to_owned(), json!(audience.as_str()));
        payload.insert("algorithm_version".to_owned(), json!(algorithm_version));
        payload.insert("settings_hash".to_owned(), json!(settings.settings_hash()));
        payload.insert("permission_epoch".to_owned(), json!(epoch));
        payload.insert("source_watermark".to_owned(), json!({}));
        for field in ["composition", "completeness", "demands"] {
            payload.insert(field.to_owned(), Value::Null);
        }
        payload.insert("counts".to_owned(), json!({}));
        payload.insert(
            "coverage".to_owned(),
            coverage_value(&CoverageDto {
                state: "partial".to_owned(),
                unknown_count: 0,
                stale: false,
                reasons: vec![CoverageReasonDto {
                    code: "no_ready_snapshot".to_owned(),
                    count: 1,
                }],
            })?,
        );
        Ok(Value::Object(payload))
    }

    // ------------------------------------------------------------------
    // Retention
    // ------------------------------------------------------------------

    /// Delete expired day/month snapshots and return how many went away.
    ///
    /// Only `ready`/`stale`/`failed` rows whose window ended before the
    /// retention boundary are removed. The newest `ready` row per
    /// `(snapshot_kind, scope_hash, audience)` is always kept, even when its
    /// window is already outside the boundary, so retention can never leave a
    /// dashboard without any readable snapshot. `building` rows belong to a live
    /// build and entries, revisions, evidence, suppressions, events, demands,
    /// audit rows and outbox rows are never touched here.
    ///
    /// # Errors
    ///
    /// `validation_error` for invalid settings; `storage_error` for SQLite
    /// failures.
    pub fn cleanup(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<usize> {
        settings.validate()?;
        let now = truncate_micros(now);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let day_boundary = utc_subtract_days(now, settings.daily_snapshot_retention_days, &zone)?;
        let month_boundary =
            subtract_months(now, settings.monthly_snapshot_retention_months, &zone)?;
        self.savepoint(tx, |tx| {
            let mut removed = 0_usize;
            for (granularity, boundary) in [
                (MemoryGranularity::Day, day_boundary),
                (MemoryGranularity::Month, month_boundary),
            ] {
                removed += tx
                    .execute(
                        "DELETE FROM memory_snapshots WHERE granularity = ?1 \
                         AND state IN ('ready', 'stale', 'failed') AND period_end < ?2 \
                         AND id NOT IN (\
                           SELECT id FROM (\
                             SELECT id, ROW_NUMBER() OVER (\
                               PARTITION BY snapshot_kind, scope_hash, audience \
                               ORDER BY period_start DESC, as_of DESC, created_at DESC, id DESC\
                             ) AS position FROM memory_snapshots \
                             WHERE granularity = ?1 AND state = 'ready'\
                           ) WHERE position = 1\
                         )",
                        params![
                            granularity.as_str(),
                            ts_to_micros(truncate_micros(boundary))
                        ],
                    )
                    .map_err(|error| storage_error("failed to expire memory snapshots", &error))?;
            }
            Ok(removed)
        })
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    fn savepoint<T>(
        &self,
        tx: &Transaction<'_>,
        body: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let name = format!(
            "memory_snapshot_sp_{}",
            SAVEPOINT_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        tx.execute(&format!("SAVEPOINT {name}"), [])
            .map_err(|error| storage_error("failed to start a snapshot savepoint", &error))?;
        match body(tx) {
            Ok(value) => {
                tx.execute(&format!("RELEASE SAVEPOINT {name}"), [])
                    .map_err(|error| {
                        storage_error("failed to release a snapshot savepoint", &error)
                    })?;
                Ok(value)
            }
            Err(error) => {
                let _ = tx.execute(&format!("ROLLBACK TO SAVEPOINT {name}"), []);
                let _ = tx.execute(&format!("RELEASE SAVEPOINT {name}"), []);
                Err(error)
            }
        }
    }

    fn require_row(&self, conn: &Connection, snapshot_id: &str) -> Result<SnapshotRow> {
        if snapshot_id.len() != 36 {
            return Err(IwError::new(
                ErrorCode::MemorySnapshotNotFound,
                "memory snapshot not found",
            ));
        }
        let sql = format!("SELECT {SNAPSHOT_COLUMNS} FROM memory_snapshots WHERE id = ?1");
        query_optional_row(conn, &sql, vec![SqlValue::Text(snapshot_id.to_owned())])?.ok_or_else(
            || {
                IwError::new(
                    ErrorCode::MemorySnapshotNotFound,
                    "memory snapshot not found",
                )
            },
        )
    }
}

/// Row counts of the semantic memory tables (aggregates only).
///
/// # Errors
///
/// `storage_error` when SQLite reports a failure.
pub fn memory_row_counts(conn: &Connection) -> Result<Map<String, Value>> {
    let mut counts = Map::new();
    for (key, table) in COUNTED_TABLES {
        let total: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|error| storage_error("failed to read memory row counts", &error))?;
        counts.insert((*key).to_owned(), json!(total));
    }
    Ok(counts)
}

/// The empty canonical scope used by overview/dashboard snapshots.
#[must_use]
pub fn overview_scope() -> Map<String, Value> {
    Map::new()
}

/// `sha256` of the canonical empty overview scope (`{}`).
#[must_use]
pub fn overview_scope_hash() -> String {
    sha256_hex(OVERVIEW_SCOPE_JSON)
}

const COUNTED_TABLES: [(&str, &str); 4] = [
    ("entries", "memory_entries"),
    ("events", "memory_events"),
    ("suppressions", "memory_suppressions"),
    ("demands", "memory_demands"),
];

const SNAPSHOT_COLUMNS: &str = "id, snapshot_kind, granularity, scope_json, scope_hash, \
     period_start, period_end, as_of, time_zone, state, payload_json, algorithm_version, \
     source_watermark, settings_hash, permission_epoch, audience, coverage_json, created_at, \
     completed_at, stale_at";

struct SnapshotRow {
    snapshot_id: String,
    snapshot_kind: String,
    granularity: String,
    scope_json: String,
    scope_hash: String,
    period_start: i64,
    period_end: i64,
    as_of: i64,
    time_zone: String,
    state: String,
    payload_text: String,
    algorithm_version: String,
    watermark_text: String,
    settings_hash: String,
    permission_epoch: i64,
    audience: String,
    coverage_text: String,
    created_at: i64,
    completed_at: Option<i64>,
    stale_at: Option<i64>,
}

impl SnapshotRow {
    fn into_dto(self) -> Result<SnapshotDto> {
        Ok(SnapshotDto {
            snapshot_id: self.snapshot_id,
            snapshot_kind: self.snapshot_kind,
            granularity: self.granularity,
            state: self.state,
            read_mode: "snapshot".to_owned(),
            scope: decode_json(&self.scope_json),
            scope_hash: self.scope_hash,
            period_start: format_micros(self.period_start)?,
            period_end: format_micros(self.period_end)?,
            as_of: format_micros(self.as_of)?,
            time_zone: self.time_zone,
            audience: self.audience,
            algorithm_version: self.algorithm_version,
            settings_hash: self.settings_hash,
            permission_epoch: self.permission_epoch,
            source_watermark: decode_json(&self.watermark_text),
            coverage: decode_json(&self.coverage_text),
            payload: decode_json(&self.payload_text),
            created_at: format_micros(self.created_at)?,
            completed_at: self.completed_at.map(format_micros).transpose()?,
            stale_at: self.stale_at.map(format_micros).transpose()?,
        })
    }
}

fn snapshot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRow> {
    Ok(SnapshotRow {
        snapshot_id: row.get(0)?,
        snapshot_kind: row.get(1)?,
        granularity: row.get(2)?,
        scope_json: row.get(3)?,
        scope_hash: row.get(4)?,
        period_start: row.get(5)?,
        period_end: row.get(6)?,
        as_of: row.get(7)?,
        time_zone: row.get(8)?,
        state: row.get(9)?,
        payload_text: row.get(10)?,
        algorithm_version: row.get(11)?,
        watermark_text: row.get(12)?,
        settings_hash: row.get(13)?,
        permission_epoch: row.get(14)?,
        audience: row.get(15)?,
        coverage_text: row.get(16)?,
        created_at: row.get(17)?,
        completed_at: row.get(18)?,
        stale_at: row.get(19)?,
    })
}

fn select_rows(
    conn: &Connection,
    sql: &str,
    values: Vec<SqlValue>,
) -> Result<Vec<(String, String)>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare a snapshot query", &error))?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage_error("failed to read memory snapshots", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode memory snapshots", &error))?;
    Ok(rows)
}

fn query_optional_row(
    conn: &Connection,
    sql: &str,
    values: Vec<SqlValue>,
) -> Result<Option<SnapshotRow>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare a snapshot query", &error))?;
    statement
        .query_row(params_from_iter(values.iter()), snapshot_row)
        .optional()
        .map_err(|error| storage_error("failed to read a memory snapshot", &error))
}

fn query_rows(conn: &Connection, sql: &str, values: Vec<SqlValue>) -> Result<Vec<SnapshotRow>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare a snapshot query", &error))?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), snapshot_row)
        .map_err(|error| storage_error("failed to read memory snapshots", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode memory snapshots", &error))?;
    Ok(rows)
}

fn demote_previous_ready(
    tx: &Transaction<'_>,
    row: &SnapshotRow,
    reason: &str,
    stamp: i64,
) -> Result<()> {
    let mut statement = tx
        .prepare(
            "SELECT id, coverage_json FROM memory_snapshots \
             WHERE state = 'ready' AND id <> ?1 AND scope_hash = ?2 AND snapshot_kind = ?3 \
             AND granularity = ?4 AND period_start = ?5 AND period_end = ?6 AND as_of = ?7 \
             AND algorithm_version = ?8 AND settings_hash = ?9 AND permission_epoch = ?10 \
             AND audience = ?11",
        )
        .map_err(|error| {
            storage_error(
                "failed to prepare the previous ready snapshot query",
                &error,
            )
        })?;
    let previous = statement
        .query_map(
            params![
                row.snapshot_id,
                row.scope_hash,
                row.snapshot_kind,
                row.granularity,
                row.period_start,
                row.period_end,
                row.as_of,
                row.algorithm_version,
                row.settings_hash,
                row.permission_epoch,
                row.audience,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|error| storage_error("failed to read previous ready snapshots", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode previous ready snapshots", &error))?;
    drop(statement);
    for (id, coverage) in previous {
        let demoted = stale_coverage(&coverage, reason)?;
        tx.execute(
            "UPDATE memory_snapshots SET state = ?1, stale_at = ?2, coverage_json = ?3 \
             WHERE id = ?4 AND state = ?5",
            params![
                MemorySnapshotState::Stale.as_str(),
                stamp,
                demoted,
                id,
                MemorySnapshotState::Ready.as_str(),
            ],
        )
        .map_err(|error| storage_error("failed to demote a memory snapshot", &error))?;
    }
    Ok(())
}

fn key_values(key: &SnapshotKey<'_>) -> Result<Vec<SqlValue>> {
    Ok(vec![
        SqlValue::Text(key.kind.as_str().to_owned()),
        SqlValue::Text(key.granularity.as_str().to_owned()),
        SqlValue::Text(validate_scope_hash(key.scope_hash)?),
        SqlValue::Text(key.audience.as_str().to_owned()),
        SqlValue::Text(validate_settings_hash(key.settings_hash)?),
        SqlValue::Text(validate_algorithm_version(key.algorithm_version)?),
        SqlValue::Integer(validate_permission_epoch(key.permission_epoch)?),
    ])
}

fn validate_scope_hash(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.len() != 64
        || !cleaned
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(IwError::validation(
            "scope_hash",
            "scope_hash must be a lowercase SHA-256 digest",
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_settings_hash(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.len() < MIN_SETTINGS_HASH_CHARS || cleaned.len() > MAX_SETTINGS_HASH_CHARS {
        return Err(IwError::validation(
            "settings_hash",
            "settings_hash has an invalid length",
        ));
    }
    if cleaned.chars().any(|character| character.is_control()) {
        return Err(IwError::validation(
            "settings_hash",
            "settings_hash must not contain control characters",
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_algorithm_version(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_ALGORITHM_VERSION_CHARS {
        return Err(IwError::validation(
            "algorithm_version",
            "algorithm_version must be 1-64 characters",
        ));
    }
    if !cleaned
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "_.:-".contains(character))
    {
        return Err(IwError::validation(
            "algorithm_version",
            "algorithm_version must be a stable identifier",
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_permission_epoch(value: i64) -> Result<i64> {
    if value < 0 {
        return Err(IwError::validation(
            "permission_epoch",
            "permission_epoch must be non-negative",
        ));
    }
    Ok(value)
}

fn validate_time_zone(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation("time_zone", "time_zone must be text"));
    }
    Ok(cleaned.to_owned())
}

fn validate_stable_code(value: &str) -> Result<String> {
    let cleaned = value.trim();
    let mut characters = cleaned.chars();
    let valid_start = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic());
    let valid_rest =
        characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
    if !valid_start || !valid_rest || cleaned.chars().count() > MAX_REASON_CODE_CHARS {
        return Err(IwError::validation(
            "reason_code",
            "reason_code must be a stable identifier",
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_limit(limit: u32, maximum: u32) -> Result<u32> {
    if limit == 0 || limit > maximum {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {maximum}"),
        ));
    }
    Ok(limit)
}

fn encode_payload(payload: &Map<String, Value>) -> Result<String> {
    let encoded = canonical_json(&Value::Object(payload.clone()))?;
    if encoded.len() > MAX_SNAPSHOT_PAYLOAD_BYTES {
        return Err(IwError::validation(
            "payload",
            format!("payload is larger than the {MAX_SNAPSHOT_PAYLOAD_BYTES}-byte limit"),
        ));
    }
    Ok(encoded)
}

/// Encode one coverage block, normalising reason order and field types.
///
/// # Errors
///
/// `validation_error` for an unknown state, a negative unknown/reason count or
/// a malformed reason code.
pub fn coverage_json(coverage: Option<&CoverageDto>) -> Result<String> {
    canonical_json(&coverage_value(coverage.unwrap_or(&CoverageDto::full()))?)
}

fn coverage_value(coverage: &CoverageDto) -> Result<Value> {
    let state = match coverage.state.as_str() {
        "full" => "full",
        "partial" => "partial",
        _ => {
            return Err(IwError::validation(
                "coverage.state",
                "coverage.state must be full or partial",
            ))
        }
    };
    if coverage.unknown_count < 0 {
        return Err(IwError::validation(
            "coverage.unknown_count",
            "coverage.unknown_count must be non-negative",
        ));
    }
    let mut reasons: Vec<(String, i64)> = Vec::with_capacity(coverage.reasons.len());
    for reason in &coverage.reasons {
        let code = validate_stable_code(&reason.code)?;
        if reason.count < 0 {
            return Err(IwError::validation(
                "coverage.reasons",
                "coverage reason count must be non-negative",
            ));
        }
        reasons.push((code, reason.count));
    }
    reasons.sort();
    let reasons: Vec<Value> = reasons
        .into_iter()
        .map(|(code, count)| json!({"code": code, "count": count}))
        .collect();
    Ok(json!({
        "state": state,
        "unknown_count": coverage.unknown_count,
        "stale": coverage.stale,
        "reasons": reasons,
    }))
}

fn stale_coverage(previous: &str, reason_code: &str) -> Result<String> {
    let previous = decode_json(previous);
    let unknown = previous
        .get("unknown_count")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)
        .unwrap_or(0);
    let mut reasons: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    if let Some(items) = previous.get("reasons").and_then(Value::as_array) {
        for item in items {
            let Some(code) = item.get("code").and_then(Value::as_str) else {
                continue;
            };
            if validate_stable_code(code).is_err() {
                continue;
            }
            let count = item
                .get("count")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0)
                .unwrap_or(1);
            let entry = reasons.entry(code.to_owned()).or_insert(0);
            *entry = (*entry).max(count);
        }
    }
    reasons.entry(reason_code.to_owned()).or_insert(1);
    let reasons: Vec<Value> = reasons
        .into_iter()
        .map(|(code, count)| json!({"code": code, "count": count}))
        .collect();
    canonical_json(&json!({
        "state": "partial",
        "unknown_count": unknown,
        "stale": true,
        "reasons": reasons,
    }))
}

fn merge_coverage(blocks: &[&CoverageDto]) -> CoverageDto {
    let mut unknown_count = 0_i64;
    let mut partial = false;
    let mut stale = false;
    let mut reasons: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for block in blocks {
        unknown_count += block.unknown_count.max(0);
        partial = partial || block.state == "partial";
        stale = stale || block.stale;
        for reason in &block.reasons {
            if validate_stable_code(&reason.code).is_err() {
                let entry = reasons.entry("invalid_coverage".to_owned()).or_insert(0);
                *entry = (*entry).max(1);
                partial = true;
                continue;
            }
            let entry = reasons.entry(reason.code.trim().to_owned()).or_insert(0);
            *entry += reason.count.max(0);
        }
    }
    CoverageDto {
        state: if partial { "partial" } else { "full" }.to_owned(),
        unknown_count,
        stale,
        reasons: reasons
            .into_iter()
            .map(|(code, count)| CoverageReasonDto { code, count })
            .collect(),
    }
}

fn period_bounds(
    now: DateTime<Utc>,
    granularity: MemoryGranularity,
    zone: &MemoryTimeZone,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    let today = local_day(now, zone);
    let (start, end) = match granularity {
        MemoryGranularity::Day => (
            today,
            today
                .checked_add_signed(TimeDelta::days(1))
                .ok_or_else(|| IwError::internal("local date is out of range"))?,
        ),
        MemoryGranularity::Month => {
            let (next_year, next_month) = if today.month() == 12 {
                (today.year() + 1, 1)
            } else {
                (today.year(), today.month() + 1)
            };
            (
                chrono::NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
                    .ok_or_else(|| IwError::internal("local date is out of range"))?,
                chrono::NaiveDate::from_ymd_opt(next_year, next_month, 1)
                    .ok_or_else(|| IwError::internal("local date is out of range"))?,
            )
        }
    };
    let start = local_to_utc(
        start
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| IwError::internal("local date is out of range"))?,
        zone,
    )?;
    let end = local_to_utc(
        end.and_hms_opt(0, 0, 0)
            .ok_or_else(|| IwError::internal("local date is out of range"))?,
        zone,
    )?;
    Ok((start, end))
}

fn subtract_months(
    now: DateTime<Utc>,
    months: u32,
    zone: &MemoryTimeZone,
) -> Result<DateTime<Utc>> {
    let today = local_day(now, zone);
    let index = i64::from(today.year()) * 12 + i64::from(today.month()) - 1 - i64::from(months);
    let index = index.max(12);
    let year = i32::try_from(index / 12)
        .map_err(|_| IwError::internal("retention month is out of range"))?;
    let month = u32::try_from(index % 12 + 1)
        .map_err(|_| IwError::internal("retention month is out of range"))?;
    let first_day = chrono::NaiveDate::from_ymd_opt(year, month, 1)
        .ok_or_else(|| IwError::internal("retention month is out of range"))?;
    local_to_utc(
        first_day
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| IwError::internal("retention month is out of range"))?,
        zone,
    )
}

fn decode_json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| json!({}))
}

fn format_micros(value: i64) -> Result<String> {
    ts_from_micros(value)
        .map(format_utc_micros)
        .map_err(|_| IwError::internal("stored memory snapshot timestamp is invalid"))
}
