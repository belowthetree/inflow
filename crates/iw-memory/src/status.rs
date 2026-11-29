//! Cross-module persistent-memory status for diagnostics and the dashboard.
//!
//! `memory_status` is the one read path that intentionally looks at *all* memory
//! state at once: settings and version identifiers, the behaviour-collection
//! gates, the durable outbox and per-projection checkpoints, snapshot freshness,
//! memory background jobs, physical-integrity observations, row counts and the
//! algorithm versions currently in force. It never returns content, raw
//! queries, absolute paths, suppression signatures or secrets -- only stable
//! codes, small integers and aggregate counts.
//!
//! The section deliberately degrades instead of failing:
//!
//! * a database without the `jobs` table reports `jobs: {}` rather than raising;
//! * a `jobs` table with a different column set is read through the columns that
//!   actually exist (missing fields are `null`, never invented);
//! * `coverage` becomes `partial` with stable reason codes when a projection
//!   lags behind the outbox, when a snapshot is stale/failed, or when a memory
//!   job failed -- because then the aggregates cannot be claimed complete.
//!
//! It never derives a "task success rate" from the job counters: job states are
//! diagnostic signals, not a measure of memory completeness.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row};
use serde::Serialize;
use serde_json::Value;

use iw_domain::{IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros};

use crate::composition::{CoverageDto, CoverageReasonDto};
use crate::contracts::{
    COMPLETENESS_ALGORITHM_VERSION, COMPOSITION_ALGORITHM_VERSION, CONTEXT_ALGORITHM_VERSION,
    DEMAND_ALGORITHM_VERSION, ENTRY_ALGORITHM_VERSION, EVENT_ALGORITHM_VERSION,
    SNAPSHOT_ALGORITHM_VERSION, SUPPRESSION_ALGORITHM_VERSION,
};
use crate::entries::permission_epoch;
use crate::events::observation_started_at;
use crate::outbox::{MemoryOutbox, MEMORY_PROJECTIONS};
use crate::settings::{memory_settings_payload, MemorySettings};
use crate::snapshots::{memory_row_counts, SnapshotDto, SnapshotService};
use crate::timezones::format_utc_micros;

/// Snapshot rows included in the `snapshots.latest` section.
pub const STATUS_SNAPSHOT_LIMIT: u32 = 3;
/// Job types counted in the `jobs` section.
pub const MEMORY_JOB_PREFIX: &str = "memory_";
/// Fixed per-status counters reported for every memory job type.
pub const JOB_STATUSES: [&str; 6] = [
    "queued",
    "running",
    "retry_wait",
    "failed",
    "succeeded",
    "cancelled",
];

const JOB_LATEST_COLUMNS: [&str; 9] = [
    "id",
    "status",
    "progress",
    "error_code",
    "error_message",
    "attempts",
    "max_attempts",
    "updated_at",
    "created_at",
];

/// Behaviour-collection gates and observation start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CollectionStatusDto {
    pub enabled: bool,
    pub store_query_text: bool,
    pub observation_started_at: Option<String>,
    pub backfill_status: String,
}

/// Durable outbox counters and checkpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutboxStatusDto {
    pub head_sequence: i64,
    pub counts: BTreeMap<String, i64>,
    pub checkpoints: BTreeMap<String, i64>,
}

/// One projection's persisted checkpoint and current lag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProjectionStatusDto {
    pub checkpoint: i64,
    pub lag: i64,
}

/// Snapshot freshness and the most recent rows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapshotStatusDto {
    pub latest: Vec<SnapshotDto>,
    pub ready_count: i64,
    pub stale_count: i64,
    pub failed_count: i64,
    pub building_count: i64,
}

/// Latest memory job row (missing columns are `null`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct JobLatestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// One memory job type's status counters plus its newest row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct JobBucketDto {
    pub queued: i64,
    pub running: i64,
    pub retry_wait: i64,
    pub failed: i64,
    pub succeeded: i64,
    pub cancelled: i64,
    pub total: i64,
    pub latest: Option<JobLatestDto>,
}

/// Recorded physical-integrity observations summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct IntegrityStatusDto {
    pub items_checked: i64,
    pub items_stale: i64,
    pub max_age_days: u32,
}

/// Redacted audit summary: counts and the newest operation only.
///
/// The persisted `details_json`, entry titles, queries and paths are never
/// copied into this section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditStatusDto {
    pub total: i64,
    pub last_at: Option<String>,
    pub last_operation: Option<String>,
    pub last_outcome: Option<String>,
}

/// Complete `memory_status` payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryStatusDto {
    pub schema_version: i32,
    pub settings: Value,
    pub collection: CollectionStatusDto,
    pub permission_epoch: i64,
    pub outbox: OutboxStatusDto,
    pub projections: BTreeMap<String, ProjectionStatusDto>,
    pub snapshots: SnapshotStatusDto,
    pub jobs: BTreeMap<String, JobBucketDto>,
    pub integrity: IntegrityStatusDto,
    pub audit: AuditStatusDto,
    pub counts: BTreeMap<String, i64>,
    pub algorithm_versions: BTreeMap<String, String>,
    pub coverage: CoverageDto,
}

/// Assemble the `memory_status` payload from one read connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryStatusService;

impl MemoryStatusService {
    /// A stateless service; construct once per call site.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Return every diagnostic section in one payload.
    ///
    /// # Errors
    ///
    /// `validation_error` for invalid settings; `storage_error` when a memory
    /// table (other than the tolerated `jobs` table) cannot be read.
    pub fn status(
        &self,
        conn: &Connection,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<MemoryStatusDto> {
        settings.validate()?;
        let now = crate::timezones::truncate_micros(now);
        let outbox_stats = MemoryOutbox.stats(conn)?;
        let mut projections = BTreeMap::new();
        for projection in MEMORY_PROJECTIONS {
            projections.insert(
                projection.to_owned(),
                ProjectionStatusDto {
                    checkpoint: MemoryOutbox.checkpoint(conn, projection)?,
                    lag: MemoryOutbox.lag(conn, projection)?,
                },
            );
        }
        let snapshot_counts = snapshot_counts(conn)?;
        let latest = SnapshotService.latest(conn, None, STATUS_SNAPSHOT_LIMIT)?;
        let jobs = memory_jobs(conn)?;
        let integrity = integrity_counts(conn, settings, now)?;
        let audit = audit_summary(conn)?;
        let raw_counts = memory_row_counts(conn)?;
        let mut counts = BTreeMap::new();
        for (key, value) in raw_counts {
            counts.insert(key, value.as_i64().unwrap_or_default());
        }
        let coverage = coverage_block(&projections, &snapshot_counts, &jobs);
        Ok(MemoryStatusDto {
            schema_version: schema_version(conn)?,
            settings: memory_settings_payload(settings),
            collection: CollectionStatusDto {
                enabled: settings.demand_collection_enabled,
                store_query_text: settings.store_query_text,
                observation_started_at: observation_started_at(conn)?.map(format_utc_micros),
                backfill_status: "none".to_owned(),
            },
            permission_epoch: permission_epoch(conn)?,
            outbox: OutboxStatusDto {
                head_sequence: outbox_stats.head_sequence,
                counts: outbox_stats.counts,
                checkpoints: outbox_stats.checkpoints,
            },
            projections,
            snapshots: SnapshotStatusDto {
                latest,
                ready_count: *snapshot_counts.get("ready").unwrap_or(&0),
                stale_count: *snapshot_counts.get("stale").unwrap_or(&0),
                failed_count: *snapshot_counts.get("failed").unwrap_or(&0),
                building_count: *snapshot_counts.get("building").unwrap_or(&0),
            },
            jobs,
            integrity,
            audit,
            counts,
            algorithm_versions: algorithm_versions(),
            coverage,
        })
    }
}

fn schema_version(conn: &Connection) -> Result<i32> {
    conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map(|value| i32::try_from(value).unwrap_or_default())
        .map_err(|error| storage_error("failed to read the schema version", &error))
}

fn snapshot_counts(conn: &Connection) -> Result<BTreeMap<String, i64>> {
    let mut statement = conn
        .prepare("SELECT state, COUNT(*) FROM memory_snapshots GROUP BY state")
        .map_err(|error| storage_error("failed to read memory snapshot counts", &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| storage_error("failed to read memory snapshot counts", &error))?;
    let mut counts = BTreeMap::new();
    for row in rows {
        let (state, total) =
            row.map_err(|error| storage_error("failed to decode memory snapshot counts", &error))?;
        counts.insert(state, total);
    }
    Ok(counts)
}

fn integrity_counts(
    conn: &Connection,
    settings: &MemorySettings,
    now: DateTime<Utc>,
) -> Result<IntegrityStatusDto> {
    let days = i64::from(settings.integrity_check_max_age_days);
    let cutoff = now
        .checked_sub_signed(TimeDelta::days(days))
        .map(ts_to_micros)
        .unwrap_or(i64::MIN);
    let row = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN result <> 'ok' OR checked_at < ?1 \
             THEN 1 ELSE 0 END), 0) FROM (\
               SELECT item_id, result, checked_at, ROW_NUMBER() OVER (\
                 PARTITION BY item_id ORDER BY checked_at DESC, created_at DESC, id DESC\
               ) AS position FROM memory_integrity_checks\
             ) WHERE position = 1",
            [cutoff],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| storage_error("failed to read integrity observations", &error))?;
    Ok(IntegrityStatusDto {
        items_checked: row.0,
        items_stale: row.1,
        max_age_days: settings.integrity_check_max_age_days,
    })
}

fn audit_summary(conn: &Connection) -> Result<AuditStatusDto> {
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_audit", [], |row| row.get(0))
        .map_err(|error| storage_error("failed to count memory audit rows", &error))?;
    let latest = conn
        .query_row(
            "SELECT operation, outcome, created_at FROM memory_audit \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| storage_error("failed to read the newest memory audit row", &error))?;
    let (last_at, last_operation, last_outcome) = match latest {
        Some((operation, outcome, created_at)) => (
            ts_from_micros(created_at).ok().map(format_utc_micros),
            Some(operation),
            Some(outcome),
        ),
        None => (None, None, None),
    };
    Ok(AuditStatusDto {
        total,
        last_at,
        last_operation,
        last_outcome,
    })
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let present: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(storage_error("failed to inspect the jobs table", &other)),
        })?;
    Ok(present.is_some())
}

fn job_columns(conn: &Connection) -> Result<Vec<String>> {
    let mut statement = conn
        .prepare("PRAGMA table_info(jobs)")
        .map_err(|error| storage_error("failed to inspect the jobs table", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|error| storage_error("failed to inspect the jobs table", &error))?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row.map_err(|error| storage_error("failed to decode jobs columns", &error))?);
    }
    Ok(columns)
}

fn memory_jobs(conn: &Connection) -> Result<BTreeMap<String, JobBucketDto>> {
    if !table_exists(conn, "jobs")? {
        return Ok(BTreeMap::new());
    }
    let columns = job_columns(conn)?;
    if !columns.iter().any(|column| column == "type")
        || !columns.iter().any(|column| column == "status")
    {
        return Ok(BTreeMap::new());
    }
    let prefix_length = i64::try_from(MEMORY_JOB_PREFIX.chars().count()).unwrap_or_default();
    let mut statement = conn
        .prepare(
            "SELECT type, status, COUNT(*) FROM jobs \
             WHERE substr(type, 1, ?1) = ?2 GROUP BY type, status",
        )
        .map_err(|error| storage_error("failed to read memory jobs", &error))?;
    let rows = statement
        .query_map(rusqlite::params![prefix_length, MEMORY_JOB_PREFIX], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| storage_error("failed to read memory jobs", &error))?;
    let mut buckets: BTreeMap<String, JobBucketDto> = BTreeMap::new();
    for row in rows {
        let (job_type, status, total) =
            row.map_err(|error| storage_error("failed to decode memory jobs", &error))?;
        let bucket = buckets.entry(job_type).or_default();
        bucket.total += total;
        match status.as_str() {
            "queued" => bucket.queued += total,
            "running" => bucket.running += total,
            "retry_wait" => bucket.retry_wait += total,
            "failed" => bucket.failed += total,
            "succeeded" => bucket.succeeded += total,
            "cancelled" => bucket.cancelled += total,
            _ => {}
        }
    }
    let order = if columns.iter().any(|column| column == "updated_at") {
        "updated_at DESC, rowid DESC"
    } else {
        "rowid DESC"
    };
    let available: Vec<&str> = JOB_LATEST_COLUMNS
        .iter()
        .copied()
        .filter(|column| columns.iter().any(|present| present == column))
        .collect();
    if available.is_empty() {
        return Ok(buckets);
    }
    let selection = available.join(", ");
    for (job_type, bucket) in buckets.iter_mut() {
        let sql = format!("SELECT {selection} FROM jobs WHERE type = ?1 ORDER BY {order} LIMIT 1");
        let mut statement = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare the latest memory job", &error))?;
        let mut rows = statement
            .query([job_type.as_str()])
            .map_err(|error| storage_error("failed to read the latest memory job", &error))?;
        let Some(row) = rows
            .next()
            .map_err(|error| storage_error("failed to read the latest memory job", &error))?
        else {
            continue;
        };
        let mut latest = JobLatestDto::default();
        for (index, column) in available.iter().enumerate() {
            match *column {
                "id" => latest.job_id = optional_string(row, index)?,
                "status" => latest.status = optional_string(row, index)?,
                "progress" => latest.progress = optional_integer(row, index)?,
                "error_code" => latest.error_code = optional_string(row, index)?,
                "error_message" => latest.error_message = optional_string(row, index)?,
                "attempts" => latest.attempts = optional_integer(row, index)?,
                "max_attempts" => latest.max_attempts = optional_integer(row, index)?,
                "updated_at" => latest.updated_at = optional_timestamp(row, index)?,
                "created_at" => latest.created_at = optional_timestamp(row, index)?,
                _ => {}
            }
        }
        bucket.latest = Some(latest);
    }
    Ok(buckets)
}

fn optional_string(row: &Row<'_>, index: usize) -> Result<Option<String>> {
    match row
        .get_ref(index)
        .map_err(|error| storage_error("failed to read a memory job column", &error))?
    {
        ValueRef::Null => Ok(None),
        ValueRef::Text(text) => Ok(Some(String::from_utf8_lossy(text).into_owned())),
        ValueRef::Integer(value) => Ok(Some(value.to_string())),
        ValueRef::Real(value) => Ok(Some(value.to_string())),
        ValueRef::Blob(_) => Ok(None),
    }
}

fn optional_integer(row: &Row<'_>, index: usize) -> Result<Option<i64>> {
    match row
        .get_ref(index)
        .map_err(|error| storage_error("failed to read a memory job column", &error))?
    {
        ValueRef::Integer(value) => Ok(Some(value)),
        ValueRef::Text(text) => Ok(std::str::from_utf8(text)
            .ok()
            .and_then(|text| text.parse::<i64>().ok())),
        _ => Ok(None),
    }
}

fn optional_timestamp(row: &Row<'_>, index: usize) -> Result<Option<String>> {
    match row
        .get_ref(index)
        .map_err(|error| storage_error("failed to read a memory job column", &error))?
    {
        ValueRef::Integer(value) => ts_from_micros(value)
            .map(|instant| Some(format_utc_micros(instant)))
            .map_err(|_| IwError::internal("stored job timestamp is invalid")),
        ValueRef::Text(text) => Ok(Some(String::from_utf8_lossy(text).into_owned())),
        _ => Ok(None),
    }
}

fn algorithm_versions() -> BTreeMap<String, String> {
    let mut versions = BTreeMap::new();
    for (key, value) in [
        ("event", EVENT_ALGORITHM_VERSION),
        ("demand", DEMAND_ALGORITHM_VERSION),
        ("composition", COMPOSITION_ALGORITHM_VERSION),
        ("completeness", COMPLETENESS_ALGORITHM_VERSION),
        ("snapshot", SNAPSHOT_ALGORITHM_VERSION),
        ("entry", ENTRY_ALGORITHM_VERSION),
        ("suppression", SUPPRESSION_ALGORITHM_VERSION),
        ("context", CONTEXT_ALGORITHM_VERSION),
    ] {
        versions.insert(key.to_owned(), value.to_owned());
    }
    versions
}

fn coverage_block(
    projections: &BTreeMap<String, ProjectionStatusDto>,
    snapshot_counts: &BTreeMap<String, i64>,
    jobs: &BTreeMap<String, JobBucketDto>,
) -> CoverageDto {
    let mut reasons = Vec::new();
    let lagging = i64::try_from(projections.values().filter(|entry| entry.lag > 0).count())
        .unwrap_or_default();
    if lagging > 0 {
        reasons.push(CoverageReasonDto {
            code: "projection_lag".to_owned(),
            count: lagging,
        });
    }
    let stale = *snapshot_counts.get("stale").unwrap_or(&0);
    if stale > 0 {
        reasons.push(CoverageReasonDto {
            code: "stale_snapshot".to_owned(),
            count: stale,
        });
    }
    let failed = *snapshot_counts.get("failed").unwrap_or(&0);
    if failed > 0 {
        reasons.push(CoverageReasonDto {
            code: "failed_snapshot".to_owned(),
            count: failed,
        });
    }
    let failed_jobs: i64 = jobs.values().map(|bucket| bucket.failed).sum();
    if failed_jobs > 0 {
        reasons.push(CoverageReasonDto {
            code: "job_failed".to_owned(),
            count: failed_jobs,
        });
    }
    let partial = !reasons.is_empty();
    CoverageDto {
        state: if partial { "partial" } else { "full" }.to_owned(),
        unknown_count: 0,
        stale: partial,
        reasons,
    }
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
