//! Persisted Agent conversation history over the existing schema tables.
//!
//! The desktop Agent keeps a local, append-only transcript per conversation:
//! the user turn is written synchronously before a streaming run starts, and
//! the agent turn is written when the run finishes, is cancelled or fails.
//! History never leaves the machine and is never part of retrieval, the vector
//! index or the model context -- this module only touches `agent_sessions` and
//! `agent_messages` (created by the storage schema, never migrated here).
//!
//! ## Contract rules
//!
//! * a session id is trimmed and must match `^[A-Za-z0-9._:-]{1,200}$` (the
//!   desktop generates `session-<uuid>`, core generates `agent-<uuid>`);
//! * the title is the first user question, whitespace-collapsed and truncated
//!   to 60 Unicode code points (never UTF-8 bytes, so CJK titles cannot be cut
//!   into an invalid sequence); an empty question is rejected;
//! * messages are ordered by an integer `sequence` allocated as
//!   `MAX(sequence) + 1` inside the caller's write transaction, so concurrent
//!   workers can never duplicate a position (`UNIQUE(session_id, sequence)`);
//! * `citations` is stored as a compact JSON array of the core's snake_case
//!   citation objects; corrupt stored JSON is a `storage_error`, never silent
//!   data loss;
//! * each append also refreshes the session's `updated_at`; reads never touch
//!   it;
//! * timestamps are stored as UTC microseconds through
//!   [`iw_storage::db::ts_to_micros`] and leave as RFC 3339 with microseconds
//!   and a `+00:00` offset ([`format_timestamp`]);
//! * the repository functions take the caller's [`Transaction`] for writes and
//!   [`Connection`] for reads, so core can compose `ensure_session` with the
//!   user-message append in one transaction.
//!
//! ## Streaming run composition
//!
//! [`start_streaming_history`] persists the session and user turn in one
//! transaction; a failure is returned to the caller, which must not start the
//! run. [`finish_streaming_history`] appends the terminal agent turn and is
//! deliberately best effort (returns whether it was stored, never an error):
//! core calls it *before* publishing the run result, so a client that observes
//! `done == true` already sees the transcript and a history failure can never
//! lose the result.
//!
//! Ordinary `agent_ask` (non-streaming) does not write history; only streaming
//! runs do.

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use iw_domain::models::JsonMap;
use iw_domain::{IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros, Db};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde_json::{json, Value};
use uuid::Uuid;

/// Longest persisted title, in Unicode code points (matches Python).
pub const MAX_SESSION_TITLE_LENGTH: usize = 60;
/// Longest accepted session id, in characters.
pub const MAX_SESSION_ID_LENGTH: usize = 200;
/// Page size used when a caller does not choose one (matches Python).
pub const DEFAULT_SESSION_LIMIT: u32 = 30;
/// Largest page [`list_sessions_page`] accepts.
pub const MAX_SESSION_LIMIT: u32 = 100;

const SESSION_COLUMNS: &str = "s.session_id, s.title, s.created_at, s.updated_at, \
     (SELECT COUNT(*) FROM agent_messages m WHERE m.session_id = s.session_id) AS message_count";
const MESSAGE_COLUMNS: &str =
    "id, session_id, sequence, role, content, status, mode, steps, citations, presentation_json, created_at";

/// One stored conversation summary (the list row shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionSummary {
    pub session_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub message_count: u64,
}

impl AgentSessionSummary {
    /// JSON-safe representation (timestamps as RFC 3339 with microseconds).
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "title": self.title,
            "created_at": format_timestamp(self.created_at),
            "updated_at": format_timestamp(self.updated_at),
            "message_count": self.message_count,
        })
    }
}

/// One page of conversation summaries plus the total session count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionList {
    pub sessions: Vec<AgentSessionSummary>,
    pub total: u64,
}

impl AgentSessionList {
    /// JSON-safe representation of the whole page.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "sessions": self
                .sessions
                .iter()
                .map(AgentSessionSummary::to_json)
                .collect::<Vec<_>>(),
            "total": self.total,
        })
    }
}

/// One stored conversation turn.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionMessage {
    pub id: String,
    pub role: AgentMessageRole,
    pub content: String,
    pub status: Option<String>,
    pub mode: Option<String>,
    pub steps: Option<u32>,
    pub citations: Vec<JsonMap>,
    pub presentation: Option<Value>,
    pub created_at: DateTime<Utc>,
}

impl AgentSessionMessage {
    /// JSON-safe representation (timestamps as RFC 3339 with microseconds).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "id": self.id,
            "role": self.role.as_str(),
            "content": self.content,
            "status": self.status,
            "mode": self.mode,
            "steps": self.steps,
            "citations": self
                .citations
                .iter()
                .cloned()
                .map(Value::Object)
                .collect::<Vec<_>>(),
            "created_at": format_timestamp(self.created_at),
        });
        if let Some(presentation) = &self.presentation {
            if let Some(map) = obj.as_object_mut() {
                map.insert("presentation".to_owned(), presentation.clone());
            }
        }
        obj
    }
}

/// One stored conversation with its messages in sequence order.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionDetail {
    pub session_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub messages: Vec<AgentSessionMessage>,
}

impl AgentSessionDetail {
    /// JSON-safe representation (timestamps as RFC 3339 with microseconds).
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "title": self.title,
            "created_at": format_timestamp(self.created_at),
            "updated_at": format_timestamp(self.updated_at),
            "messages": self
                .messages
                .iter()
                .map(AgentSessionMessage::to_json)
                .collect::<Vec<_>>(),
        })
    }
}

/// Closed set of persisted transcript roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentMessageRole {
    User,
    Agent,
}

impl AgentMessageRole {
    /// The persisted wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }

    /// Parse the persisted wire value; no trimming, exactly `user` or `agent`.
    ///
    /// # Errors
    ///
    /// `validation_error` with `field = role` for any other value.
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            _ => Err(IwError::validation(
                "role",
                "role must be either 'user' or 'agent'",
            )),
        }
    }
}

impl fmt::Display for AgentMessageRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Optional columns of one appended message.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentMessageFields<'a> {
    /// Terminal run status for an agent turn (`answered`, `cancelled`, ...).
    pub status: Option<&'a str>,
    /// Run mode for an agent turn (`auto`, `llm`, `deterministic`).
    pub mode: Option<&'a str>,
    /// Steps performed by the run (agent turn only).
    pub steps: Option<u32>,
    /// Core citations (snake_case objects); stored as a JSON array.
    pub citations: &'a [JsonMap],
    /// Optional structured/sandboxed rich presentation JSON snapshot.
    pub presentation: Option<&'a Value>,
}

impl<'a> AgentMessageFields<'a> {
    /// Empty fields: a plain user turn.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the terminal run status.
    #[must_use]
    pub fn with_status(mut self, status: &'a str) -> Self {
        self.status = Some(status);
        self
    }

    /// Set the run mode.
    #[must_use]
    pub fn with_mode(mut self, mode: &'a str) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Set the step count.
    #[must_use]
    pub fn with_steps(mut self, steps: u32) -> Self {
        self.steps = Some(steps);
        self
    }

    /// Set the citations.
    #[must_use]
    pub fn with_citations(mut self, citations: &'a [JsonMap]) -> Self {
        self.citations = citations;
        self
    }

    /// Set the optional rich presentation payload.
    #[must_use]
    pub fn with_presentation(mut self, presentation: &'a Value) -> Self {
        self.presentation = Some(presentation);
        self
    }
}

/// Terminal agent turn of one streaming run (completion, cancellation or
/// failure); written best effort by [`finish_streaming_history`].
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentTurn<'a> {
    /// Partial or final answer text (`""` for an unavailable model).
    pub content: &'a str,
    /// Terminal status (`answered`, `no_answer`, `cancelled`, ...).
    pub status: Option<&'a str>,
    /// Run mode.
    pub mode: Option<&'a str>,
    /// Steps performed.
    pub steps: Option<u32>,
    /// Citations produced by the run.
    pub citations: &'a [JsonMap],
    /// Optional rich presentation payload emitted by the run.
    pub presentation: Option<&'a Value>,
}

impl<'a> AgentTurn<'a> {
    /// A turn with only its content.
    #[must_use]
    pub fn new(content: &'a str) -> Self {
        Self {
            content,
            ..Self::default()
        }
    }

    /// Set the terminal status.
    #[must_use]
    pub fn with_status(mut self, status: &'a str) -> Self {
        self.status = Some(status);
        self
    }

    /// Set the run mode.
    #[must_use]
    pub fn with_mode(mut self, mode: &'a str) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Set the step count.
    #[must_use]
    pub fn with_steps(mut self, steps: u32) -> Self {
        self.steps = Some(steps);
        self
    }

    /// Set the citations.
    #[must_use]
    pub fn with_citations(mut self, citations: &'a [JsonMap]) -> Self {
        self.citations = citations;
        self
    }

    /// Set the optional rich presentation payload.
    #[must_use]
    pub fn with_presentation(mut self, presentation: &'a Value) -> Self {
        self.presentation = Some(presentation);
        self
    }
}

/// Format a stored timestamp as RFC 3339 with microsecond precision.
///
/// `to_rfc3339_opts(..., false)` keeps the numeric `+00:00` offset, which is the
/// shape the Python core and the desktop contract use (never a `Z` suffix).
#[must_use]
pub fn format_timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, false)
}

// ----------------------------------------------------------------------
// Validation helpers
// ----------------------------------------------------------------------

/// Validate and trim a persisted session id.
///
/// # Errors
///
/// `validation_error` with `field = session_id` for an empty, over-long or
/// wrongly shaped id. Validation happens before any SQL runs.
pub fn normalize_session_id(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "session_id",
            "session_id must not be empty",
        ));
    }
    if cleaned.chars().count() > MAX_SESSION_ID_LENGTH {
        return Err(IwError::validation(
            "session_id",
            format!("session_id must be at most {MAX_SESSION_ID_LENGTH} characters"),
        ));
    }
    if !cleaned.chars().all(is_session_id_character) {
        return Err(IwError::validation(
            "session_id",
            "session_id may only contain A-Z, a-z, 0-9, '.', '_', ':' and '-'",
        ));
    }
    Ok(cleaned.to_owned())
}

fn is_session_id_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | ':' | '-')
}

/// Collapse whitespace and truncate `text` to
/// [`MAX_SESSION_TITLE_LENGTH`] Unicode code points.
///
/// A trailing combining mark is dropped after the cut so the clipped title still
/// renders cleanly; other combining marks outside the standard combining blocks
/// are kept verbatim.
#[must_use]
pub fn truncate_title(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut characters: Vec<char> = collapsed.chars().collect();
    if characters.len() <= MAX_SESSION_TITLE_LENGTH {
        return collapsed;
    }
    characters.truncate(MAX_SESSION_TITLE_LENGTH);
    while matches!(characters.last(), Some(last) if last.is_whitespace() || is_combining_mark(*last))
    {
        characters.pop();
    }
    if characters.is_empty() {
        return collapsed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    }
    characters.into_iter().collect()
}

fn is_combining_mark(character: char) -> bool {
    matches!(
        character as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0x3099..=0x309A
            | 0xFE20..=0xFE2F
    )
}

fn truncate_to_micros(now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    ts_from_micros(ts_to_micros(now))
}

// ----------------------------------------------------------------------
// Writes (inside the caller's transaction)
// ----------------------------------------------------------------------

/// Create the session row if it does not exist yet; never rename it.
///
/// The stored title comes from the first user question, so a second question in
/// the same conversation keeps the original title. The row is created inside
/// the caller's transaction; a later failure in the same transaction rolls the
/// session back with it.
///
/// # Errors
///
/// `validation_error` for an invalid session id or an empty title;
/// `storage_error` when SQLite fails.
pub fn ensure_session(
    transaction: &Transaction<'_>,
    session_id: &str,
    title: &str,
    now: DateTime<Utc>,
) -> Result<AgentSessionSummary> {
    let session_id = normalize_session_id(session_id)?;
    let title = truncate_title(title);
    if title.is_empty() {
        return Err(IwError::validation("title", "title must not be empty"));
    }
    let now = truncate_to_micros(now)?;
    let stamp = ts_to_micros(now);
    transaction
        .execute(
            "INSERT INTO agent_sessions(session_id, title, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(session_id) DO NOTHING",
            params![session_id, title, stamp, stamp],
        )
        .map_err(|error| storage_error("failed to write the agent session", &error))?;
    let row = transaction
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM agent_sessions s WHERE s.session_id = ?1"),
            [&session_id],
            map_session_row,
        )
        .map_err(|error| storage_error("failed to read the agent session", &error))?;
    row.into_summary()
}

/// Append one conversation turn and refresh the session timestamp.
///
/// The sequence is `MAX(sequence) + 1` for the session inside the caller's
/// write transaction; the unique constraint is the final guard against a
/// duplicated position. Validation happens before any SQL runs.
///
/// # Errors
///
/// `validation_error` for an invalid session id, role or citations;
/// `agent_session_not_found` when the session does not exist; `storage_error`
/// when SQLite fails.
pub fn append_message(
    transaction: &Transaction<'_>,
    session_id: &str,
    role: AgentMessageRole,
    content: &str,
    fields: &AgentMessageFields<'_>,
    now: DateTime<Utc>,
) -> Result<AgentSessionMessage> {
    let session_id = normalize_session_id(session_id)?;
    let citations_json = encode_citations(fields.citations)?;
    let presentation_json = encode_presentation(fields.presentation)?;
    let now = truncate_to_micros(now)?;
    let stamp = ts_to_micros(now);

    let existing: Option<String> = transaction
        .query_row(
            "SELECT session_id FROM agent_sessions WHERE session_id = ?1",
            [&session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read the agent session", &error))?;
    if existing.is_none() {
        return Err(IwError::agent_session_not_found(&session_id));
    }

    let next_sequence: i64 = transaction
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM agent_messages \
             WHERE session_id = ?1",
            [&session_id],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to allocate the agent message sequence", &error))?;
    let message_id = Uuid::now_v7().to_string();
    let steps = fields.steps.map(i64::from);
    transaction
        .execute(
            "INSERT INTO agent_messages(\
             id, session_id, sequence, role, content, status, mode, steps, citations, presentation_json, created_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                message_id,
                session_id,
                next_sequence,
                role.as_str(),
                content,
                fields.status,
                fields.mode,
                steps,
                citations_json,
                presentation_json,
                stamp,
            ],
        )
        .map_err(|error| storage_error("failed to write the agent message", &error))?;
    transaction
        .execute(
            "UPDATE agent_sessions SET updated_at = ?1 WHERE session_id = ?2",
            params![stamp, session_id],
        )
        .map_err(|error| storage_error("failed to update the agent session", &error))?;

    Ok(AgentSessionMessage {
        id: message_id,
        role,
        content: content.to_owned(),
        status: fields.status.map(ToOwned::to_owned),
        mode: fields.mode.map(ToOwned::to_owned),
        steps: fields.steps,
        citations: fields.citations.to_vec(),
        presentation: fields.presentation.cloned(),
        created_at: now,
    })
}

// ----------------------------------------------------------------------
// Reads
// ----------------------------------------------------------------------

/// Return the default page (30 sessions, offset 0) of conversation summaries.
///
/// # Errors
///
/// `storage_error` when SQLite fails.
pub fn list_sessions(connection: &Connection) -> Result<AgentSessionList> {
    list_sessions_page(connection, DEFAULT_SESSION_LIMIT, 0)
}

/// Return one page of conversation summaries plus the total session count.
///
/// Ordering is `updated_at DESC, session_id DESC` as fixed by the contract; the
/// message count is computed per row so a page never needs a second query per
/// session.
///
/// # Errors
///
/// `validation_error` when `limit` is outside 1–100; `storage_error` when
/// SQLite fails.
pub fn list_sessions_page(
    connection: &Connection,
    limit: u32,
    offset: u32,
) -> Result<AgentSessionList> {
    if !(1..=MAX_SESSION_LIMIT).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be an integer between 1 and {MAX_SESSION_LIMIT}"),
        )
        .with_detail("max", MAX_SESSION_LIMIT));
    }
    let mut statement = connection
        .prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM agent_sessions s \
             ORDER BY s.updated_at DESC, s.session_id DESC LIMIT ?1 OFFSET ?2"
        ))
        .map_err(|error| storage_error("failed to prepare the agent session page", &error))?;
    let rows = statement
        .query_map(
            params![i64::from(limit), i64::from(offset)],
            map_session_row,
        )
        .map_err(|error| storage_error("failed to read the agent session page", &error))?;
    let mut sessions = Vec::new();
    for row in rows {
        sessions.push(
            row.map_err(|error| storage_error("failed to read the agent session page", &error))?
                .into_summary()?,
        );
    }
    let total: i64 = connection
        .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
        .map_err(|error| storage_error("failed to count the agent sessions", &error))?;
    Ok(AgentSessionList {
        sessions,
        total: count_to_u64(total, "agent session count")?,
    })
}

/// Return one conversation with its messages in sequence order.
///
/// Read-only: it never touches `updated_at`.
///
/// # Errors
///
/// `validation_error` for an invalid session id; `agent_session_not_found` for
/// an unknown session; `storage_error` for SQLite or stored-JSON corruption.
pub fn get_session(connection: &Connection, session_id: &str) -> Result<AgentSessionDetail> {
    let session_id = normalize_session_id(session_id)?;
    let session: Option<RawSessionRow> = connection
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM agent_sessions s WHERE s.session_id = ?1"),
            [&session_id],
            map_session_row,
        )
        .optional()
        .map_err(|error| storage_error("failed to read the agent session", &error))?;
    let Some(session) = session else {
        return Err(IwError::agent_session_not_found(&session_id));
    };
    let summary = session.into_summary()?;
    let mut statement = connection
        .prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM agent_messages \
             WHERE session_id = ?1 ORDER BY sequence ASC"
        ))
        .map_err(|error| storage_error("failed to prepare the agent messages", &error))?;
    let rows = statement
        .query_map([&session_id], map_message_row)
        .map_err(|error| storage_error("failed to read the agent messages", &error))?;
    let mut messages = Vec::new();
    for row in rows {
        messages.push(
            row.map_err(|error| storage_error("failed to read the agent messages", &error))?
                .into_message()?,
        );
    }
    Ok(AgentSessionDetail {
        session_id: summary.session_id,
        title: summary.title,
        created_at: summary.created_at,
        updated_at: summary.updated_at,
        messages,
    })
}

/// The newest `limit` messages of one session, in ascending sequence order.
///
/// This is the read seam the core uses to put earlier conversation turns into
/// the model context of the next run. It is deliberately more forgiving than
/// [`get_session`]: `limit == 0` and an unknown session both return an empty
/// list instead of an error, so context injection can never fail a run. It is
/// read-only (it never touches `updated_at`) and an invalid session id is still
/// the ordinary `validation_error` of [`normalize_session_id`].
///
/// # Errors
///
/// `validation_error` for an invalid session id; `storage_error` when SQLite or
/// the stored rows fail to decode.
pub fn recent_messages(
    connection: &Connection,
    session_id: &str,
    limit: usize,
) -> Result<Vec<AgentSessionMessage>> {
    let session_id = normalize_session_id(session_id)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    // `LIMIT` is an i64 in SQLite; a caller asking for more rows than that can
    // only ever receive the whole session, so clamping is lossless.
    let bound = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut statement = connection
        .prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM agent_messages \
             WHERE session_id = ?1 ORDER BY sequence DESC LIMIT ?2"
        ))
        .map_err(|error| storage_error("failed to prepare the recent agent messages", &error))?;
    let rows = statement
        .query_map(params![session_id, bound], map_message_row)
        .map_err(|error| storage_error("failed to read the recent agent messages", &error))?;
    let mut messages = Vec::with_capacity(limit.min(64));
    for row in rows {
        messages.push(
            row.map_err(|error| storage_error("failed to read the recent agent messages", &error))?
                .into_message()?,
        );
    }
    // The query walked backwards to stay index-friendly; the contract returns
    // the newest page in the transcript's own ascending order.
    messages.reverse();
    Ok(messages)
}

// ----------------------------------------------------------------------
// Streaming-run composition helpers (owned by core)
// ----------------------------------------------------------------------

/// Persist the session (first turn only) and the user question in one
/// transaction before a streaming worker starts.
///
/// The question is trimmed; an empty question is rejected. A failure rolls back
/// the session insert too, so a run that fails to record its user turn leaves
/// no half-created conversation behind and the caller must not start the run.
///
/// # Errors
///
/// `validation_error` for an invalid session id or empty question;
/// `storage_error` when SQLite fails.
pub fn start_streaming_history(
    db: &Db,
    session_id: &str,
    question: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    let question = question.trim();
    db.write(|transaction| {
        ensure_session(transaction, session_id, question, now)?;
        append_message(
            transaction,
            session_id,
            AgentMessageRole::User,
            question,
            &AgentMessageFields::default(),
            now,
        )?;
        Ok(())
    })
}

/// Best-effort append of the terminal agent turn of a streaming run.
///
/// Called by core *before* publishing the run result. Every failure (unknown
/// session, closed database, full disk) is swallowed and reported as `false`,
/// so history can never lose a run result; the caller must publish `done`
/// regardless. Empty content is stored as `""` (an `llm_unavailable` turn).
#[must_use]
pub fn finish_streaming_history(
    db: &Db,
    session_id: &str,
    turn: &AgentTurn<'_>,
    now: DateTime<Utc>,
) -> bool {
    let fields = AgentMessageFields {
        status: turn.status,
        mode: turn.mode,
        steps: turn.steps,
        citations: turn.citations,
        presentation: turn.presentation,
    };
    db.write(|transaction| {
        append_message(
            transaction,
            session_id,
            AgentMessageRole::Agent,
            turn.content,
            &fields,
            now,
        )?;
        Ok(())
    })
    .is_ok()
}

// ----------------------------------------------------------------------
// Row mapping
// ----------------------------------------------------------------------

struct RawSessionRow {
    session_id: String,
    title: String,
    created_at: i64,
    updated_at: i64,
    message_count: i64,
}

impl RawSessionRow {
    fn into_summary(self) -> Result<AgentSessionSummary> {
        Ok(AgentSessionSummary {
            session_id: self.session_id,
            title: self.title,
            created_at: ts_from_micros(self.created_at)?,
            updated_at: ts_from_micros(self.updated_at)?,
            message_count: count_to_u64(self.message_count, "agent message count")?,
        })
    }
}

struct RawMessageRow {
    id: String,
    role: String,
    content: String,
    status: Option<String>,
    mode: Option<String>,
    steps: Option<i64>,
    citations: String,
    presentation_json: Option<String>,
    created_at: i64,
}

impl RawMessageRow {
    fn into_message(self) -> Result<AgentSessionMessage> {
        let role = AgentMessageRole::parse(&self.role)
            .map_err(|_| IwError::storage("agent_messages row has an invalid role"))?;
        let steps = match self.steps {
            None => None,
            Some(raw) => Some(u32::try_from(raw).map_err(|_| {
                IwError::storage("agent_messages row has an out-of-range step count")
            })?),
        };
        Ok(AgentSessionMessage {
            id: self.id,
            role,
            content: self.content,
            status: self.status,
            mode: self.mode,
            steps,
            citations: decode_citations(&self.citations)?,
            presentation: decode_presentation(self.presentation_json.as_deref())?,
            created_at: ts_from_micros(self.created_at)?,
        })
    }
}

fn map_session_row(row: &Row<'_>) -> rusqlite::Result<RawSessionRow> {
    Ok(RawSessionRow {
        session_id: row.get(0)?,
        title: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        message_count: row.get(4)?,
    })
}

fn map_message_row(row: &Row<'_>) -> rusqlite::Result<RawMessageRow> {
    Ok(RawMessageRow {
        id: row.get(0)?,
        role: row.get(3)?,
        content: row.get(4)?,
        status: row.get(5)?,
        mode: row.get(6)?,
        steps: row.get(7)?,
        citations: row.get(8)?,
        presentation_json: row.get(9)?,
        created_at: row.get(10)?,
    })
}

// ----------------------------------------------------------------------
// Small helpers
// ----------------------------------------------------------------------

fn encode_presentation(presentation: Option<&Value>) -> Result<Option<String>> {
    let Some(value) = presentation else {
        return Ok(None);
    };
    if !value.is_object() {
        return Err(IwError::validation(
            "presentation",
            "presentation must be a JSON object",
        ));
    }
    serde_json::to_string(value).map(Some).map_err(|_| {
        IwError::validation(
            "presentation",
            "presentation must be JSON-serialisable",
        )
    })
}

fn decode_presentation(raw: Option<&str>) -> Result<Option<Value>> {
    let Some(text) = raw else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let decoded: Value = serde_json::from_str(text).map_err(|_| {
        IwError::storage("stored agent_messages.presentation_json is not valid JSON")
            .with_detail("field", "agent_messages.presentation_json")
    })?;
    if !decoded.is_object() {
        return Err(IwError::storage(
            "stored agent_messages.presentation_json must be a JSON object",
        )
        .with_detail("field", "agent_messages.presentation_json"));
    }
    Ok(Some(decoded))
}

fn encode_citations(citations: &[JsonMap]) -> Result<String> {
    let value = Value::Array(
        citations
            .iter()
            .cloned()
            .map(Value::Object)
            .collect::<Vec<_>>(),
    );
    serde_json::to_string(&value).map_err(|_| {
        IwError::validation(
            "citations",
            "citations must contain only JSON-serialisable values",
        )
    })
}

fn decode_citations(raw: &str) -> Result<Vec<JsonMap>> {
    let decoded: Value = serde_json::from_str(raw).map_err(|_| {
        IwError::storage("stored agent_messages.citations is not valid JSON")
            .with_detail("field", "agent_messages.citations")
    })?;
    let Value::Array(items) = decoded else {
        return Err(
            IwError::storage("stored agent_messages.citations is not a JSON array")
                .with_detail("field", "agent_messages.citations"),
        );
    };
    let mut citations = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(object) = item else {
            return Err(IwError::storage(
                "stored agent_messages.citations contains a non-object entry",
            )
            .with_detail("field", "agent_messages.citations"));
        };
        citations.push(object);
    }
    Ok(citations)
}

fn count_to_u64(value: i64, what: &str) -> Result<u64> {
    u64::try_from(value).map_err(|_| IwError::storage(format!("{what} is out of range")))
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_a_closed_wire_enum() {
        assert_eq!(
            AgentMessageRole::parse("user").expect("user").as_str(),
            "user"
        );
        assert_eq!(
            AgentMessageRole::parse("agent").expect("agent").as_str(),
            "agent"
        );
        for invalid in ["system", "User", " user", ""] {
            let error = AgentMessageRole::parse(invalid).expect_err(invalid);
            assert_eq!(
                error.details().get("field").and_then(Value::as_str),
                Some("role")
            );
        }
    }

    #[test]
    fn titles_collapse_whitespace_and_clip_by_code_points() {
        assert_eq!(truncate_title("  周报\n\n 预算  "), "周报 预算");
        assert_eq!(truncate_title(""), "");
        let cjk = "预".repeat(MAX_SESSION_TITLE_LENGTH);
        assert_eq!(truncate_title(&cjk), cjk);
        let clipped = truncate_title(&"预".repeat(MAX_SESSION_TITLE_LENGTH + 10));
        assert_eq!(clipped.chars().count(), MAX_SESSION_TITLE_LENGTH);
        let emoji = truncate_title(&"😀".repeat(80));
        assert_eq!(emoji.chars().count(), MAX_SESSION_TITLE_LENGTH);
        let combining = truncate_title(&"e\u{301}".repeat(80));
        assert!(combining.ends_with('e'));
        assert_ne!(combining.chars().last(), Some('\u{301}'));
    }

    #[test]
    fn session_ids_are_trimmed_and_shape_checked() {
        assert_eq!(
            normalize_session_id("  agent-123  ").expect("trim"),
            "agent-123"
        );
        for invalid in ["", "   ", "bad id", "会话", &"x".repeat(201)] {
            let error = normalize_session_id(invalid).expect_err(invalid);
            assert_eq!(
                error.details().get("field").and_then(Value::as_str),
                Some("session_id")
            );
        }
    }

    #[test]
    fn timestamps_are_rfc3339_with_microseconds_and_utc_offset() {
        let value = DateTime::from_timestamp(1_800_000_000, 123_456_000).expect("timestamp");
        assert_eq!(format_timestamp(value), "2027-01-15T08:00:00.123456+00:00");
    }

    #[test]
    fn citations_are_compact_json_and_corruption_is_loud() {
        let mut citation = JsonMap::new();
        citation.insert("title".to_owned(), Value::String("预算".to_owned()));
        let encoded = encode_citations(&[citation.clone()]).expect("encode");
        assert_eq!(decode_citations(&encoded).expect("decode"), vec![citation]);
        let error = decode_citations("not json").expect_err("corrupt");
        assert_eq!(error.code(), iw_domain::ErrorCode::StorageError);
        assert!(decode_citations("{}").is_err());
        assert!(decode_citations("[1]").is_err());
    }

    #[test]
    fn recent_messages_is_a_forgiving_read_of_the_newest_page() {
        let dir = iw_testkit::TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open database");
        let now = Utc::now();
        db.write(|transaction| {
            ensure_session(transaction, "session-recent", "第一个问题", now)?;
            for (role, content) in [
                (AgentMessageRole::User, "第一个问题"),
                (AgentMessageRole::Agent, "第一个回答"),
                (AgentMessageRole::User, "第二个问题"),
            ] {
                append_message(
                    transaction,
                    "session-recent",
                    role,
                    content,
                    &AgentMessageFields::default(),
                    now,
                )?;
            }
            Ok(())
        })
        .expect("persist the transcript");
        let updated_at = |db: &Db| {
            db.read(|connection| {
                connection
                    .query_row(
                        "SELECT updated_at FROM agent_sessions WHERE session_id = 'session-recent'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|error| db.map_error("read session timestamp", &error))
            })
            .expect("session timestamp")
        };
        let stamp = updated_at(&db);

        // The newest page arrives oldest-first, exactly like the transcript.
        let newest = db
            .read(|connection| recent_messages(connection, "session-recent", 2))
            .expect("newest page");
        assert_eq!(
            newest
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["第一个回答", "第二个问题"]
        );
        assert_eq!(newest[0].role, AgentMessageRole::Agent);

        // Forgiveness: zero and an unknown session are empty, not errors.
        for limit in [0_usize, 1, 99] {
            assert!(
                db.read(|connection| recent_messages(connection, "session-recent", limit))
                    .expect("read")
                    .len()
                    <= limit
            );
        }
        assert!(db
            .read(|connection| recent_messages(connection, "session-missing", 5))
            .expect("unknown session")
            .is_empty());

        // An invalid id keeps the existing validation error shape.
        let invalid = db
            .read(|connection| recent_messages(connection, "bad id", 5))
            .expect_err("invalid session id");
        assert_eq!(invalid.code(), iw_domain::ErrorCode::ValidationError);
        assert_eq!(
            invalid.details().get("field").and_then(Value::as_str),
            Some("session_id")
        );

        // Reading the transcript never refreshes the session timestamp.
        assert_eq!(updated_at(&db), stamp);
    }
}
