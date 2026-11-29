//! Transactional memory outbox and per-projection checkpoints.
//!
//! Authoritative writes append one outbox row **in the same transaction**, and
//! each projection keeps its own checkpoint. Rows carry only ids, revisions,
//! generations and policy versions -- never content -- so they can be replayed,
//! audited and used as a durable watermark. `sequence` is a monotonic durable
//! watermark assigned inside the writer transaction.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde_json::{Map, Value};
use uuid::Uuid;

use iw_domain::models::JsonMap;
use iw_domain::{IwError, Result};
use iw_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros};

use crate::contracts::canonical_json;

/// Name of the demands projection checkpoint.
pub const PROJECTION_DEMANDS: &str = "demands";
/// Name of the composition projection checkpoint.
pub const PROJECTION_COMPOSITION: &str = "composition";
/// Name of the completeness projection checkpoint.
pub const PROJECTION_COMPLETENESS: &str = "completeness";
/// Name of the entries projection checkpoint.
pub const PROJECTION_ENTRIES: &str = "entries";
/// Name of the context projection checkpoint.
pub const PROJECTION_CONTEXT: &str = "context";

/// Every projection that owns a checkpoint row.
pub const MEMORY_PROJECTIONS: [&str; 5] = [
    PROJECTION_DEMANDS,
    PROJECTION_COMPOSITION,
    PROJECTION_COMPLETENESS,
    PROJECTION_ENTRIES,
    PROJECTION_CONTEXT,
];

const OUTBOX_COLUMNS: &str = "id, sequence, aggregate_type, aggregate_id, operation, \
     payload_json, watermark_json, status, attempts, available_at, processed_at, \
     last_error_code, created_at";

/// Durable outbox-row lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOutboxStatus {
    Pending,
    Processing,
    Done,
    Failed,
}

impl MemoryOutboxStatus {
    /// The persisted/wire string for this status.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processing => "processing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// Parse a persisted status value.
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "processing" => Ok(Self::Processing),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            _ => Err(IwError::validation(
                "status",
                "status must be one of: pending, processing, done, failed",
            )),
        }
    }
}

/// One durable change-feed row.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxRow {
    pub id: String,
    pub sequence: i64,
    pub aggregate_type: String,
    pub aggregate_id: String,
    pub operation: String,
    pub payload: JsonMap,
    pub watermark: JsonMap,
    pub status: MemoryOutboxStatus,
    pub attempts: u32,
    pub available_at: DateTime<Utc>,
    pub processed_at: Option<DateTime<Utc>>,
    pub last_error_code: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One row to append, with optional payload/watermark objects.
#[derive(Debug, Clone, Copy)]
pub struct OutboxAppend<'a> {
    pub aggregate_type: &'a str,
    pub aggregate_id: &'a str,
    pub operation: &'a str,
    pub payload: Option<&'a JsonMap>,
    pub watermark: Option<&'a JsonMap>,
}

/// Aggregate outbox counts used by status and maintenance reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxStats {
    pub head_sequence: i64,
    pub counts: BTreeMap<String, i64>,
    pub checkpoints: BTreeMap<String, i64>,
}

/// Append and consume rows of `memory_outbox`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryOutbox;

impl MemoryOutbox {
    /// Insert missing checkpoint rows without changing existing ones.
    pub fn ensure_checkpoints(&self, tx: &Transaction<'_>, now: DateTime<Utc>) -> Result<()> {
        let stamp = ts_to_micros(now);
        for projection in MEMORY_PROJECTIONS {
            tx.execute(
                "INSERT INTO memory_checkpoints(projection, outbox_sequence, updated_at) \
                 VALUES (?1, 0, ?2) ON CONFLICT(projection) DO NOTHING",
                params![projection, stamp],
            )
            .map_err(|error| storage_error("failed to ensure memory checkpoints", &error))?;
        }
        Ok(())
    }

    /// Append one row; an identical watermark is idempotent.
    ///
    /// Returns the assigned `sequence`, or `None` when the same
    /// `(aggregate_type, aggregate_id, operation, watermark_json)` was already
    /// queued.
    pub fn append(
        &self,
        tx: &Transaction<'_>,
        append: OutboxAppend<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<i64>> {
        let aggregate_type = required_text(append.aggregate_type, "aggregate_type", 40)?;
        let aggregate_id = required_text(append.aggregate_id, "aggregate_id", 80)?;
        let operation = required_text(append.operation, "operation", 40)?;
        let payload_json = canonical_json(&object_value(append.payload)?)?;
        let watermark_json = canonical_json(&object_value(append.watermark)?)?;
        let stamp = ts_to_micros(now);
        let row_id = Uuid::now_v7().to_string();
        let changed = tx
            .execute(
                "INSERT INTO memory_outbox(\
                 id, sequence, aggregate_type, aggregate_id, operation, payload_json, \
                 watermark_json, status, attempts, available_at, created_at\
                 ) VALUES (\
                 ?1, (SELECT COALESCE(MAX(sequence), 0) + 1 FROM memory_outbox), \
                 ?2, ?3, ?4, ?5, ?6, 'pending', 0, ?7, ?7\
                 ) ON CONFLICT DO NOTHING",
                params![
                    row_id,
                    aggregate_type,
                    aggregate_id,
                    operation,
                    payload_json,
                    watermark_json,
                    stamp,
                ],
            )
            .map_err(|error| storage_error("failed to append a memory outbox row", &error))?;
        if changed == 0 {
            return Ok(None);
        }
        let sequence = tx
            .query_row(
                "SELECT sequence FROM memory_outbox WHERE id = ?1",
                [row_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| storage_error("failed to read the appended outbox row", &error))?;
        Ok(Some(sequence))
    }

    /// Return pending rows ordered by durable sequence.
    pub fn pending(
        &self,
        conn: &Connection,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<Vec<OutboxRow>> {
        if limit == 0 || limit > 1_000 {
            return Err(IwError::validation("limit", "limit must be 1-1000"));
        }
        let mut statement = conn
            .prepare(&format!(
                "SELECT {OUTBOX_COLUMNS} FROM memory_outbox \
                 WHERE status = 'pending' AND available_at <= ?1 \
                 ORDER BY sequence LIMIT ?2"
            ))
            .map_err(|error| storage_error("failed to prepare the outbox pending query", &error))?;
        let rows = statement
            .query_map(params![ts_to_micros(now), i64::from(limit)], raw_outbox_row)
            .map_err(|error| storage_error("failed to read pending outbox rows", &error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| storage_error("failed to decode pending outbox rows", &error))?;
        rows.into_iter()
            .map(RawOutboxRow::into_row)
            .collect::<Result<Vec<_>>>()
    }

    /// Read one row by durable sequence.
    pub fn get(&self, conn: &Connection, sequence: i64) -> Result<Option<OutboxRow>> {
        let sql = format!("SELECT {OUTBOX_COLUMNS} FROM memory_outbox WHERE sequence = ?1");
        let raw = conn
            .query_row(&sql, [sequence], raw_outbox_row)
            .optional()
            .map_err(|error| storage_error("failed to read a memory outbox row", &error))?;
        match raw {
            Some(raw) => Ok(Some(raw.into_row()?)),
            None => Ok(None),
        }
    }

    /// Mark a pending row as being processed and count the attempt.
    pub fn mark_processing(&self, tx: &Transaction<'_>, sequence: i64) -> Result<()> {
        tx.execute(
            "UPDATE memory_outbox SET status = 'processing', \
             attempts = attempts + 1 WHERE sequence = ?1 AND status = 'pending'",
            [sequence],
        )
        .map_err(|error| storage_error("failed to mark a memory outbox row processing", &error))?;
        Ok(())
    }

    /// Mark rows done and advance the given checkpoints in one statement set.
    pub fn mark_done(
        &self,
        tx: &Transaction<'_>,
        sequences: &[i64],
        projections: &[&str],
        now: DateTime<Utc>,
    ) -> Result<()> {
        let mut unique: Vec<i64> = sequences.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let Some(highest) = unique.last().copied() else {
            return Ok(());
        };
        let stamp = ts_to_micros(now);
        for sequence in &unique {
            tx.execute(
                "UPDATE memory_outbox SET status = 'done', processed_at = ?1 \
                 WHERE sequence = ?2",
                params![stamp, sequence],
            )
            .map_err(|error| storage_error("failed to mark a memory outbox row done", &error))?;
        }
        for projection in projections {
            self.advance_checkpoint(tx, projection, highest, now)?;
        }
        Ok(())
    }

    /// Fail one row terminally, or requeue it when a retry delay is given.
    pub fn mark_failed(
        &self,
        tx: &Transaction<'_>,
        sequence: i64,
        error_code: &str,
        retry_after_seconds: Option<u32>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let code = required_text(error_code, "error_code", 64)?;
        let stamp = ts_to_micros(now);
        match retry_after_seconds {
            None => {
                tx.execute(
                    "UPDATE memory_outbox SET status = 'failed', \
                     last_error_code = ?1, processed_at = ?2 WHERE sequence = ?3",
                    params![code, stamp, sequence],
                )
                .map_err(|error| storage_error("failed to fail a memory outbox row", &error))?;
            }
            Some(seconds) => {
                if seconds == 0 {
                    return Err(IwError::validation(
                        "retry_after_seconds",
                        "retry_after_seconds must be a positive integer",
                    ));
                }
                let available = now
                    .checked_add_signed(TimeDelta::seconds(i64::from(seconds)))
                    .ok_or_else(|| IwError::internal("retry time is out of range"))?;
                tx.execute(
                    "UPDATE memory_outbox SET status = 'pending', \
                     available_at = ?1, last_error_code = ?2 WHERE sequence = ?3",
                    params![ts_to_micros(available), code, sequence],
                )
                .map_err(|error| storage_error("failed to requeue a memory outbox row", &error))?;
            }
        }
        Ok(())
    }

    /// Read one projection checkpoint (0 when never recorded).
    pub fn checkpoint(&self, conn: &Connection, projection: &str) -> Result<i64> {
        let name = required_text(projection, "projection", 40)?;
        let stored = conn
            .query_row(
                "SELECT outbox_sequence FROM memory_checkpoints WHERE projection = ?1",
                [name],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory checkpoint", &error))?;
        Ok(stored.unwrap_or(0))
    }

    /// Advance one checkpoint monotonically and return its current value.
    pub fn advance_checkpoint(
        &self,
        tx: &Transaction<'_>,
        projection: &str,
        sequence: i64,
        now: DateTime<Utc>,
    ) -> Result<i64> {
        let name = required_text(projection, "projection", 40)?;
        if sequence < 0 {
            return Err(IwError::validation(
                "sequence",
                "sequence must be a non-negative integer",
            ));
        }
        tx.execute(
            "INSERT INTO memory_checkpoints(projection, outbox_sequence, updated_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(projection) DO UPDATE SET \
             outbox_sequence = MAX(memory_checkpoints.outbox_sequence, excluded.outbox_sequence), \
             updated_at = excluded.updated_at",
            params![name, sequence, ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to advance a memory checkpoint", &error))?;
        self.checkpoint(tx, projection)
    }

    /// Return how many sequences the projection is behind the head.
    pub fn lag(&self, conn: &Connection, projection: &str) -> Result<i64> {
        let head = head_sequence(conn)?;
        let checkpoint = self.checkpoint(conn, projection)?;
        Ok((head - checkpoint).max(0))
    }

    /// Return head sequence, per-status counts and every checkpoint.
    pub fn stats(&self, conn: &Connection) -> Result<OutboxStats> {
        let mut counts = BTreeMap::new();
        let mut statement = conn
            .prepare("SELECT status, COUNT(*) FROM memory_outbox GROUP BY status")
            .map_err(|error| storage_error("failed to prepare outbox statistics", &error))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| storage_error("failed to read outbox statistics", &error))?;
        for row in rows {
            let (status, total) =
                row.map_err(|error| storage_error("failed to decode outbox statistics", &error))?;
            counts.insert(status, total);
        }
        let mut checkpoints = BTreeMap::new();
        let mut statement = conn
            .prepare("SELECT projection, outbox_sequence FROM memory_checkpoints")
            .map_err(|error| storage_error("failed to prepare checkpoint statistics", &error))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| storage_error("failed to read checkpoint statistics", &error))?;
        for row in rows {
            let (projection, sequence) = row
                .map_err(|error| storage_error("failed to decode checkpoint statistics", &error))?;
            checkpoints.insert(projection, sequence);
        }
        Ok(OutboxStats {
            head_sequence: head_sequence(conn)?,
            counts,
            checkpoints,
        })
    }

    /// Delete consumed rows at or below `keep_sequence` (retention).
    pub fn prune_done(&self, tx: &Transaction<'_>, keep_sequence: i64) -> Result<usize> {
        let removed = tx
            .execute(
                "DELETE FROM memory_outbox WHERE status = 'done' AND sequence <= ?1",
                [keep_sequence],
            )
            .map_err(|error| storage_error("failed to prune consumed outbox rows", &error))?;
        Ok(removed)
    }
}

/// Map a `rusqlite` failure to a stable storage error without leaking a path.
pub(crate) fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

fn head_sequence(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map_err(|error| storage_error("failed to read the outbox head", &error))
}

fn required_text(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be 1-{maximum} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn object_value(map: Option<&JsonMap>) -> Result<Value> {
    match map {
        None => Ok(Value::Object(Map::new())),
        Some(map) => {
            let value = Value::Object(map.clone());
            // Validate JSON-serialisability before the SQL insert.
            let _ = canonical_json(&value)?;
            Ok(value)
        }
    }
}

struct RawOutboxRow {
    id: String,
    sequence: i64,
    aggregate_type: String,
    aggregate_id: String,
    operation: String,
    payload_json: String,
    watermark_json: String,
    status: String,
    attempts: i64,
    available_at: i64,
    processed_at: Option<i64>,
    last_error_code: Option<String>,
    created_at: i64,
}

fn raw_outbox_row(row: &Row<'_>) -> rusqlite::Result<RawOutboxRow> {
    Ok(RawOutboxRow {
        id: row.get(0)?,
        sequence: row.get(1)?,
        aggregate_type: row.get(2)?,
        aggregate_id: row.get(3)?,
        operation: row.get(4)?,
        payload_json: row.get(5)?,
        watermark_json: row.get(6)?,
        status: row.get(7)?,
        attempts: row.get(8)?,
        available_at: row.get(9)?,
        processed_at: row.get(10)?,
        last_error_code: row.get(11)?,
        created_at: row.get(12)?,
    })
}

impl RawOutboxRow {
    fn into_row(self) -> Result<OutboxRow> {
        Ok(OutboxRow {
            id: self.id,
            sequence: self.sequence,
            aggregate_type: self.aggregate_type,
            aggregate_id: self.aggregate_id,
            operation: self.operation,
            payload: decode_object(&self.payload_json, "payload_json")?,
            watermark: decode_object(&self.watermark_json, "watermark_json")?,
            status: MemoryOutboxStatus::parse(&self.status)?,
            attempts: u32::try_from(self.attempts)
                .map_err(|_| IwError::storage("stored memory outbox attempts is out of range"))?,
            available_at: ts_from_micros(self.available_at)?,
            processed_at: ts_from_micros_opt(self.processed_at)?,
            last_error_code: self.last_error_code,
            created_at: ts_from_micros(self.created_at)?,
        })
    }
}

fn decode_object(text: &str, field: &str) -> Result<JsonMap> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| IwError::validation(field, format!("stored {field} is not valid JSON")))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_status_round_trips_and_rejects_unknown_values() {
        for status in [
            MemoryOutboxStatus::Pending,
            MemoryOutboxStatus::Processing,
            MemoryOutboxStatus::Done,
            MemoryOutboxStatus::Failed,
        ] {
            assert_eq!(
                MemoryOutboxStatus::parse(status.as_str()).expect("parse status"),
                status
            );
        }
        assert!(MemoryOutboxStatus::parse("blocked").is_err());
    }

    #[test]
    fn required_text_is_trimmed_and_bounded() {
        assert_eq!(
            required_text("  demands ", "projection", 40).expect("text"),
            "demands"
        );
        assert!(required_text("   ", "projection", 40).is_err());
        assert!(required_text(&"x".repeat(41), "projection", 40).is_err());
    }
}
