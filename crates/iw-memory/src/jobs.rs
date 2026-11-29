//! Real memory maintenance job handlers (`memory_bootstrap`, `memory_rebuild`,
//! `memory_verify`, `memory_cleanup`).
//!
//! The handlers are injected by `iw-core` next to the parse/embed handlers; this
//! crate never depends on `iw-core` and the jobs crate never depends on memory.
//! A handler only ever reads its job's type/status and the persisted memory
//! settings -- it accepts no path, payload or revision from the job row and
//! fabricates no item UUID.
//!
//! ## Bounded, idempotent, recoverable
//!
//! * `bootstrap` appends one audit/outbox marker, replays the retained behaviour
//!   events into the demand projection (the authoritative tables are the other
//!   input), and builds one day overview snapshot.
//! * `rebuild` appends the same marker, refreshes a bounded batch of existing
//!   demand projections and builds one day overview snapshot.
//! * both are idempotent: re-running a pass only refreshes projections and
//!   publishes one new `ready` snapshot per key; a previous good payload is never
//!   overwritten (a failed build demotes it to `stale` + `partial`).
//! * work is split into short transactions and is **not** advertised as a
//!   resumable/sharded long task. If the job was cancelled or lost its lease
//!   before a derived write, the write is skipped instead of overwriting the
//!   worker's cancellation.
//!
//! ## Verify provably only checks existence
//!
//! `verify` records `ok`/`missing` for managed objects (`ObjectStore::exists`) and
//! reference paths (`Path::exists`, absolute paths only). It never hashes bytes,
//! never deletes data, and reports `hash_verified=false`; items with a fresh
//! recorded check are skipped, never re-probed. Stable result codes are the only
//! output -- absolute paths never reach the job row or an audit detail.
//!
//! ## Cleanup never touches authoritative data
//!
//! `cleanup` applies the configured retention to behaviour events, snapshots,
//! expired confirmation tokens, expired query cursors and consumed outbox rows.
//! It never deletes items/sources/assets/documents/chunks/jobs/agent history and
//! never removes a suppression.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::params;
use serde::Serialize;
use serde_json::{json, Map};

use iw_domain::enums::{JobStatus, JobType, SecurityLevel, StorageMode};
use iw_domain::ids::JobId;
use iw_domain::{ErrorCode, IwError, Result};
use iw_jobs::models::Job;
use iw_jobs::queue::JobQueue;
use iw_jobs::repository;
use iw_jobs::worker::{JobFailure, JobHandler, JobResult};
use iw_storage::db::{ts_to_micros, Db};
use iw_storage::objects::ObjectStore;

use crate::completeness::{CompletenessQuery, CompletenessService};
use crate::composition::{CompositionOverviewQuery, CompositionService};
use crate::confirmations::ConfirmationService;
use crate::contracts::{MemoryAudience, MemoryGranularity};
use crate::demands::{DemandListQuery, DemandProjector};
use crate::entries::{record_audit, AuditRecord, MemoryAuditOutcome};
use crate::events::MemoryEventService;
use crate::integrity::record_check;
use crate::outbox::{MemoryOutbox, OutboxAppend, MEMORY_PROJECTIONS};
use crate::settings::load_memory_settings;
use crate::snapshots::{overview_scope, OverviewAggregates, OverviewBuild, SnapshotService};
use crate::timezones::resolve_time_zone;

/// Largest number of items one `memory_verify` pass may inspect.
pub const MAX_VERIFY_ITEMS: u32 = 100;
/// Largest number of demand projections one `memory_rebuild` pass refreshes.
pub const MAX_DEMAND_REFRESH: u32 = 500;
/// Fixed audit actor for every background maintenance write.
pub const MAINTENANCE_ACTOR: &str = "system";
/// The verify handler never claims bytes were hashed.
pub const VERIFY_HASH_SUPPORTED: bool = false;

/// Clock injected for deterministic tests; production uses [`utc_now`].
pub type MemoryJobClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

fn default_clock() -> MemoryJobClock {
    Arc::new(iw_domain::validate::utc_now)
}

/// The two projection-rebuilding maintenance modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MaintenanceMode {
    /// First full bootstrap: replay the retained events into the projection.
    Bootstrap,
    /// Bounded refresh of the existing projection.
    Rebuild,
}

impl MaintenanceMode {
    /// Wire value used in the audit/outbox payload.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::Rebuild => "rebuild",
        }
    }

    fn audit_operation(self) -> &'static str {
        self.as_str()
    }
}

/// Result of one bootstrap/rebuild pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaintenanceReport {
    pub mode: MaintenanceMode,
    pub cancelled: bool,
    pub demands_refreshed: usize,
    pub demands_failed: usize,
    pub snapshot_id: Option<String>,
}

/// Result of one `memory_verify` pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    pub checked_items: usize,
    pub items_with_findings: usize,
    pub skipped_secret: usize,
    pub hash_verified: bool,
    pub cancelled: bool,
}

/// Result of one `memory_cleanup` pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct CleanupReport {
    pub deleted_events: usize,
    pub deleted_snapshots: usize,
    pub deleted_cursors: usize,
    pub pruned_confirmations: usize,
    pub pruned_outbox: usize,
    pub cancelled: bool,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `memory_bootstrap` handler.
pub struct MemoryBootstrapHandler {
    db: Arc<Db>,
    data_dir: PathBuf,
    clock: MemoryJobClock,
}

impl MemoryBootstrapHandler {
    /// Build the handler over the shared database and application data directory.
    #[must_use]
    pub fn new(db: Arc<Db>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            db,
            data_dir: data_dir.into(),
            clock: default_clock(),
        }
    }

    /// Replace the clock (tests use a fixed instant).
    #[must_use]
    pub fn with_clock(mut self, clock: MemoryJobClock) -> Self {
        self.clock = clock;
        self
    }
}

impl JobHandler for MemoryBootstrapHandler {
    fn job_type(&self) -> JobType {
        JobType::MemoryBootstrap
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        execute_maintenance(self, job, MaintenanceMode::Bootstrap, queue)
    }
}

/// `memory_rebuild` handler.
pub struct MemoryRebuildHandler {
    db: Arc<Db>,
    data_dir: PathBuf,
    clock: MemoryJobClock,
}

impl MemoryRebuildHandler {
    /// Build the handler over the shared database and application data directory.
    #[must_use]
    pub fn new(db: Arc<Db>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            db,
            data_dir: data_dir.into(),
            clock: default_clock(),
        }
    }

    /// Replace the clock (tests use a fixed instant).
    #[must_use]
    pub fn with_clock(mut self, clock: MemoryJobClock) -> Self {
        self.clock = clock;
        self
    }
}

impl JobHandler for MemoryRebuildHandler {
    fn job_type(&self) -> JobType {
        JobType::MemoryRebuild
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        execute_maintenance(self, job, MaintenanceMode::Rebuild, queue)
    }
}

trait MaintenanceHandler {
    fn db(&self) -> &Db;
    fn data_dir(&self) -> &Path;
    fn now(&self) -> DateTime<Utc>;
}

impl MaintenanceHandler for MemoryBootstrapHandler {
    fn db(&self) -> &Db {
        &self.db
    }
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }
}

impl MaintenanceHandler for MemoryRebuildHandler {
    fn db(&self) -> &Db {
        &self.db
    }
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }
}

fn execute_maintenance<H: MaintenanceHandler>(
    handler: &H,
    job: &Job,
    mode: MaintenanceMode,
    queue: &JobQueue,
) -> JobResult {
    if job.job_type() != job_type_for(mode) {
        return Err(JobFailure::fatal(
            IwError::unsupported_operation(format!(
                "the {} handler cannot execute a '{}' job",
                mode.as_str(),
                job.job_type().as_str()
            ))
            .with_detail("job_type", job.job_type().as_str()),
        ));
    }
    run_maintenance(
        handler.db(),
        handler.data_dir(),
        mode,
        handler.now(),
        Some(job.id()),
        Some(queue),
    )
    .map(|_| ())
    .map_err(classify_maintenance_failure)
}

fn job_type_for(mode: MaintenanceMode) -> JobType {
    match mode {
        MaintenanceMode::Bootstrap => JobType::MemoryBootstrap,
        MaintenanceMode::Rebuild => JobType::MemoryRebuild,
    }
}

/// `memory_verify` handler.
pub struct MemoryVerifyHandler {
    db: Arc<Db>,
    objects: Option<ObjectStore>,
    clock: MemoryJobClock,
}

impl MemoryVerifyHandler {
    /// Build the handler; `objects` is `None` when the core has no object store
    /// bound, in which case verify fails closed with `memory_disabled`.
    #[must_use]
    pub fn new(db: Arc<Db>, objects: Option<ObjectStore>) -> Self {
        Self {
            db,
            objects,
            clock: default_clock(),
        }
    }

    /// Replace the clock (tests use a fixed instant).
    #[must_use]
    pub fn with_clock(mut self, clock: MemoryJobClock) -> Self {
        self.clock = clock;
        self
    }
}

impl JobHandler for MemoryVerifyHandler {
    fn job_type(&self) -> JobType {
        JobType::MemoryVerify
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::MemoryVerify {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the verify handler cannot execute a '{}' job",
                    job.job_type().as_str()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        verify_items(
            &self.db,
            self.objects.as_ref(),
            (self.clock)(),
            MAX_VERIFY_ITEMS,
            Some(job.id()),
        )
        .map(|_| ())
        .map_err(classify_maintenance_failure)
    }
}

/// `memory_cleanup` handler.
pub struct MemoryCleanupHandler {
    db: Arc<Db>,
    clock: MemoryJobClock,
}

impl MemoryCleanupHandler {
    /// Build the handler over the shared database.
    #[must_use]
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            clock: default_clock(),
        }
    }

    /// Replace the clock (tests use a fixed instant).
    #[must_use]
    pub fn with_clock(mut self, clock: MemoryJobClock) -> Self {
        self.clock = clock;
        self
    }
}

impl JobHandler for MemoryCleanupHandler {
    fn job_type(&self) -> JobType {
        JobType::MemoryCleanup
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::MemoryCleanup {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the cleanup handler cannot execute a '{}' job",
                    job.job_type().as_str()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        cleanup_memory(&self.db, (self.clock)(), Some(job.id()))
            .map(|_| ())
            .map_err(classify_maintenance_failure)
    }
}

// ---------------------------------------------------------------------------
// Projection replay / refresh + snapshot publication
// ---------------------------------------------------------------------------

/// Execute one bootstrap/rebuild pass without a job guard.
///
/// # Errors
///
/// `validation_error` for invalid persisted settings; `storage_error` when a
/// short transaction fails. A snapshot-build failure is re-raised after the
/// fresh row is marked `failed`.
pub fn run_maintenance(
    db: &Db,
    data_dir: &Path,
    mode: MaintenanceMode,
    now: DateTime<Utc>,
    job_id: Option<JobId>,
    queue: Option<&JobQueue>,
) -> Result<MaintenanceReport> {
    let now = crate::timezones::truncate_micros(now);
    let settings = db.read(load_memory_settings)?;
    settings.validate()?;
    if !db.read(|conn| job_is_running(conn, job_id))? {
        return Ok(cancelled_maintenance(mode));
    }

    let marked = db.write(|tx| {
        if !job_is_running(tx, job_id)? {
            return Ok(false);
        }
        MemoryOutbox.ensure_checkpoints(tx, now)?;
        let mut details = Map::new();
        details.insert("operation".to_owned(), json!(mode.as_str()));
        record_audit(
            tx,
            AuditRecord {
                operation: mode.audit_operation(),
                actor: MAINTENANCE_ACTOR,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_scope"),
                target_id: Some("global"),
                details: &details,
                now,
            },
        )?;
        let head: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
                [],
                |row| row.get(0),
            )
            .map_err(|error| storage_error("failed to read the outbox head", &error))?;
        let mut payload = Map::new();
        payload.insert("mode".to_owned(), json!(mode.as_str()));
        let mut watermark = Map::new();
        watermark.insert("outbox_sequence".to_owned(), json!(head));
        MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "memory_scope",
                aggregate_id: "global",
                operation: "rebuild",
                payload: Some(&payload),
                watermark: Some(&watermark),
            },
            now,
        )?;
        Ok(true)
    })?;
    if !marked {
        return Ok(cancelled_maintenance(mode));
    }
    report_progress(queue, job_id, 15, now);

    let demands = db.write(|tx| {
        if !job_is_running(tx, job_id)? {
            return Ok(None);
        }
        let settings = load_memory_settings(tx)?;
        settings.validate()?;
        let projector = DemandProjector::new(data_dir);
        let report = match mode {
            MaintenanceMode::Bootstrap => projector.rebuild(tx, &settings, now)?,
            MaintenanceMode::Rebuild => {
                projector.refresh_all(tx, &settings, now, MAX_DEMAND_REFRESH)?
            }
        };
        Ok(Some((report.refreshed, report.failed)))
    })?;
    let Some((refreshed, failed)) = demands else {
        return Ok(cancelled_maintenance(mode));
    };
    report_progress(queue, job_id, 55, now);

    let snapshot = db.write(|tx| {
        if !job_is_running(tx, job_id)? {
            return Ok(None);
        }
        let settings = load_memory_settings(tx)?;
        settings.validate()?;
        let zone = resolve_time_zone(&settings.time_zone)?;
        let audience = MemoryAudience::Local;
        let composition =
            CompositionService.overview(tx, &CompositionOverviewQuery::new(now, zone.clone()))?;
        let mut completeness_query = CompletenessQuery::new(now, zone.clone());
        completeness_query.include_items = false;
        let completeness = CompletenessService.completeness(tx, &completeness_query)?;
        let demand_query = DemandListQuery {
            windows: Vec::new(),
            limit: 10,
            status: None,
        };
        let demands =
            DemandProjector::new(data_dir).list_demands(tx, &settings, &demand_query, now)?;
        let scope = overview_scope();
        let aggregates = OverviewAggregates {
            composition: &composition,
            completeness: &completeness,
            demands: &demands,
        };
        let build = OverviewBuild {
            settings: &settings,
            audience,
            granularity: MemoryGranularity::Day,
            time_zone: &zone,
            scope: &scope,
            aggregates,
            now,
        };
        SnapshotService
            .build_overview(tx, &build)
            .map(|dto| Some(dto.snapshot_id))
    })?;
    let Some(snapshot_id) = snapshot else {
        return Ok(cancelled_maintenance(mode));
    };
    report_progress(queue, job_id, 90, now);
    Ok(MaintenanceReport {
        mode,
        cancelled: false,
        demands_refreshed: refreshed,
        demands_failed: failed,
        snapshot_id: Some(snapshot_id),
    })
}

// ---------------------------------------------------------------------------
// Verify
// ---------------------------------------------------------------------------

/// Record physical-existence observations for items without a fresh check.
///
/// Only existence is inspected: managed objects through
/// [`ObjectStore::exists`], reference sources through an absolute
/// [`Path::exists`]. Content hashing is deliberately out of scope, so the
/// result always reports `hash_verified=false`; a stale check can therefore never
/// claim the bytes were verified. Items with a recorded check newer than
/// `integrity_check_max_age_days` are skipped, not re-probed.
///
/// `job_id` is the claimed job (if any): once it is no longer `running`, no
/// further check rows are written.
///
/// # Errors
///
/// `memory_disabled` with `reason=object_store_unbound` when no object store is
/// bound; `validation_error` for an out-of-range limit; `storage_error` when a
/// short transaction fails.
pub fn verify_items(
    db: &Db,
    objects: Option<&ObjectStore>,
    now: DateTime<Utc>,
    limit: u32,
    job_id: Option<JobId>,
) -> Result<VerifyReport> {
    let Some(objects) = objects else {
        return Err(IwError::new(
            ErrorCode::MemoryDisabled,
            "memory_verify requires an object store",
        )
        .with_detail("reason", "object_store_unbound"));
    };
    if limit == 0 || limit > MAX_VERIFY_ITEMS {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_VERIFY_ITEMS}"),
        ));
    }
    let now = crate::timezones::truncate_micros(now);
    let settings = db.read(load_memory_settings)?;
    settings.validate()?;
    let cutoff = now
        .checked_sub_signed(TimeDelta::days(i64::from(
            settings.integrity_check_max_age_days,
        )))
        .map(ts_to_micros)
        .unwrap_or(i64::MIN);
    let candidates = db.read(|conn| {
        let mut statement = conn
            .prepare(
                "SELECT i.id, i.security_level FROM items i \
                 WHERE i.deleted_at IS NULL AND i.security_level IN ('normal', 'private') \
                 AND NOT EXISTS (SELECT 1 FROM memory_integrity_checks c \
                   WHERE c.item_id = i.id AND c.checked_at >= ?1) \
                 ORDER BY i.updated_at DESC, i.id DESC LIMIT ?2",
            )
            .map_err(|error| storage_error("failed to prepare the verify query", &error))?;
        let rows = statement
            .query_map(params![cutoff, i64::from(limit)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| storage_error("failed to read verify candidates", &error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| storage_error("failed to decode verify candidates", &error))?;
        Ok(rows)
    })?;

    let mut checked = 0_usize;
    let mut findings = 0_usize;
    let mut skipped = 0_usize;
    let mut cancelled = false;
    for (item_id, security_level) in candidates {
        if security_level == SecurityLevel::Secret.as_str() {
            skipped += 1;
            continue;
        }
        let (assets, sources) = db.read(|conn| read_verify_inputs(conn, &item_id))?;
        let results = verify_item(&item_id, &assets, &sources, objects);
        let wrote = db.write(|tx| {
            if !job_is_running(tx, job_id)? {
                return Ok(false);
            }
            for (target_item, asset_id, result) in &results {
                record_check(tx, target_item, asset_id.as_deref(), result, now, Some(now))?;
            }
            Ok(true)
        })?;
        if !wrote {
            cancelled = true;
            break;
        }
        checked += 1;
        if results.iter().any(|(_, _, result)| result.as_str() != "ok") {
            findings += 1;
        }
    }
    if !cancelled {
        db.write(|tx| {
            if !job_is_running(tx, job_id)? {
                return Ok(false);
            }
            let mut details = Map::new();
            details.insert("count".to_owned(), json!(checked));
            record_audit(
                tx,
                AuditRecord {
                    operation: "verify",
                    actor: MAINTENANCE_ACTOR,
                    outcome: MemoryAuditOutcome::Ok,
                    target_kind: Some("memory_scope"),
                    target_id: Some("global"),
                    details: &details,
                    now,
                },
            )?;
            Ok(true)
        })?;
    }
    Ok(VerifyReport {
        checked_items: checked,
        items_with_findings: findings,
        skipped_secret: skipped,
        hash_verified: VERIFY_HASH_SUPPORTED,
        cancelled,
    })
}

struct AssetRow {
    id: String,
    storage_mode: String,
    object_key: Option<String>,
}

struct SourceRow {
    uri_or_path: String,
    kind: String,
}

fn read_verify_inputs(
    conn: &rusqlite::Connection,
    item_id: &str,
) -> Result<(Vec<AssetRow>, Vec<SourceRow>)> {
    let mut asset_statement = conn
        .prepare(
            "SELECT id, storage_mode, object_key FROM assets \
             WHERE item_id = ?1 ORDER BY created_at, id",
        )
        .map_err(|error| storage_error("failed to prepare the asset check query", &error))?;
    let assets = asset_statement
        .query_map([item_id], |row| {
            Ok(AssetRow {
                id: row.get(0)?,
                storage_mode: row.get(1)?,
                object_key: row.get(2)?,
            })
        })
        .map_err(|error| storage_error("failed to read item assets", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode item assets", &error))?;
    let mut source_statement = conn
        .prepare(
            "SELECT uri_or_path, kind FROM sources \
             WHERE item_id = ?1 ORDER BY captured_at, id",
        )
        .map_err(|error| storage_error("failed to prepare the source check query", &error))?;
    let sources = source_statement
        .query_map([item_id], |row| {
            Ok(SourceRow {
                uri_or_path: row.get(0)?,
                kind: row.get(1)?,
            })
        })
        .map_err(|error| storage_error("failed to read item sources", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode item sources", &error))?;
    Ok((assets, sources))
}

fn verify_item(
    item_id: &str,
    assets: &[AssetRow],
    sources: &[SourceRow],
    objects: &ObjectStore,
) -> Vec<(String, Option<String>, String)> {
    let parseable: Vec<&AssetRow> = assets
        .iter()
        .filter(|asset| asset.storage_mode != StorageMode::Inline.as_str())
        .collect();
    if parseable.is_empty() {
        return vec![(item_id.to_owned(), None, "ok".to_owned())];
    }
    let mut results = Vec::with_capacity(parseable.len());
    for asset in parseable {
        let result = match asset.storage_mode.as_str() {
            "managed" => match asset.object_key.as_deref() {
                Some(key) if objects.exists(key) => "ok",
                _ => "missing",
            },
            "reference" => {
                let exists = sources
                    .iter()
                    .find(|source| source.kind == "file")
                    .is_some_and(|source| {
                        let path = Path::new(&source.uri_or_path);
                        path.is_absolute() && path.exists()
                    });
                if exists {
                    "ok"
                } else {
                    "missing"
                }
            }
            _ => "ok",
        };
        results.push((
            item_id.to_owned(),
            Some(asset.id.clone()),
            result.to_owned(),
        ));
    }
    results
}

// ---------------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------------

/// Apply retention to events, snapshots, confirmations, cursors and consumed
/// outbox rows.
///
/// Authoritative tables, suppressions and Agent history are never touched. A
/// pass that deletes events marks every fully-covered demand window `partial`,
/// because the retained counters can no longer claim full coverage.
///
/// `job_id` is the claimed job (if any): a cancelled job performs no write.
///
/// # Errors
///
/// `validation_error` for invalid persisted settings; `storage_error` when the
/// single short transaction fails.
pub fn cleanup_memory(db: &Db, now: DateTime<Utc>, job_id: Option<JobId>) -> Result<CleanupReport> {
    let now = crate::timezones::truncate_micros(now);
    db.write(|tx| {
        if !job_is_running(tx, job_id)? {
            return Ok(CleanupReport {
                cancelled: true,
                ..CleanupReport::default()
            });
        }
        let settings = load_memory_settings(tx)?;
        settings.validate()?;
        let deleted_events =
            MemoryEventService::new(data_dir_of(db)).cleanup(tx, &settings, now)?;
        let deleted_snapshots = SnapshotService.cleanup(tx, &settings, now)?;
        let pruned_confirmations = ConfirmationService.prune_expired(tx, now)?;
        let deleted_cursors = tx
            .execute(
                "DELETE FROM memory_cursors WHERE expires_at <= ?1",
                [ts_to_micros(now)],
            )
            .map_err(|error| storage_error("failed to expire memory cursors", &error))?;
        if deleted_events > 0 {
            tx.execute(
                "UPDATE memory_demands SET window_coverage = 'partial' \
                 WHERE window_coverage = 'full'",
                [],
            )
            .map_err(|error| storage_error("failed to mark demand windows partial", &error))?;
        }
        let mut lowest_checkpoint = i64::MAX;
        for projection in MEMORY_PROJECTIONS {
            lowest_checkpoint = lowest_checkpoint.min(MemoryOutbox.checkpoint(tx, projection)?);
        }
        let keep_sequence = if lowest_checkpoint == i64::MAX {
            0
        } else {
            lowest_checkpoint
        };
        let pruned_outbox = MemoryOutbox.prune_done(tx, keep_sequence)?;
        let mut details = Map::new();
        details.insert(
            "count".to_owned(),
            json!(deleted_events.saturating_add(deleted_snapshots)),
        );
        record_audit(
            tx,
            AuditRecord {
                operation: "cleanup",
                actor: MAINTENANCE_ACTOR,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_scope"),
                target_id: Some("global"),
                details: &details,
                now,
            },
        )?;
        Ok(CleanupReport {
            deleted_events,
            deleted_snapshots,
            deleted_cursors,
            pruned_confirmations,
            pruned_outbox,
            cancelled: false,
        })
    })
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn cancelled_maintenance(mode: MaintenanceMode) -> MaintenanceReport {
    MaintenanceReport {
        mode,
        cancelled: true,
        demands_refreshed: 0,
        demands_failed: 0,
        snapshot_id: None,
    }
}

fn job_is_running(conn: &rusqlite::Connection, job_id: Option<JobId>) -> Result<bool> {
    let Some(job_id) = job_id else {
        return Ok(true);
    };
    match repository::get(conn, job_id)? {
        Some(job) => Ok(job.status() == JobStatus::Running),
        None => Ok(false),
    }
}

fn report_progress(
    queue: Option<&JobQueue>,
    job_id: Option<JobId>,
    progress: u8,
    now: DateTime<Utc>,
) {
    if let (Some(queue), Some(job_id)) = (queue, job_id) {
        let _ = queue.update_progress(job_id, progress, now);
    }
}

fn data_dir_of(db: &Db) -> PathBuf {
    db.path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn classify_maintenance_failure(error: IwError) -> JobFailure {
    if matches!(
        error.code(),
        ErrorCode::StorageError
            | ErrorCode::InternalError
            | ErrorCode::FilesystemError
            | ErrorCode::ObjectStoreError
            | ErrorCode::MemoryError
    ) {
        JobFailure::transient(error)
    } else {
        JobFailure::fatal(error)
    }
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
