//! Parameterised SQL for pipeline runs, stage attempts and logs (T1/T2).
//!
//! This module owns only the pipeline domain tables; the DDL itself stays in
//! `inflow_storage::schema`, exactly like [`inflow_jobs::repository`] owns the `jobs`
//! SQL. Writes take the caller's [`Transaction`] so the runner can verify the
//! current job attempt and commit the pipeline projection in one transaction.
//! Reads take a [`Connection`].
//!
//! ## Conventions
//!
//! * every `*_at` value crosses the boundary through
//!   [`inflow_storage::db::ts_to_micros`] / [`ts_from_micros`];
//! * all values are bound parameters, never formatted into SQL;
//! * stage attempts are read `attempt ASC, ordinal ASC, id ASC` and logs
//!   `id ASC`, capped at [`MAX_PIPELINE_LOGS`];
//! * log levels are normalised to the schema's `info|warning|error` domain and
//!   event/message text is bounded, so a stage log cannot fail a commit.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, Row, Transaction};

use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use inflow_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt};
use serde_json::Value;

use crate::contracts::{
    ItemRelation, Narrative, PipelineLogDraft, PipelineLogEntry, PipelineRun, PipelineStageRun,
};

/// Upper bound on log rows returned for one job in a details read.
pub const MAX_PIPELINE_LOGS: u32 = 1000;

const RUN_COLUMNS: &str = "job_id, item_id, input_revision, status, current_stage, outcome, \
     settings_json, error_code, error_message, created_at, updated_at, started_at, finished_at";

const STAGE_COLUMNS: &str = "id, job_id, stage_id, attempt, ordinal, status, decision, \
     result_json, error_code, error_message, started_at, finished_at, duration_ms, \
     input_fingerprint, created_at";

const RELATION_COLUMNS: &str = "id, from_item_id, to_item_id, kind, origin, score, \
     evidence_json, source_revision, created_at, updated_at";

const NARRATIVE_COLUMNS: &str = "id, title, purpose_key, purpose, summary, status, origin, \
     algorithm_version, revision, created_at, updated_at";

/// Ids per batch for the relation read. Each batch binds the id list twice
/// (`from_item_id IN (...)` and `to_item_id IN (...)`), so 400 ids stay well
/// below SQLite's 999-parameter limit.
const RELATION_ID_BATCH: usize = 400;

/// Largest page size accepted by [`list_narratives`].
pub const MAX_NARRATIVES: u32 = 200;

/// Ids per batch for narrative membership reads.
const NARRATIVE_ID_BATCH: usize = 400;

/// One consistent view of a job's pipeline: the run plus every attempt and the
/// bounded, ordered log tail.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineRunSnapshot {
    pub run: PipelineRun,
    pub stage_runs: Vec<PipelineStageRun>,
    pub logs: Vec<PipelineLogEntry>,
}

// ---------------------------------------------------------------------------
// runs
// ---------------------------------------------------------------------------

/// Insert the `pipeline_runs` row of a newly claimed job.
pub fn insert_run(tx: &Transaction<'_>, run: &PipelineRun) -> Result<()> {
    tx.execute(
        "INSERT INTO pipeline_runs (job_id, item_id, input_revision, status, current_stage,
                                    outcome, settings_json, error_code, error_message,
                                    created_at, updated_at, started_at, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            run.job_id.as_str(),
            run.item_id.as_str(),
            i64::from(run.input_revision),
            run.status.as_str(),
            run.current_stage.as_deref(),
            run.outcome.as_deref(),
            run.settings_json.as_str(),
            run.error_code.as_deref(),
            run.error_message.as_deref(),
            ts_to_micros(run.created_at),
            ts_to_micros(run.updated_at),
            ts_to_micros_opt(run.started_at),
            ts_to_micros_opt(run.finished_at),
        ],
    )
    .map_err(|error| storage("failed to insert a pipeline run", error))?;
    Ok(())
}

/// Replace every mutable column of an existing run. `created_at` is preserved.
pub fn update_run(tx: &Transaction<'_>, run: &PipelineRun) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE pipeline_runs
             SET item_id = ?2, input_revision = ?3, status = ?4, current_stage = ?5,
                 outcome = ?6, settings_json = ?7, error_code = ?8, error_message = ?9,
                 updated_at = ?10, started_at = ?11, finished_at = ?12
             WHERE job_id = ?1",
            params![
                run.job_id.as_str(),
                run.item_id.as_str(),
                i64::from(run.input_revision),
                run.status.as_str(),
                run.current_stage.as_deref(),
                run.outcome.as_deref(),
                run.settings_json.as_str(),
                run.error_code.as_deref(),
                run.error_message.as_deref(),
                ts_to_micros(run.updated_at),
                ts_to_micros_opt(run.started_at),
                ts_to_micros_opt(run.finished_at),
            ],
        )
        .map_err(|error| storage("failed to update a pipeline run", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "pipeline run disappeared while it was being updated",
        ));
    }
    Ok(())
}

/// Set the stage currently being executed (or clear it on completion).
pub fn set_current_stage(
    tx: &Transaction<'_>,
    job_id: &str,
    current_stage: Option<&str>,
    now: DateTime<Utc>,
) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE pipeline_runs SET current_stage = ?2, updated_at = ?3 WHERE job_id = ?1",
            params![job_id, current_stage, ts_to_micros(now)],
        )
        .map_err(|error| storage("failed to update the current pipeline stage", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "pipeline run disappeared while its current stage was being updated",
        ));
    }
    Ok(())
}

/// Move a run to its terminal projection.
///
/// `status` is `succeeded` or `failed`; `outcome` is `completed`, `stopped`,
/// `no_work` or `failed`; `error` carries a safe `(code, message)` pair. The
/// current stage is always cleared.
pub fn finish_run(
    tx: &Transaction<'_>,
    job_id: &str,
    status: &str,
    outcome: Option<&str>,
    error: Option<(&str, &str)>,
    finished_at: DateTime<Utc>,
) -> Result<()> {
    let (error_code, error_message) =
        error.map_or((None, None), |(code, message)| (Some(code), Some(message)));
    let changed = tx
        .execute(
            "UPDATE pipeline_runs
             SET status = ?2, outcome = ?3, error_code = ?4, error_message = ?5,
                 current_stage = NULL, updated_at = ?6, finished_at = ?7
             WHERE job_id = ?1",
            params![
                job_id,
                status,
                outcome,
                error_code,
                error_message,
                ts_to_micros(finished_at),
                ts_to_micros(finished_at),
            ],
        )
        .map_err(|error| storage("failed to finish a pipeline run", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "pipeline run disappeared while it was being finished",
        ));
    }
    Ok(())
}

/// Load one run by job id.
pub fn get_run(conn: &Connection, job_id: &str) -> Result<Option<PipelineRun>> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM pipeline_runs WHERE job_id = ?1");
    query_optional(conn, &sql, params![job_id], row_to_run)
}

// ---------------------------------------------------------------------------
// stage attempts
// ---------------------------------------------------------------------------

/// Insert one stage attempt.
pub fn insert_stage_run(tx: &Transaction<'_>, run: &PipelineStageRun) -> Result<()> {
    tx.execute(
        "INSERT INTO pipeline_stage_runs (id, job_id, stage_id, attempt, ordinal, status,
                                          decision, result_json, error_code, error_message,
                                          started_at, finished_at, duration_ms,
                                          input_fingerprint, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            run.id.as_str(),
            run.job_id.as_str(),
            run.stage_id.as_str(),
            i64::from(run.attempt),
            i64::from(run.ordinal),
            run.status.as_str(),
            run.decision.as_deref(),
            encode_map(&run.result)?,
            run.error_code.as_deref(),
            run.error_message.as_deref(),
            ts_to_micros_opt(run.started_at),
            ts_to_micros_opt(run.finished_at),
            run.duration_ms
                .map(i64::try_from)
                .transpose()
                .map_err(|_| IwError::storage("stage duration is out of range"))?,
            run.input_fingerprint.as_deref(),
            ts_to_micros(run.created_at),
        ],
    )
    .map_err(|error| storage("failed to insert a pipeline stage run", error))?;
    Ok(())
}

/// Replace the mutable columns of an existing stage attempt.
pub fn update_stage_run(tx: &Transaction<'_>, run: &PipelineStageRun) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE pipeline_stage_runs
             SET status = ?2, decision = ?3, result_json = ?4, error_code = ?5,
                 error_message = ?6, started_at = ?7, finished_at = ?8, duration_ms = ?9,
                 input_fingerprint = ?10
             WHERE id = ?1",
            params![
                run.id.as_str(),
                run.status.as_str(),
                run.decision.as_deref(),
                encode_map(&run.result)?,
                run.error_code.as_deref(),
                run.error_message.as_deref(),
                ts_to_micros_opt(run.started_at),
                ts_to_micros_opt(run.finished_at),
                run.duration_ms
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| IwError::storage("stage duration is out of range"))?,
                run.input_fingerprint.as_deref(),
            ],
        )
        .map_err(|error| storage("failed to update a pipeline stage run", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "pipeline stage run disappeared while it was being updated",
        ));
    }
    Ok(())
}

/// Load one stage attempt by its unique `(job_id, stage_id, attempt)` key.
pub fn find_stage_run(
    conn: &Connection,
    job_id: &str,
    stage_id: &str,
    attempt: u32,
) -> Result<Option<PipelineStageRun>> {
    let sql = format!(
        "SELECT {STAGE_COLUMNS} FROM pipeline_stage_runs
         WHERE job_id = ?1 AND stage_id = ?2 AND attempt = ?3"
    );
    query_optional(
        conn,
        &sql,
        params![job_id, stage_id, i64::from(attempt)],
        row_to_stage_run,
    )
}

/// Load the newest prior-attempt `succeeded`/`continue` row matching `input_fingerprint`.
///
/// Restricting the lookup to `attempt < before_attempt` preserves same-attempt
/// re-execution semantics while allowing retries to skip unchanged upstream work.
pub fn find_reusable_stage_run(
    conn: &Connection,
    job_id: &str,
    stage_id: &str,
    before_attempt: u32,
    input_fingerprint: &str,
) -> Result<Option<PipelineStageRun>> {
    let sql = format!(
        "SELECT {STAGE_COLUMNS} FROM pipeline_stage_runs
         WHERE job_id = ?1
           AND stage_id = ?2
           AND attempt < ?3
           AND status = 'succeeded'
           AND decision = 'continue'
           AND input_fingerprint = ?4
         ORDER BY attempt DESC
         LIMIT 1"
    );
    query_optional(
        conn,
        &sql,
        params![
            job_id,
            stage_id,
            i64::from(before_attempt),
            input_fingerprint
        ],
        row_to_stage_run,
    )
}

/// Every stage attempt of a job, ordered `attempt, ordinal, id`.
pub fn list_stage_runs(conn: &Connection, job_id: &str) -> Result<Vec<PipelineStageRun>> {
    let sql = format!(
        "SELECT {STAGE_COLUMNS} FROM pipeline_stage_runs
         WHERE job_id = ?1 ORDER BY attempt ASC, ordinal ASC, id ASC"
    );
    collect_rows(conn, &sql, params![job_id], row_to_stage_run)
}

/// Mark every stage attempt still `running` as `interrupted`, returning the
/// updated rows so the runner can write one recovery log per attempt.
///
/// This covers a crashed earlier attempt as well as a same-attempt re-entry:
/// the runner always reconciles leftover `running` rows before executing any
/// stage again.
pub fn interrupt_running_stage_runs(
    tx: &Transaction<'_>,
    job_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<PipelineStageRun>> {
    let sql = format!(
        "SELECT {STAGE_COLUMNS} FROM pipeline_stage_runs
         WHERE job_id = ?1 AND status = 'running' ORDER BY attempt ASC, ordinal ASC, id ASC"
    );
    let running = collect_rows(tx, &sql, params![job_id], row_to_stage_run)?;
    let mut interrupted = Vec::with_capacity(running.len());
    for mut run in running {
        run.status = "interrupted".to_owned();
        run.decision = None;
        run.finished_at = Some(now);
        run.duration_ms = duration_ms(run.started_at, now);
        update_stage_run(tx, &run)?;
        interrupted.push(run);
    }
    Ok(interrupted)
}

// ---------------------------------------------------------------------------
// logs
// ---------------------------------------------------------------------------

/// Append one log entry.
///
/// Levels outside the schema domain become `info`; `event` is bounded to 100
/// characters (default `log`) and `message` to 2000 characters, with NUL bytes
/// replaced. Logging therefore cannot fail a pipeline commit because of stage
/// supplied text.
pub fn insert_log(
    tx: &Transaction<'_>,
    job_id: &str,
    stage_run_id: Option<&str>,
    attempt: u32,
    draft: &PipelineLogDraft,
    now: DateTime<Utc>,
) -> Result<()> {
    let event = bounded_text(&draft.event, 100, "log");
    tx.execute(
        "INSERT INTO pipeline_logs (job_id, stage_run_id, attempt, level, event, message,
                                    data_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            job_id,
            stage_run_id,
            i64::from(attempt),
            normalized_level(&draft.level),
            event,
            bounded_text(&draft.message, 2000, ""),
            encode_map(&draft.data)?,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage("failed to insert a pipeline log", error))?;
    Ok(())
}

/// Append several log entries from one stage execution.
pub fn insert_logs(
    tx: &Transaction<'_>,
    job_id: &str,
    stage_run_id: Option<&str>,
    attempt: u32,
    drafts: &[PipelineLogDraft],
    now: DateTime<Utc>,
) -> Result<()> {
    for draft in drafts {
        insert_log(tx, job_id, stage_run_id, attempt, draft, now)?;
    }
    Ok(())
}

/// The newest [`MAX_PIPELINE_LOGS`] log entries of one job, returned in id
/// ascending order.
///
/// The inner query keeps the tail (`id DESC LIMIT 1000`); the outer query then
/// restores chronological order for the details view.
pub fn list_logs(conn: &Connection, job_id: &str) -> Result<Vec<PipelineLogEntry>> {
    let sql = format!(
        "SELECT id, job_id, stage_run_id, stage_id, attempt, level, event, message,
                data_json, created_at
         FROM (
             SELECT l.id AS id, l.job_id AS job_id, l.stage_run_id AS stage_run_id,
                    sr.stage_id AS stage_id, l.attempt AS attempt, l.level AS level,
                    l.event AS event, l.message AS message, l.data_json AS data_json,
                    l.created_at AS created_at
             FROM pipeline_logs l
             LEFT JOIN pipeline_stage_runs sr ON sr.id = l.stage_run_id
             WHERE l.job_id = ?1
             ORDER BY l.id DESC
             LIMIT {MAX_PIPELINE_LOGS}
         )
         ORDER BY id ASC"
    );
    collect_rows(conn, &sql, params![job_id], row_to_log)
}

/// Load the run, every stage attempt and the bounded log list in one call.
///
/// Callers should pass a connection obtained from `Db::snapshot` when they
/// need all three reads to see one consistent state.
pub fn load_snapshot(conn: &Connection, job_id: &str) -> Result<Option<PipelineRunSnapshot>> {
    let Some(run) = get_run(conn, job_id)? else {
        return Ok(None);
    };
    Ok(Some(PipelineRunSnapshot {
        run,
        stage_runs: list_stage_runs(conn, job_id)?,
        logs: list_logs(conn, job_id)?,
    }))
}

// ---------------------------------------------------------------------------
// manual classification lock
// ---------------------------------------------------------------------------

/// Whether the user explicitly edited the classification of `item_id`.
///
/// The lock is derived from the existing `revisions` table (no schema change): a
/// revision whose `patch_json.operation` is `update_item` and whose `fields`
/// object contains `category` or `tags` means the user changed the classification
/// through the item-correction use case, so the pipeline must not overwrite it.
///
/// Every revision of the item is inspected, not only the newest one: a later
/// title-only correction must not silently hand the classification back to the
/// model. There is no unlock yet; re-enabling automatic classification is a
/// separate action (see the module docs).
///
/// Data-level problems are **fail-open**: no revision at all, or a patch that is
/// not a JSON object with an `operation`, reports `false`, because letting the
/// model re-classify is better than locking an item forever on a corrupt row. A
/// real SQLite failure is **not** swallowed: it is returned as `storage_error`,
/// so the stage retries instead of overwriting a human edit because of a
/// transient error. Nothing is written here.
///
/// # Errors
///
/// `storage_error` when the revision rows cannot be read.
pub fn classification_locked(conn: &Connection, item_id: ItemId) -> Result<bool> {
    let mut statement = conn
        .prepare("SELECT patch_json FROM revisions WHERE item_id = ?1 ORDER BY revision DESC")
        .map_err(|error| storage("failed to prepare the classification lock read", error))?;
    let rows = statement
        .query_map(params![item_id.to_string()], |row| row.get::<_, String>(0))
        .map_err(|error| storage("failed to read the classification lock revisions", error))?;
    for row in rows {
        let raw =
            row.map_err(|error| storage("failed to read a classification lock revision", error))?;
        if manual_classification_patch(&raw) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether one stored revision patch records an explicit `category`/`tags` edit.
fn manual_classification_patch(raw: &str) -> bool {
    let Ok(Value::Object(patch)) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    if patch.get("operation").and_then(Value::as_str) != Some("update_item") {
        return false;
    }
    patch
        .get("fields")
        .and_then(Value::as_object)
        .is_some_and(|fields| fields.contains_key("category") || fields.contains_key("tags"))
}

// ---------------------------------------------------------------------------
// item relations
// ---------------------------------------------------------------------------

/// Insert one normalised pipeline relation.
///
/// The schema itself enforces `from_item_id < to_item_id`, `kind =
/// 'related_to'`, `origin = 'pipeline'`, a `[0, 1]` score, valid JSON evidence
/// and `UNIQUE(from_item_id, to_item_id, kind)`, so a caller cannot bypass the
/// normalised-edge invariants even with a hand-built [`ItemRelation`].
pub fn insert_relation(tx: &Transaction<'_>, relation: &ItemRelation) -> Result<()> {
    tx.execute(
        "INSERT INTO item_relations (id, from_item_id, to_item_id, kind, origin, score,
                                     evidence_json, source_revision, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            relation.id.as_str(),
            relation.from_item_id.as_str(),
            relation.to_item_id.as_str(),
            relation.kind.as_str(),
            relation.origin.as_str(),
            relation.score,
            encode_map(&relation.evidence)?,
            i64::from(relation.source_revision),
            ts_to_micros(relation.created_at),
            ts_to_micros(relation.updated_at),
        ],
    )
    .map_err(|error| storage("failed to insert an item relation", error))?;
    Ok(())
}

/// Delete every pipeline relation that has `item_id` on either end, returning
/// the number of removed rows.
///
/// Relations that do not touch the current item are never part of the
/// statement, so a rebuild cannot disturb another item's adjacency.
pub fn delete_pipeline_relations_for_item(tx: &Transaction<'_>, item_id: ItemId) -> Result<usize> {
    tx.execute(
        "DELETE FROM item_relations
         WHERE origin = 'pipeline' AND (from_item_id = ?1 OR to_item_id = ?1)",
        params![item_id.to_string()],
    )
    .map_err(|error| storage("failed to delete item relations", error))
}

/// Every relation that has `item_id` on either end, ordered `from, to, id`.
///
/// Timestamps cross the boundary as UTC microseconds and `evidence_json` must
/// be a JSON object (enforced by [`decode_map`]).
pub fn relations_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<ItemRelation>> {
    let sql = format!(
        "SELECT {RELATION_COLUMNS} FROM item_relations
         WHERE from_item_id = ?1 OR to_item_id = ?1
         ORDER BY from_item_id ASC, to_item_id ASC, id ASC"
    );
    collect_rows(conn, &sql, params![item_id.to_string()], row_to_relation)
}

/// Every relation touching at least one of `item_ids`, deduplicated and ordered
/// `from, to, id`.
///
/// This is the bounded reader for a relation-graph walk (BFS): an edge between
/// two requested items or between a requested item and an outside item is
/// returned exactly once, and edges between two outside items never are.
pub fn relations_for_items(conn: &Connection, item_ids: &[ItemId]) -> Result<Vec<ItemRelation>> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let unique = unique_item_ids(item_ids);
    let mut relations = Vec::new();
    for batch in unique.chunks(RELATION_ID_BATCH) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let sql = format!(
            "SELECT {RELATION_COLUMNS} FROM item_relations
             WHERE from_item_id IN ({placeholders}) OR to_item_id IN ({placeholders})
             ORDER BY from_item_id ASC, to_item_id ASC, id ASC"
        );
        let mut values: Vec<SqlValue> = Vec::with_capacity(batch.len() * 2);
        for item_id in batch {
            values.push(SqlValue::Text(item_id.to_string()));
        }
        for item_id in batch {
            values.push(SqlValue::Text(item_id.to_string()));
        }
        relations.extend(collect_rows(
            conn,
            &sql,
            params_from_iter(values),
            row_to_relation,
        )?);
    }
    relations.sort_by(|left, right| {
        left.from_item_id
            .cmp(&right.from_item_id)
            .then_with(|| left.to_item_id.cmp(&right.to_item_id))
            .then_with(|| left.id.cmp(&right.id))
    });
    relations.dedup_by(|left, right| left.id == right.id);
    Ok(relations)
}

fn unique_item_ids(ids: &[ItemId]) -> Vec<ItemId> {
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    ids.iter()
        .copied()
        .filter(|item_id| seen.insert(*item_id))
        .collect()
}

// ---------------------------------------------------------------------------
// narratives
// ---------------------------------------------------------------------------

/// Load a page of narratives, most recently updated first.
///
/// `limit` must be between 1 and [`MAX_NARRATIVES`]; `offset` is a plain row
/// offset. Every returned narrative carries its complete membership with
/// `item_ids` sorted ascending, so callers can compare memberships without
/// re-sorting. Both `active` and `stale`, `agent` and `user` narratives are
/// returned: filtering by status/origin is a caller decision.
pub fn list_narratives(conn: &Connection, limit: u32, offset: u32) -> Result<Vec<Narrative>> {
    if limit == 0 || limit > MAX_NARRATIVES {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_NARRATIVES}"),
        )
        .with_detail("max", MAX_NARRATIVES));
    }
    let sql = format!(
        "SELECT {NARRATIVE_COLUMNS} FROM narratives
         ORDER BY updated_at DESC, id ASC LIMIT ?1 OFFSET ?2"
    );
    let mut narratives = collect_rows(
        conn,
        &sql,
        params![i64::from(limit), i64::from(offset)],
        row_to_narrative,
    )?;
    attach_narrative_items(conn, &mut narratives)?;
    Ok(narratives)
}

/// Every narrative that contains `item_id`, most recently updated first.
pub fn narratives_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<Narrative>> {
    let sql = format!(
        "SELECT {NARRATIVE_COLUMNS} FROM narratives
         WHERE id IN (SELECT narrative_id FROM narrative_items WHERE item_id = ?1)
         ORDER BY updated_at DESC, id ASC"
    );
    let mut narratives = collect_rows(conn, &sql, params![item_id.to_string()], row_to_narrative)?;
    attach_narrative_items(conn, &mut narratives)?;
    Ok(narratives)
}

/// Load one narrative by id, including its complete membership.
pub fn narrative(conn: &Connection, narrative_id: &str) -> Result<Option<Narrative>> {
    let sql = format!("SELECT {NARRATIVE_COLUMNS} FROM narratives WHERE id = ?1");
    let mut narratives = collect_rows(conn, &sql, params![narrative_id], row_to_narrative)?;
    if narratives.is_empty() {
        return Ok(None);
    }
    attach_narrative_items(conn, &mut narratives)?;
    Ok(narratives.pop())
}

/// Every narrative that contains at least one of `item_ids`, deduplicated and
/// ordered most recently updated first.
///
/// This is the bounded reader the narrative stage uses to find every existing
/// narrative touched by the affected relation scope; edges between outside
/// items never widen the result.
pub fn narratives_for_items(conn: &Connection, item_ids: &[ItemId]) -> Result<Vec<Narrative>> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let unique = unique_item_ids(item_ids);
    let mut narrative_ids: BTreeSet<String> = BTreeSet::new();
    for batch in unique.chunks(RELATION_ID_BATCH) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let sql = format!(
            "SELECT DISTINCT narrative_id FROM narrative_items WHERE item_id IN ({placeholders})"
        );
        let values: Vec<SqlValue> = batch
            .iter()
            .map(|item_id| SqlValue::Text(item_id.to_string()))
            .collect();
        let ids = collect_rows(conn, &sql, params_from_iter(values), |row| {
            text(row, "narrative_id")
        })?;
        narrative_ids.extend(ids);
    }
    if narrative_ids.is_empty() {
        return Ok(Vec::new());
    }

    let ids: Vec<String> = narrative_ids.into_iter().collect();
    let mut narratives = Vec::new();
    for batch in ids.chunks(NARRATIVE_ID_BATCH) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let sql =
            format!("SELECT {NARRATIVE_COLUMNS} FROM narratives WHERE id IN ({placeholders})");
        let values: Vec<SqlValue> = batch.iter().map(|id| SqlValue::Text(id.clone())).collect();
        narratives.extend(collect_rows(
            conn,
            &sql,
            params_from_iter(values),
            row_to_narrative,
        )?);
    }
    narratives.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    attach_narrative_items(conn, &mut narratives)?;
    Ok(narratives)
}

/// Insert one narrative and its complete membership.
///
/// `narrative.created_at` is used as the `narrative_items.added_at` of every
/// new membership, so the caller controls the timestamp explicitly.
pub fn insert_narrative(tx: &Transaction<'_>, narrative: &Narrative) -> Result<()> {
    tx.execute(
        "INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                 algorithm_version, revision, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            narrative.id.as_str(),
            narrative.title.as_str(),
            narrative.purpose_key.as_str(),
            narrative.purpose.as_str(),
            narrative.summary.as_str(),
            narrative.status.as_str(),
            narrative.origin.as_str(),
            i64::from(narrative.algorithm_version),
            i64::from(narrative.revision),
            ts_to_micros(narrative.created_at),
            ts_to_micros(narrative.updated_at),
        ],
    )
    .map_err(|error| storage("failed to insert a narrative", error))?;
    replace_narrative_items(tx, &narrative.id, &narrative.item_ids, narrative.created_at)?;
    Ok(())
}

/// Replace every mutable column of an existing narrative and its membership.
///
/// `created_at` and the `added_at` of retained members are preserved.
pub fn update_narrative(tx: &Transaction<'_>, narrative: &Narrative) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE narratives
             SET title = ?2, purpose_key = ?3, purpose = ?4, summary = ?5, status = ?6,
                 origin = ?7, algorithm_version = ?8, revision = ?9, updated_at = ?10
             WHERE id = ?1",
            params![
                narrative.id.as_str(),
                narrative.title.as_str(),
                narrative.purpose_key.as_str(),
                narrative.purpose.as_str(),
                narrative.summary.as_str(),
                narrative.status.as_str(),
                narrative.origin.as_str(),
                i64::from(narrative.algorithm_version),
                i64::from(narrative.revision),
                ts_to_micros(narrative.updated_at),
            ],
        )
        .map_err(|error| storage("failed to update a narrative", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "narrative disappeared while it was being updated",
        ));
    }
    replace_narrative_items(tx, &narrative.id, &narrative.item_ids, narrative.updated_at)?;
    Ok(())
}

/// Move one narrative to `active` or `stale` without touching its membership.
pub fn set_narrative_status(
    tx: &Transaction<'_>,
    narrative_id: &str,
    status: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE narratives SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![narrative_id, status, ts_to_micros(now)],
        )
        .map_err(|error| storage("failed to update a narrative status", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "narrative disappeared while its status was being updated",
        ));
    }
    Ok(())
}

/// Delete one narrative; its memberships cascade with the row.
pub fn delete_narrative(tx: &Transaction<'_>, narrative_id: &str) -> Result<()> {
    let changed = tx
        .execute(
            "DELETE FROM narratives WHERE id = ?1",
            params![narrative_id],
        )
        .map_err(|error| storage("failed to delete a narrative", error))?;
    if changed == 0 {
        return Err(IwError::storage(
            "narrative disappeared while it was being deleted",
        ));
    }
    Ok(())
}

/// Replace the complete membership of `narrative_id`.
///
/// Members that stay keep their original `added_at`; removed memberships are
/// deleted and new ones receive `now`. Duplicate ids in `item_ids` are ignored.
pub fn replace_narrative_items(
    tx: &Transaction<'_>,
    narrative_id: &str,
    item_ids: &[String],
    now: DateTime<Utc>,
) -> Result<()> {
    let existing = collect_rows(
        tx,
        "SELECT item_id FROM narrative_items WHERE narrative_id = ?1 ORDER BY item_id ASC",
        params![narrative_id],
        |row| text(row, "item_id"),
    )?;
    let existing: BTreeSet<String> = existing.into_iter().collect();
    let mut desired: BTreeSet<&str> = BTreeSet::new();
    for item_id in item_ids {
        desired.insert(item_id.as_str());
    }

    for item_id in &existing {
        if !desired.contains(item_id.as_str()) {
            tx.execute(
                "DELETE FROM narrative_items WHERE narrative_id = ?1 AND item_id = ?2",
                params![narrative_id, item_id.as_str()],
            )
            .map_err(|error| storage("failed to remove a narrative member", error))?;
        }
    }
    let now = ts_to_micros(now);
    let mut inserted: BTreeSet<&str> = BTreeSet::new();
    for item_id in item_ids {
        if existing.contains(item_id) || !inserted.insert(item_id.as_str()) {
            continue;
        }
        tx.execute(
            "INSERT INTO narrative_items (narrative_id, item_id, added_at) VALUES (?1, ?2, ?3)",
            params![narrative_id, item_id.as_str(), now],
        )
        .map_err(|error| storage("failed to add a narrative member", error))?;
    }
    Ok(())
}

fn attach_narrative_items(conn: &Connection, narratives: &mut [Narrative]) -> Result<()> {
    if narratives.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = narratives
        .iter()
        .map(|narrative| narrative.id.clone())
        .collect();
    let mut memberships: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for batch in ids.chunks(NARRATIVE_ID_BATCH) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let sql = format!(
            "SELECT narrative_id, item_id FROM narrative_items
             WHERE narrative_id IN ({placeholders})
             ORDER BY narrative_id ASC, item_id ASC"
        );
        let values: Vec<SqlValue> = batch.iter().map(|id| SqlValue::Text(id.clone())).collect();
        let rows = collect_rows(conn, &sql, params_from_iter(values), |row| {
            Ok((text(row, "narrative_id")?, text(row, "item_id")?))
        })?;
        for (narrative_id, item_id) in rows {
            memberships.entry(narrative_id).or_default().push(item_id);
        }
    }
    for narrative in narratives {
        match memberships.remove(&narrative.id) {
            Some(mut item_ids) => {
                item_ids.sort();
                narrative.item_ids = item_ids;
            }
            None => narrative.item_ids.clear(),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// row mapping
// ---------------------------------------------------------------------------

fn row_to_run(row: &Row<'_>) -> Result<PipelineRun> {
    Ok(PipelineRun {
        job_id: text(row, "job_id")?,
        item_id: text(row, "item_id")?,
        input_revision: unsigned(row, "input_revision")?,
        status: text(row, "status")?,
        current_stage: opt_text(row, "current_stage")?,
        outcome: opt_text(row, "outcome")?,
        settings_json: text(row, "settings_json")?,
        error_code: opt_text(row, "error_code")?,
        error_message: opt_text(row, "error_message")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
        started_at: opt_timestamp(row, "started_at")?,
        finished_at: opt_timestamp(row, "finished_at")?,
    })
}

fn row_to_stage_run(row: &Row<'_>) -> Result<PipelineStageRun> {
    Ok(PipelineStageRun {
        id: text(row, "id")?,
        job_id: text(row, "job_id")?,
        stage_id: text(row, "stage_id")?,
        attempt: unsigned(row, "attempt")?,
        ordinal: unsigned(row, "ordinal")?,
        status: text(row, "status")?,
        decision: opt_text(row, "decision")?,
        result: decode_map(row, "result_json")?,
        error_code: opt_text(row, "error_code")?,
        error_message: opt_text(row, "error_message")?,
        started_at: opt_timestamp(row, "started_at")?,
        finished_at: opt_timestamp(row, "finished_at")?,
        duration_ms: opt_u64(row, "duration_ms")?,
        input_fingerprint: opt_text(row, "input_fingerprint")?,
        created_at: timestamp(row, "created_at")?,
    })
}

fn row_to_log(row: &Row<'_>) -> Result<PipelineLogEntry> {
    Ok(PipelineLogEntry {
        id: u64_value(row, "id")?,
        job_id: text(row, "job_id")?,
        stage_run_id: opt_text(row, "stage_run_id")?,
        stage_id: opt_text(row, "stage_id")?,
        attempt: unsigned(row, "attempt")?,
        level: text(row, "level")?,
        event: text(row, "event")?,
        message: text(row, "message")?,
        data: decode_map(row, "data_json")?,
        created_at: timestamp(row, "created_at")?,
    })
}

fn row_to_relation(row: &Row<'_>) -> Result<ItemRelation> {
    Ok(ItemRelation {
        id: text(row, "id")?,
        from_item_id: text(row, "from_item_id")?,
        to_item_id: text(row, "to_item_id")?,
        kind: text(row, "kind")?,
        origin: text(row, "origin")?,
        score: row
            .get::<_, f64>("score")
            .map_err(|error| storage("failed to read item_relations.score", error))?,
        evidence: decode_map(row, "evidence_json")?,
        source_revision: unsigned(row, "source_revision")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
    })
}

fn row_to_narrative(row: &Row<'_>) -> Result<Narrative> {
    Ok(Narrative {
        id: text(row, "id")?,
        title: text(row, "title")?,
        purpose_key: text(row, "purpose_key")?,
        purpose: text(row, "purpose")?,
        summary: text(row, "summary")?,
        status: text(row, "status")?,
        origin: text(row, "origin")?,
        algorithm_version: unsigned(row, "algorithm_version")?,
        revision: unsigned(row, "revision")?,
        item_ids: Vec::new(),
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
    })
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn duration_ms(started_at: Option<DateTime<Utc>>, finished_at: DateTime<Utc>) -> Option<u64> {
    started_at.map(|start| {
        u64::try_from((finished_at - start).num_milliseconds().max(0)).unwrap_or_default()
    })
}

fn encode_map(map: &JsonMap) -> Result<String> {
    serde_json::to_string(map)
        .map_err(|error| IwError::internal(format!("failed to encode pipeline JSON: {error}")))
}

fn decode_map(row: &Row<'_>, column: &str) -> Result<JsonMap> {
    let raw = text(row, column)?;
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Object(map)) => Ok(map),
        Ok(_) => Err(IwError::storage(format!(
            "stored pipeline {column} is not a JSON object"
        ))),
        Err(_) => Err(IwError::storage(format!(
            "stored pipeline {column} is not valid JSON"
        ))),
    }
}

fn normalized_level(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "warning" | "warn" => "warning",
        "error" => "error",
        _ => "info",
    }
}

fn bounded_text(raw: &str, maximum: usize, fallback: &str) -> String {
    let replaced = raw.replace('\u{0}', " ");
    let trimmed = replaced.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    if trimmed.chars().count() <= maximum {
        return trimmed.to_owned();
    }
    trimmed.chars().take(maximum).collect()
}

fn text(row: &Row<'_>, column: &str) -> Result<String> {
    row.get::<_, String>(column)
        .map_err(|error| storage(format!("failed to read pipeline.{column}"), error))
}

fn opt_text(row: &Row<'_>, column: &str) -> Result<Option<String>> {
    row.get::<_, Option<String>>(column)
        .map_err(|error| storage(format!("failed to read pipeline.{column}"), error))
}

fn integer(row: &Row<'_>, column: &str) -> Result<i64> {
    row.get::<_, i64>(column)
        .map_err(|error| storage(format!("failed to read pipeline.{column}"), error))
}

fn opt_integer(row: &Row<'_>, column: &str) -> Result<Option<i64>> {
    row.get::<_, Option<i64>>(column)
        .map_err(|error| storage(format!("failed to read pipeline.{column}"), error))
}

fn unsigned(row: &Row<'_>, column: &str) -> Result<u32> {
    u32::try_from(integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored pipeline.{column} is out of range")))
}

fn u64_value(row: &Row<'_>, column: &str) -> Result<u64> {
    u64::try_from(integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored pipeline.{column} is out of range")))
}

fn opt_u64(row: &Row<'_>, column: &str) -> Result<Option<u64>> {
    match opt_integer(row, column)? {
        None => Ok(None),
        Some(value) => u64::try_from(value)
            .map(Some)
            .map_err(|_| IwError::storage(format!("stored pipeline.{column} is out of range"))),
    }
}

fn timestamp(row: &Row<'_>, column: &str) -> Result<DateTime<Utc>> {
    ts_from_micros(integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored pipeline.{column} is not a valid timestamp")))
}

fn opt_timestamp(row: &Row<'_>, column: &str) -> Result<Option<DateTime<Utc>>> {
    ts_from_micros_opt(opt_integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored pipeline.{column} is not a valid timestamp")))
}

fn query_optional<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl FnOnce(&Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a pipeline query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a pipeline query", error))?;
    match rows
        .next()
        .map_err(|error| storage("failed to read a pipeline row", error))?
    {
        Some(row) => Ok(Some(mapper(row)?)),
        None => Ok(None),
    }
}

fn collect_rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl Fn(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a pipeline query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a pipeline query", error))?;
    let mut mapped = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read a pipeline row", error))?
    {
        mapped.push(mapper(row)?);
    }
    Ok(mapped)
}

/// Map one `rusqlite` failure to a storage error without leaking local paths.
fn storage(context: impl std::fmt::Display, error: rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
