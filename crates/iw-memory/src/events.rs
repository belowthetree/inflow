//! Desensitised explicit behaviour events (`memory_events`).
//!
//! An event is written only from an explicit user entry point and only while
//! behaviour learning is enabled. The record is deliberately lossy:
//!
//! * the free-text query is dropped unless the user opted in with
//!   `store_query_text=true`; when it is kept the event is forced to
//!   `private` + `local_only` and the text never leaves this table;
//! * the subject comes only from explicit metadata filters, never inference;
//! * `open` is a supporting signal only and is never promotion eligible.
//!
//! Three replay rules keep the table safe:
//!
//! 1. `action_id` is globally unique. A replay with the same normalised payload
//!    returns the original event without touching any count or timestamp; a
//!    replay with a different payload is `memory_action_conflict`.
//! 2. A repeated identical action inside one non-empty session within
//!    `settings.burst_seconds` is stored with `is_counted=0` and linked to the
//!    event it repeats. The lookup considers the latest matching event, so one
//!    burst chain stays collapsed until the repetition cadence slows past the
//!    window. The decision uses a keyed HMAC of the canonical action *and* the
//!    normalised query, so genuinely different searches are not folded while
//!    the query text itself is never stored.
//! 3. Events are appended in the same transaction as one `memory_outbox` row,
//!    so the demand projection can always be rebuilt from durable changes.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Row,
    Transaction,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use iw_domain::enums::{CloudPolicy, SecurityLevel};
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros};

use crate::contracts::{
    canonical_json, classify_intent, normalize_subject_filters, sha256_hex, subject_json,
    MemoryEventType, MemoryIntent, EVENT_ALGORITHM_VERSION, MEMORY_EVENT_ORIGIN,
};
use crate::outbox::{storage_error, MemoryOutbox, OutboxAppend};
use crate::settings::MemorySettings;
use crate::timezones::{format_utc_micros, parse_utc_micros, truncate_micros};

/// Maximum accepted `action_id`/`session_id` length (matches the DDL).
pub const MAX_IDENTIFIER_LENGTH: usize = 200;
/// Maximum accepted stored query length; longer text is refused, not truncated.
pub const MAX_QUERY_TEXT_LENGTH: usize = 2_000;
/// Default list page size.
pub const DEFAULT_LIST_LIMIT: u32 = 100;
/// Largest accepted list page size.
pub const MAX_LIST_LIMIT: u32 = 500;

/// `app_metadata` key holding the first behaviour-observation instant.
pub const OBSERVATION_STARTED_KEY: &str = "memory_observation_started_at";
/// Local key file used for burst fingerprints (and later suppression HMACs).
pub const SUPPRESSION_KEY_FILENAME: &str = "memory_suppression.key";

const KEY_BYTES: usize = 32;
const KEY_FILE_MAX_BYTES: u64 = 4_096;

const EVENT_COLUMNS: &str = "id, action_id, event_type, intent, subject_type, subject_id, \
     subject_json, session_id, occurred_at, is_counted, duplicate_of_event_id, \
     promotion_eligible, security_level, cloud_policy, algorithm_version";

const INSERT_SQL: &str = "INSERT INTO memory_events(\
     id, action_id, event_type, origin, intent, session_id, subject_type, subject_id, \
     subject_json, subject_hash, burst_fingerprint, occurred_at, captured_at, is_counted, \
     duplicate_of_event_id, promotion_eligible, security_level, cloud_policy, query_text, \
     algorithm_version, created_at\
     ) VALUES (\
     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
     ?19, ?20, ?21\
     )";

/// One explicit user action submitted by an entry point.
///
/// `occurred_at` defaults to the `now` passed to [`MemoryEventService::record`];
/// a replay may omit it and still be recognised as the same payload. `filters`
/// may only contain existing metadata identifiers -- a free-text subject is
/// never accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRequest {
    pub action_id: String,
    pub event_type: String,
    pub session_id: Option<String>,
    pub intent: Option<String>,
    pub filters: Vec<JsonMap>,
    pub query_text: Option<String>,
    pub occurred_at: Option<DateTime<Utc>>,
    pub promotion_eligible: Option<bool>,
    pub security_level: String,
    pub cloud_policy: String,
}

impl EventRequest {
    /// Start a request with the safe default security/cloud policy.
    #[must_use]
    pub fn new(action_id: impl Into<String>, event_type: impl Into<String>) -> Self {
        Self {
            action_id: action_id.into(),
            event_type: event_type.into(),
            session_id: None,
            intent: None,
            filters: Vec::new(),
            query_text: None,
            occurred_at: None,
            promotion_eligible: None,
            security_level: "normal".to_owned(),
            cloud_policy: "local_only".to_owned(),
        }
    }
}

/// Redacted event DTO: never contains `query_text` or `burst_fingerprint`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventDto {
    pub event_id: String,
    pub action_id: String,
    pub event_type: String,
    pub intent: String,
    pub subject_type: String,
    pub subject_id: Option<String>,
    pub subject: Vec<JsonMap>,
    pub session_id: Option<String>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub occurred_at: DateTime<Utc>,
    pub is_counted: bool,
    pub duplicate_of_event_id: Option<String>,
    pub promotion_eligible: bool,
    pub security_level: String,
    pub cloud_policy: String,
    pub algorithm_version: String,
}

/// Combined filters for [`MemoryEventService::list_events`].
#[derive(Debug, Clone, PartialEq)]
pub struct EventListQuery {
    pub intent: Option<String>,
    pub subject_hash: Option<String>,
    pub session_id: Option<String>,
    pub from_time: Option<DateTime<Utc>>,
    pub to_time: Option<DateTime<Utc>>,
    pub limit: u32,
}

impl Default for EventListQuery {
    fn default() -> Self {
        Self {
            intent: None,
            subject_hash: None,
            session_id: None,
            from_time: None,
            to_time: None,
            limit: DEFAULT_LIST_LIMIT,
        }
    }
}

/// One local HMAC key, its public fingerprint and the filename it lives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionKey {
    key: [u8; KEY_BYTES],
    key_id: String,
}

impl SuppressionKey {
    /// The raw 32-byte signing key (never logged or serialised).
    #[must_use]
    pub fn bytes(&self) -> &[u8; KEY_BYTES] {
        &self.key
    }

    /// Stable public fingerprint of the key (safe for diagnostics).
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
}

/// Record, replay, list, and expire desensitised behaviour events.
///
/// `data_dir` is the application data directory holding the local signing key;
/// the same keyed HMAC is used for the burst fingerprint so no plaintext query
/// needs to be compared or stored. The service never opens its own transaction:
/// `record`/`cleanup` run inside the caller's unit of work.
#[derive(Debug, Clone)]
pub struct MemoryEventService {
    data_dir: PathBuf,
}

impl MemoryEventService {
    /// Build a service rooted at the application data directory.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// The application data directory this service was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Record one explicit action; `None` while learning is disabled.
    ///
    /// Disabled learning is not an error: entry points call this
    /// unconditionally and skip the result. Nothing is written in that case,
    /// and the local HMAC key is not created.
    pub fn record(
        &self,
        tx: &Transaction<'_>,
        request: &EventRequest,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Option<EventDto>> {
        let now = truncate_micros(now);
        if !settings.demand_collection_enabled {
            return Ok(None);
        }
        let normalised = normalise(request, settings, now)?;
        if let Some(existing) = self.row_by_action(tx, &normalised.action_id)? {
            ensure_replay_matches(&existing, &normalised, request)?;
            return Ok(Some(existing.dto()));
        }
        let fingerprint = if normalised.session_id.is_some() {
            Some(self.burst_fingerprint(
                &normalised.event_type,
                &normalised.intent,
                &normalised.subject_json,
                Some(normalised.normalised_query.as_str()),
            )?)
        } else {
            None
        };
        let duplicate_of = match (&normalised.session_id, &fingerprint) {
            (Some(session_id), Some(fingerprint)) => {
                self.burst_duplicate(tx, &normalised, session_id, fingerprint, settings)?
            }
            _ => None,
        };
        let event_id = Uuid::now_v7().to_string();
        let occurred_at = ts_to_micros(normalised.occurred_at);
        let captured_at = ts_to_micros(now);
        let is_counted = i64::from(u8::from(duplicate_of.is_none()));
        tx.execute(
            INSERT_SQL,
            params![
                event_id,
                normalised.action_id,
                normalised.event_type,
                MEMORY_EVENT_ORIGIN,
                normalised.intent,
                normalised.session_id,
                normalised.subject_type,
                normalised.subject_id,
                normalised.subject_json,
                normalised.subject_hash,
                fingerprint,
                occurred_at,
                captured_at,
                is_counted,
                duplicate_of,
                i64::from(u8::from(normalised.promotion_eligible)),
                normalised.security_level,
                normalised.cloud_policy,
                normalised.store_query_text,
                EVENT_ALGORITHM_VERSION,
                captured_at,
            ],
        )
        .map_err(|error| storage_error("failed to record a memory event", &error))?;
        let mut watermark = Map::new();
        watermark.insert("event_id".to_owned(), Value::String(event_id.clone()));
        watermark.insert(
            "occurred_at".to_owned(),
            Value::String(format_utc_micros(normalised.occurred_at)),
        );
        let _ = MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "memory_event",
                aggregate_id: &event_id,
                operation: "recorded",
                payload: None,
                watermark: Some(&watermark),
            },
            now,
        )?;
        // First counted observation fixes the coverage watermark; the helper is
        // idempotent so a later enable does not move it.
        let _ = mark_observation_started(tx, now)?;
        let recorded = self
            .row_by_action(tx, &normalised.action_id)?
            .ok_or_else(|| IwError::internal("the recorded memory event disappeared"))?;
        Ok(Some(recorded.dto()))
    }

    /// Return the redacted DTO of an action, or `None`.
    pub fn find_by_action(&self, conn: &Connection, action_id: &str) -> Result<Option<EventDto>> {
        Ok(self
            .row_by_action(conn, action_id)?
            .map(|event| event.dto()))
    }

    /// List redacted events newest first inside the requested filters.
    pub fn list_events(&self, conn: &Connection, query: &EventListQuery) -> Result<Vec<EventDto>> {
        if query.limit == 0 || query.limit > MAX_LIST_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!("limit must be 1-{MAX_LIST_LIMIT}"),
            ));
        }
        let mut conditions: Vec<&str> = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();
        if let Some(intent) = &query.intent {
            let parsed = MemoryIntent::parse(intent)?;
            conditions.push("intent = ?");
            values.push(SqlValue::Text(parsed.as_str().to_owned()));
        }
        if let Some(subject_hash) = &query.subject_hash {
            if subject_hash.len() != 64 {
                return Err(IwError::validation(
                    "subject_hash",
                    "subject_hash must be a SHA-256 hex digest",
                ));
            }
            conditions.push("subject_hash = ?");
            values.push(SqlValue::Text(subject_hash.to_ascii_lowercase()));
        }
        if let Some(session_id) = &query.session_id {
            let cleaned = text_value(session_id, "session_id", MAX_IDENTIFIER_LENGTH)?;
            conditions.push("session_id = ?");
            values.push(SqlValue::Text(cleaned));
        }
        if let Some(from_time) = query.from_time {
            conditions.push("occurred_at >= ?");
            values.push(SqlValue::Integer(ts_to_micros(truncate_micros(from_time))));
        }
        if let Some(to_time) = query.to_time {
            conditions.push("occurred_at < ?");
            values.push(SqlValue::Integer(ts_to_micros(truncate_micros(to_time))));
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM memory_events{where_clause} \
             ORDER BY occurred_at DESC, created_at DESC, id DESC LIMIT ?"
        );
        values.push(SqlValue::Integer(i64::from(query.limit)));
        let mut statement = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare the event list query", &error))?;
        let rows = statement
            .query_map(params_from_iter(values), raw_event_row)
            .map_err(|error| storage_error("failed to list memory events", &error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| storage_error("failed to decode memory events", &error))?;
        rows.into_iter()
            .map(|raw| raw.into_event().map(|event| event.dto()))
            .collect()
    }

    /// Delete events older than `event_retention_days`; return the count.
    ///
    /// Only `memory_events` rows expire. Folded duplicates and event evidence
    /// links are removed by their foreign-key cascades; suppressions, items,
    /// entries and demand rows are never touched here.
    pub fn cleanup(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<usize> {
        let now = truncate_micros(now);
        let retention_micros = i64::from(settings.event_retention_days)
            .checked_mul(86_400_000_000)
            .ok_or_else(|| {
                IwError::validation(
                    "settings.event_retention_days",
                    "event retention is out of range",
                )
            })?;
        let cutoff = ts_to_micros(now)
            .checked_sub(retention_micros)
            .ok_or_else(|| {
                IwError::validation(
                    "settings.event_retention_days",
                    "event retention is out of range",
                )
            })?;
        let total = tx
            .query_row(
                "SELECT COUNT(*) FROM memory_events WHERE occurred_at < ?1",
                [cutoff],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| storage_error("failed to count expired memory events", &error))?;
        if total == 0 {
            return Ok(0);
        }
        tx.execute("DELETE FROM memory_events WHERE occurred_at < ?1", [cutoff])
            .map_err(|error| storage_error("failed to delete expired memory events", &error))?;
        Ok(usize::try_from(total).unwrap_or(0))
    }

    /// Return the keyed HMAC used to tell same-session actions apart.
    ///
    /// The canonical message covers the event type, the deterministic intent,
    /// the canonical subject, and the *normalised* query. The query itself is
    /// ephemeral: it is never part of the digest output and never persisted by
    /// this method.
    pub fn burst_fingerprint(
        &self,
        event_type: &str,
        intent: &str,
        subject_json: &str,
        query_text: Option<&str>,
    ) -> Result<String> {
        let event = MemoryEventType::parse(event_type)?;
        let intent = MemoryIntent::parse(intent)?;
        let subject = canonical_subject_json(subject_json)?;
        let query = normalise_query(query_text)?;
        let message = canonical_json(&json!({
            "event_type": event.as_str(),
            "intent": intent.as_str(),
            "subject_json": subject,
            "query": query,
        }))?;
        let key = load_or_create_suppression_key(&self.data_dir)?;
        Ok(hmac_sha256(key.bytes(), message.as_bytes()))
    }

    fn row_by_action(&self, conn: &Connection, action_id: &str) -> Result<Option<StoredEvent>> {
        let action_id = text_value(action_id, "action_id", MAX_IDENTIFIER_LENGTH)?;
        let sql = format!("SELECT {EVENT_COLUMNS} FROM memory_events WHERE action_id = ?1");
        let raw = conn
            .query_row(&sql, [action_id], raw_event_row)
            .optional()
            .map_err(|error| storage_error("failed to read a memory event", &error))?;
        match raw {
            Some(raw) => Ok(Some(raw.into_event()?)),
            None => Ok(None),
        }
    }

    fn burst_duplicate(
        &self,
        conn: &Connection,
        normalised: &NormalisedEvent,
        session_id: &str,
        fingerprint: &str,
        settings: &MemorySettings,
    ) -> Result<Option<String>> {
        let burst_micros = i64::from(settings.burst_seconds)
            .checked_mul(1_000_000)
            .ok_or_else(|| IwError::internal("burst window is out of range"))?;
        let earliest = ts_to_micros(normalised.occurred_at)
            .checked_sub(burst_micros)
            .ok_or_else(|| IwError::internal("burst window is out of range"))?;
        let row = conn
            .query_row(
                "SELECT id FROM memory_events \
                 WHERE session_id = ?1 AND event_type = ?2 AND intent = ?3 \
                 AND subject_hash = ?4 AND burst_fingerprint = ?5 \
                 AND occurred_at >= ?6 AND occurred_at <= ?7 \
                 ORDER BY occurred_at DESC, created_at DESC, id DESC LIMIT 1",
                params![
                    session_id,
                    normalised.event_type,
                    normalised.intent,
                    normalised.subject_hash,
                    fingerprint,
                    earliest,
                    ts_to_micros(normalised.occurred_at),
                ],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to look up a burst duplicate", &error))?;
        Ok(row)
    }
}

/// Return when behaviour learning was first enabled, if it ever was.
pub fn observation_started_at(conn: &Connection) -> Result<Option<DateTime<Utc>>> {
    let stored: Option<rusqlite::types::Value> = conn
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [OBSERVATION_STARTED_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read the observation watermark", &error))?;
    let Some(rusqlite::types::Value::Text(text)) = stored else {
        return Ok(None);
    };
    Ok(parse_utc_micros(&text).ok())
}

/// Record the first observation instant idempotently and return it.
pub fn mark_observation_started(tx: &Transaction<'_>, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    if let Some(existing) = observation_started_at(tx)? {
        return Ok(existing);
    }
    let now = truncate_micros(now);
    tx.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO NOTHING",
        params![OBSERVATION_STARTED_KEY, format_utc_micros(now)],
    )
    .map_err(|error| storage_error("failed to record the observation watermark", &error))?;
    observation_started_at(tx)?
        .ok_or_else(|| IwError::storage("failed to record the observation watermark"))
}

/// Read the local signing key or fail closed with a stable error.
pub fn read_suppression_key(data_dir: &Path) -> Result<SuppressionKey> {
    let path = data_dir.join(SUPPRESSION_KEY_FILENAME);
    let metadata = std::fs::metadata(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            suppression_key_error("the suppression signing key is missing")
        }
        _ => suppression_key_error("the suppression signing key cannot be inspected"),
    })?;
    if metadata.len() > KEY_FILE_MAX_BYTES {
        return Err(suppression_key_error(
            "the suppression signing key file is too large",
        ));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|_| suppression_key_error("the suppression signing key cannot be read"))?;
    let key = decode_hex_key(&text)
        .ok_or_else(|| suppression_key_error("the suppression signing key is invalid"))?;
    Ok(SuppressionKey {
        key,
        key_id: key_id_for(&key),
    })
}

/// Return the key, creating it atomically on first use.
///
/// A file that exists but is unusable is never overwritten: a replacement key
/// would silently un-suppress forgotten memories.
pub fn load_or_create_suppression_key(data_dir: &Path) -> Result<SuppressionKey> {
    match read_suppression_key(data_dir) {
        Ok(key) => return Ok(key),
        Err(error) => {
            if data_dir.join(SUPPRESSION_KEY_FILENAME).exists() {
                return Err(error);
            }
        }
    }
    let key = generate_key();
    write_key_atomic(&data_dir.join(SUPPRESSION_KEY_FILENAME), &key)?;
    Ok(SuppressionKey {
        key,
        key_id: key_id_for(&key),
    })
}

fn suppression_key_error(message: &str) -> IwError {
    IwError::new(ErrorCode::MemorySuppressionKeyMissing, message)
        .with_detail("key_file", SUPPRESSION_KEY_FILENAME)
}

fn generate_key() -> [u8; KEY_BYTES] {
    // Four UUIDv7 values provide OS randomness without an extra dependency;
    // hashing them yields a uniform 32-byte key.
    let mut material = [0_u8; 64];
    for chunk in material.chunks_mut(16) {
        let uuid = Uuid::now_v7();
        for (slot, byte) in chunk.iter_mut().zip(uuid.as_bytes()) {
            *slot = *byte;
        }
    }
    let digest = Sha256::digest(material);
    let mut key = [0_u8; KEY_BYTES];
    for (slot, byte) in key.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    key
}

fn write_key_atomic(path: &Path, key: &[u8; KEY_BYTES]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| {
            suppression_key_error("cannot create the directory for the suppression signing key")
        })?;
    }
    let temporary = path.with_file_name(format!(
        "{SUPPRESSION_KEY_FILENAME}.{}.tmp",
        Uuid::now_v7().simple()
    ));
    if write_key_file(&temporary, key).is_err() || std::fs::rename(&temporary, path).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(suppression_key_error(
            "cannot write the suppression signing key",
        ));
    }
    Ok(())
}

fn write_key_file(path: &Path, key: &[u8; KEY_BYTES]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(path)?;
    file.write_all(hex_encode(key).as_bytes())?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn decode_hex_key(text: &str) -> Option<[u8; KEY_BYTES]> {
    let raw = text.trim();
    let bytes = raw.as_bytes();
    if bytes.len() != KEY_BYTES * 2 {
        return None;
    }
    let mut key = [0_u8; KEY_BYTES];
    for (index, slot) in key.iter_mut().enumerate() {
        let high = hex_digit(bytes[index * 2])?;
        let low = hex_digit(bytes[index * 2 + 1])?;
        *slot = (high << 4) | low;
    }
    Some(key)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn key_id_for(key: &[u8; KEY_BYTES]) -> String {
    let digest = Sha256::digest(key);
    hex_encode(&digest).chars().take(16).collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Hex HMAC-SHA256 over `message` using the local key.
fn hmac_sha256(key: &[u8], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut key_block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        for (slot, byte) in key_block.iter_mut().zip(digest.iter()) {
            *slot = *byte;
        }
    } else {
        for (slot, byte) in key_block.iter_mut().zip(key.iter()) {
            *slot = *byte;
        }
    }
    let mut inner_pad = [0_u8; BLOCK];
    let mut outer_pad = [0_u8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] = key_block[index] ^ 0x36;
        outer_pad[index] = key_block[index] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    hex_encode(&outer.finalize())
}

fn serialize_utc_micros<S>(
    value: &DateTime<Utc>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&format_utc_micros(*value))
}

fn text_value(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > maximum {
        return Err(
            IwError::validation(field, format!("{field} must be 1-{maximum} characters"))
                .with_detail("maximum", maximum),
        );
    }
    if cleaned.chars().any(|character| (character as u32) < 0x20) {
        return Err(IwError::validation(
            field,
            format!("{field} must not contain control characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn optional_identifier(value: Option<&str>) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(value) => Ok(Some(text_value(
            value,
            "session_id",
            MAX_IDENTIFIER_LENGTH,
        )?)),
    }
}

/// Collapse whitespace of the ephemeral query (never logged or returned).
fn normalise_query(value: Option<&str>) -> Result<String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.chars().count() > MAX_QUERY_TEXT_LENGTH {
        return Err(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            format!("query_text must be at most {MAX_QUERY_TEXT_LENGTH} characters"),
        )
        .with_detail("field", "query_text")
        .with_detail("maximum", MAX_QUERY_TEXT_LENGTH));
    }
    Ok(cleaned)
}

fn canonical_subject_json(value: &str) -> Result<String> {
    let decoded: Value = serde_json::from_str(value).map_err(|_| {
        IwError::validation("subject_json", "stored subject_json is not valid JSON")
    })?;
    canonical_json(&decoded)
}

fn derive_subject(event_type: MemoryEventType, filters: &[JsonMap]) -> (String, Option<String>) {
    if filters.is_empty() {
        return match event_type {
            MemoryEventType::Search | MemoryEventType::Ask => ("unknown".to_owned(), None),
            _ => ("global".to_owned(), Some("global".to_owned())),
        };
    }
    const PRIORITY: [&str; 9] = [
        "item",
        "category",
        "tag",
        "primary_type",
        "source",
        "source_kind",
        "source_app",
        "storage_mode",
        "mime_type",
    ];
    for candidate in PRIORITY {
        if let Some(filter) = filters
            .iter()
            .find(|filter| filter.get("type").and_then(Value::as_str) == Some(candidate))
        {
            let value = filter
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_owned);
            return (candidate.to_owned(), value);
        }
    }
    ("unknown".to_owned(), None)
}

fn normalise(
    request: &EventRequest,
    settings: &MemorySettings,
    now: DateTime<Utc>,
) -> Result<NormalisedEvent> {
    let action_id = text_value(&request.action_id, "action_id", MAX_IDENTIFIER_LENGTH)?;
    let event = MemoryEventType::parse(&request.event_type)?;
    let intent = match &request.intent {
        Some(explicit) => MemoryIntent::parse(explicit)?,
        None => classify_intent(event),
    };
    let session_id = optional_identifier(request.session_id.as_deref())?;
    let normalised_filters = normalize_subject_filters(&request.filters)?;
    let encoded_subject = subject_json(&normalised_filters)?;
    let subject_hash = sha256_hex(&encoded_subject);
    let (subject_type, subject_id) = derive_subject(event, &normalised_filters);
    let occurred_at = truncate_micros(request.occurred_at.unwrap_or(now));
    let security = SecurityLevel::parse(&request.security_level, "security_level")?;
    if security == SecurityLevel::Secret {
        // A secret subject must never become behaviour evidence, not even a
        // redacted row: the intent/subject combination itself is sensitive.
        return Err(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            "secret events are never recorded as behaviour evidence",
        )
        .with_detail("field", "security_level"));
    }
    let cloud_policy = CloudPolicy::parse(&request.cloud_policy, "cloud_policy")?;
    let normalised_query = normalise_query(request.query_text.as_deref())?;
    let store_query_text = if settings.store_query_text && !normalised_query.is_empty() {
        Some(normalised_query.clone())
    } else {
        None
    };
    let (security_level, cloud_policy) = if store_query_text.is_some() {
        // Storing query text always forces the strictest local policy,
        // regardless of what the caller passed.
        ("private".to_owned(), "local_only".to_owned())
    } else {
        (
            security.as_str().to_owned(),
            cloud_policy.as_str().to_owned(),
        )
    };
    let promotion_eligible = if event == MemoryEventType::Open {
        // Opening an item is a supporting signal only: it never promotes a
        // demand, so the flag is fixed rather than caller-controlled.
        false
    } else {
        request.promotion_eligible.unwrap_or(true)
    };
    Ok(NormalisedEvent {
        action_id,
        event_type: event.as_str().to_owned(),
        intent: intent.as_str().to_owned(),
        session_id,
        subject_type,
        subject_id,
        subject_json: encoded_subject,
        subject_hash,
        occurred_at,
        security_level,
        cloud_policy,
        store_query_text,
        normalised_query,
        promotion_eligible,
    })
}

fn ensure_replay_matches(
    existing: &StoredEvent,
    normalised: &NormalisedEvent,
    request: &EventRequest,
) -> Result<()> {
    let stored_subject = canonical_subject_json(&existing.subject_json)?;
    let stored_occurred = format_utc_micros(existing.occurred_at);
    let replay_occurred = if request.occurred_at.is_some() {
        format_utc_micros(normalised.occurred_at)
    } else {
        stored_occurred.clone()
    };
    let mut differing: Vec<&'static str> = Vec::new();
    if existing.event_type != normalised.event_type {
        differing.push("event_type");
    }
    if existing.intent != normalised.intent {
        differing.push("intent");
    }
    if replay_occurred != stored_occurred {
        differing.push("occurred_at");
    }
    if existing.session_id != normalised.session_id {
        differing.push("session_id");
    }
    if existing.subject_id != normalised.subject_id {
        differing.push("subject_id");
    }
    if stored_subject != normalised.subject_json {
        differing.push("subject_json");
    }
    if existing.subject_type != normalised.subject_type {
        differing.push("subject_type");
    }
    if differing.is_empty() {
        return Ok(());
    }
    differing.sort_unstable();
    Err(IwError::new(
        ErrorCode::MemoryActionConflict,
        "the same action_id was replayed with a different payload",
    )
    .with_detail("action_id", normalised.action_id.clone())
    .with_detail("event_id", existing.event_id.clone())
    .with_detail("fields", json!(differing)))
}

struct NormalisedEvent {
    action_id: String,
    event_type: String,
    intent: String,
    session_id: Option<String>,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    subject_hash: String,
    occurred_at: DateTime<Utc>,
    security_level: String,
    cloud_policy: String,
    store_query_text: Option<String>,
    normalised_query: String,
    promotion_eligible: bool,
}

struct StoredEvent {
    event_id: String,
    action_id: String,
    event_type: String,
    intent: String,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    session_id: Option<String>,
    occurred_at: DateTime<Utc>,
    is_counted: bool,
    duplicate_of_event_id: Option<String>,
    promotion_eligible: bool,
    security_level: String,
    cloud_policy: String,
    algorithm_version: String,
}

impl StoredEvent {
    fn dto(&self) -> EventDto {
        EventDto {
            event_id: self.event_id.clone(),
            action_id: self.action_id.clone(),
            event_type: self.event_type.clone(),
            intent: self.intent.clone(),
            subject_type: self.subject_type.clone(),
            subject_id: self.subject_id.clone(),
            subject: decode_subject(&self.subject_json),
            session_id: self.session_id.clone(),
            occurred_at: self.occurred_at,
            is_counted: self.is_counted,
            duplicate_of_event_id: self.duplicate_of_event_id.clone(),
            promotion_eligible: self.promotion_eligible,
            security_level: self.security_level.clone(),
            cloud_policy: self.cloud_policy.clone(),
            algorithm_version: self.algorithm_version.clone(),
        }
    }
}

fn decode_subject(value: &str) -> Vec<JsonMap> {
    match serde_json::from_str::<Value>(value) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

struct RawEventRow {
    id: String,
    action_id: String,
    event_type: String,
    intent: String,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    session_id: Option<String>,
    occurred_at: i64,
    is_counted: i64,
    duplicate_of_event_id: Option<String>,
    promotion_eligible: i64,
    security_level: String,
    cloud_policy: String,
    algorithm_version: String,
}

fn raw_event_row(row: &Row<'_>) -> rusqlite::Result<RawEventRow> {
    Ok(RawEventRow {
        id: row.get(0)?,
        action_id: row.get(1)?,
        event_type: row.get(2)?,
        intent: row.get(3)?,
        subject_type: row.get(4)?,
        subject_id: row.get(5)?,
        subject_json: row.get(6)?,
        session_id: row.get(7)?,
        occurred_at: row.get(8)?,
        is_counted: row.get(9)?,
        duplicate_of_event_id: row.get(10)?,
        promotion_eligible: row.get(11)?,
        security_level: row.get(12)?,
        cloud_policy: row.get(13)?,
        algorithm_version: row.get(14)?,
    })
}

impl RawEventRow {
    fn into_event(self) -> Result<StoredEvent> {
        Ok(StoredEvent {
            event_id: self.id,
            action_id: self.action_id,
            event_type: self.event_type,
            intent: self.intent,
            subject_type: self.subject_type,
            subject_id: self.subject_id,
            subject_json: self.subject_json,
            session_id: self.session_id,
            occurred_at: ts_from_micros(self.occurred_at)?,
            is_counted: self.is_counted != 0,
            duplicate_of_event_id: self.duplicate_of_event_id,
            promotion_eligible: self.promotion_eligible != 0,
            security_level: self.security_level,
            cloud_policy: self.cloud_policy,
            algorithm_version: self.algorithm_version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_vectors() {
        // RFC 4231 test case 1.
        let key = [0x0b_u8; 20];
        assert_eq!(
            hmac_sha256(&key, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // RFC 4231 test case 2.
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn hex_keys_round_trip_and_reject_malformed_text() {
        let key = generate_key();
        assert_eq!(decode_hex_key(&hex_encode(&key)).expect("valid key"), key);
        assert!(decode_hex_key("not-hex").is_none());
        assert!(decode_hex_key(&"z".repeat(64)).is_none());
        assert_eq!(key_id_for(&key).len(), 16);
    }

    #[test]
    fn derived_subjects_follow_the_python_priority_rules() {
        let mut category = Map::new();
        category.insert("type".to_owned(), Value::String("category".to_owned()));
        category.insert("value".to_owned(), Value::String("contract".to_owned()));
        let mut tag = Map::new();
        tag.insert("type".to_owned(), Value::String("tag".to_owned()));
        tag.insert("value".to_owned(), Value::String("work".to_owned()));
        let (kind, value) = derive_subject(MemoryEventType::Search, &[tag, category]);
        assert_eq!(kind, "category");
        assert_eq!(value.as_deref(), Some("contract"));
        assert_eq!(
            derive_subject(MemoryEventType::Search, &[]),
            ("unknown".to_owned(), None)
        );
        assert_eq!(
            derive_subject(MemoryEventType::Capture, &[]),
            ("global".to_owned(), Some("global".to_owned()))
        );
    }
}
