//! Persistence for the `agent_audit` table (created by the storage schema).
//!
//! Only `inflow-storage` owns the table; this module never creates or migrates it.
//! The store records *summaries* only: tool name, risk, scopes, a truncated
//! and desensitised argument summary, outcome, and error code. Tool output,
//! document text, and secrets are never stored.
//!
//! [`AgentAuditStore::record`] is best effort, matching the Python core:
//! caller mistakes (empty ids, oversized fields, non-JSON arguments) are
//! reported as [`IwError`]s, but a database failure is swallowed so auditing
//! can never change the outcome of the invocation being audited.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use inflow_storage::db::{ts_from_micros, ts_to_micros, Db};
use serde_json::Value;
use uuid::Uuid;

use crate::contracts::{AuditOutcome, MAX_ACTOR_CHARS, MAX_SESSION_ID_CHARS, MAX_TRACE_NAME_CHARS};

/// Page size used when a caller does not choose one (matches the Python core).
pub const DEFAULT_AUDIT_LIMIT: u32 = 50;

const MAX_TOOL_CHARS: usize = MAX_TRACE_NAME_CHARS;
const MAX_RISK_CHARS: usize = 32;
const MAX_SCOPE_CHARS: usize = 200;
const MAX_ERROR_CODE_CHARS: usize = 200;

const SELECT_COLUMNS: &str = "id, session_id, tool, risk, scopes_json, arguments_json, outcome, \
     error_code, confirmed, actor, created_at";

/// Read/write access to the `agent_audit` table of one database.
///
/// The store only needs the database handle, so it is cheap to clone and can
/// be injected into a [`crate::ToolRegistry`] while the caller (for example
/// `inflow-core`) keeps ownership of the same [`Db`] through another `Arc`.
#[derive(Clone, Debug)]
pub struct AgentAuditStore {
    db: Arc<Db>,
}

impl AgentAuditStore {
    /// Wrap a shared database handle. The schema must already contain
    /// `agent_audit`; no migration happens here.
    #[must_use]
    pub fn new(db: Arc<Db>) -> Self {
        Self { db }
    }

    // ------------------------------------------------------------------
    // Writes
    // ------------------------------------------------------------------

    /// Insert one audit row, timestamped with [`inflow_domain::validate::utc_now`].
    ///
    /// Returns [`IwError`] for invalid caller input, and `Ok(())` even when the
    /// database insert fails (best effort, matching the Python core).
    ///
    /// # Errors
    ///
    /// `validation_error` when a text field is empty/oversized, a scope is
    /// invalid, or the arguments cannot be serialised as JSON.
    pub fn record(&self, entry: &AuditEntry<'_>) -> Result<()> {
        self.record_at(entry, inflow_domain::validate::utc_now())
    }

    /// Insert one audit row with an explicit timestamp (tests and imports).
    ///
    /// # Errors
    ///
    /// Same validation errors as [`AgentAuditStore::record`].
    pub fn record_at(&self, entry: &AuditEntry<'_>, now: DateTime<Utc>) -> Result<()> {
        let session_id = required_text(entry.session_id, "session_id", MAX_SESSION_ID_CHARS)?;
        let tool = required_text(entry.tool, "tool", MAX_TOOL_CHARS)?;
        let risk = required_text(entry.risk, "risk", MAX_RISK_CHARS)?;
        let scopes = normalize_scopes(entry.scopes)?;
        let arguments_json = arguments_json(entry.arguments)?;
        let error_code = entry
            .error_code
            .map(|code| required_text(code, "error_code", MAX_ERROR_CODE_CHARS))
            .transpose()?;
        let actor = required_text(entry.actor, "actor", MAX_ACTOR_CHARS)?;
        let scopes_json = serde_json::to_string(&scopes).map_err(|_| {
            IwError::validation(
                "scopes",
                "scopes must contain only JSON-serialisable values",
            )
        })?;
        let record_id = Uuid::now_v7().to_string();
        let created_at = ts_to_micros(now);

        // Auditing is best effort: a storage problem must never break the tool
        // invocation that is being audited (Python swallows the same failure).
        // Validation above still reports caller mistakes, so only the insert
        // result is discarded.
        let _ = self.db.write(|transaction| {
            transaction
                .execute(
                    "INSERT INTO agent_audit (\
                     id, session_id, tool, risk, scopes_json, arguments_json, outcome, \
                     error_code, confirmed, actor, created_at\
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    (
                        record_id,
                        session_id,
                        tool,
                        risk,
                        scopes_json,
                        arguments_json,
                        entry.outcome.as_str(),
                        error_code,
                        if entry.confirmed { 1_i64 } else { 0_i64 },
                        actor,
                        created_at,
                    ),
                )
                .map_err(|error| self.db.map_error("failed to write agent audit", &error))?;
            Ok(())
        });
        Ok(())
    }

    // ------------------------------------------------------------------
    // Reads
    // ------------------------------------------------------------------

    /// Return audit rows newest first, optionally filtered by `session_id`.
    ///
    /// `limit` must be at least 1; values above the page limit are clamped.
    /// JSON columns are decoded defensively: a corrupt value reads back as an
    /// empty list/object instead of failing the whole page.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid session id or zero limit;
    /// `storage_error` when SQLite fails.
    pub fn list(&self, session_id: Option<&str>, limit: u32) -> Result<Vec<AuditRecord>> {
        let session_id = session_id
            .map(|value| required_text(value, "session_id", MAX_SESSION_ID_CHARS))
            .transpose()?;
        if limit == 0 {
            return Err(IwError::validation("limit", "limit must be at least 1"));
        }
        let limit = limit.min(crate::contracts::MAX_AUDIT_PAGE_LIMIT);
        self.db.read(|connection| {
            let mut statement = connection
                .prepare(&format!(
                    "SELECT {SELECT_COLUMNS} FROM agent_audit \
                     WHERE (?1 IS NULL OR session_id = ?1) \
                     ORDER BY created_at DESC, rowid DESC LIMIT ?2"
                ))
                .map_err(|error| self.db.map_error("failed to read agent audit", &error))?;
            let rows = statement
                .query_map((session_id.as_deref(), limit), |row| {
                    Ok(RawAuditRow {
                        id: row.get(0)?,
                        session_id: row.get(1)?,
                        tool: row.get(2)?,
                        risk: row.get(3)?,
                        scopes_json: row.get(4)?,
                        arguments_json: row.get(5)?,
                        outcome: row.get(6)?,
                        error_code: row.get(7)?,
                        confirmed: row.get(8)?,
                        actor: row.get(9)?,
                        created_at: row.get(10)?,
                    })
                })
                .map_err(|error| self.db.map_error("failed to read agent audit", &error))?;
            let mut records = Vec::new();
            for row in rows {
                let raw =
                    row.map_err(|error| self.db.map_error("failed to read agent audit", &error))?;
                records.push(raw.into_record()?);
            }
            Ok(records)
        })
    }
}

/// One audit row to write. Build it directly, or with [`AuditEntry::new`] and
/// its `with_*` helpers.
#[derive(Debug, Clone)]
pub struct AuditEntry<'a> {
    pub session_id: &'a str,
    pub tool: &'a str,
    pub risk: &'a str,
    pub scopes: &'a [String],
    pub arguments: &'a JsonMap,
    pub outcome: AuditOutcome,
    pub error_code: Option<&'a str>,
    pub confirmed: bool,
    pub actor: &'a str,
}

impl<'a> AuditEntry<'a> {
    /// Start a row with `actor = "agent"`, `confirmed = false` and no error.
    #[must_use]
    pub fn new(
        session_id: &'a str,
        tool: &'a str,
        risk: &'a str,
        scopes: &'a [String],
        arguments: &'a JsonMap,
        outcome: AuditOutcome,
    ) -> Self {
        Self {
            session_id,
            tool,
            risk,
            scopes,
            arguments,
            outcome,
            error_code: None,
            confirmed: false,
            actor: "agent",
        }
    }

    /// Record the stable outcome error code for a denied/failed attempt.
    #[must_use]
    pub fn with_error_code(mut self, error_code: &'a str) -> Self {
        self.error_code = Some(error_code);
        self
    }

    /// Record whether explicit confirmation was in effect.
    #[must_use]
    pub fn with_confirmed(mut self, confirmed: bool) -> Self {
        self.confirmed = confirmed;
        self
    }

    /// Record the caller identity (defaults to `"agent"`).
    #[must_use]
    pub fn with_actor(mut self, actor: &'a str) -> Self {
        self.actor = actor;
        self
    }
}

/// One decoded `agent_audit` row.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditRecord {
    pub id: String,
    pub session_id: String,
    pub tool: String,
    pub risk: String,
    pub scopes: Vec<String>,
    pub arguments: JsonMap,
    pub outcome: AuditOutcome,
    pub error_code: Option<String>,
    pub confirmed: bool,
    pub actor: String,
    pub created_at: DateTime<Utc>,
}

impl AuditRecord {
    /// JSON-safe representation (timestamps as RFC 3339 with microseconds).
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "session_id": self.session_id,
            "tool": self.tool,
            "risk": self.risk,
            "scopes": self.scopes,
            "arguments": Value::Object(self.arguments.clone()),
            "outcome": self.outcome.as_str(),
            "error_code": self.error_code,
            "confirmed": self.confirmed,
            "actor": self.actor,
            "created_at": self.created_at.to_rfc3339_opts(SecondsFormat::Micros, false),
        })
    }
}

// ----------------------------------------------------------------------
// Validation helpers
// ----------------------------------------------------------------------

fn required_text(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must not be empty"),
        ));
    }
    if cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        )
        .with_detail("max_length", maximum));
    }
    Ok(cleaned.to_owned())
}

fn normalize_scopes(scopes: &[String]) -> Result<Vec<String>> {
    let mut cleaned = BTreeSet::new();
    for scope in scopes {
        let candidate = scope.trim();
        if candidate.is_empty() {
            return Err(IwError::validation(
                "scopes",
                "scopes must not contain empty values",
            ));
        }
        if candidate.chars().count() > MAX_SCOPE_CHARS {
            return Err(IwError::validation("scopes", "scope values are too long"));
        }
        cleaned.insert(candidate.to_owned());
    }
    Ok(cleaned.into_iter().collect())
}

fn arguments_json(arguments: &JsonMap) -> Result<String> {
    serde_json::to_string(arguments).map_err(|_| {
        IwError::validation(
            "arguments",
            "arguments must contain only JSON-serialisable values",
        )
    })
}

// ----------------------------------------------------------------------
// Row mapping
// ----------------------------------------------------------------------

struct RawAuditRow {
    id: String,
    session_id: String,
    tool: String,
    risk: String,
    scopes_json: String,
    arguments_json: String,
    outcome: String,
    error_code: Option<String>,
    confirmed: i64,
    actor: String,
    created_at: i64,
}

impl RawAuditRow {
    fn into_record(self) -> Result<AuditRecord> {
        let outcome = AuditOutcome::parse(&self.outcome)
            .map_err(|_| IwError::storage("agent_audit row has an invalid outcome"))?;
        let scopes = match decode_json(&self.scopes_json) {
            Some(Value::Array(items)) => items
                .into_iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        let arguments = match decode_json(&self.arguments_json) {
            Some(Value::Object(items)) => items,
            _ => JsonMap::new(),
        };
        Ok(AuditRecord {
            id: self.id,
            session_id: self.session_id,
            tool: self.tool,
            risk: self.risk,
            scopes,
            arguments,
            outcome,
            error_code: self.error_code,
            confirmed: self.confirmed != 0,
            actor: self.actor,
            created_at: ts_from_micros(self.created_at)?,
        })
    }
}

fn decode_json(value: &str) -> Option<Value> {
    serde_json::from_str::<Value>(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_text_rejects_empty_and_oversized_values() {
        assert!(required_text(" ", "tool", 10).is_err());
        assert!(required_text("tool", "tool", 3).is_err());
        assert_eq!(
            required_text(" tool ", "tool", 10).expect("trimmed"),
            "tool"
        );
    }

    #[test]
    fn scopes_are_trimmed_sorted_and_deduplicated() {
        let scopes = vec![" b ".to_owned(), "a".to_owned(), "b".to_owned()];
        assert_eq!(
            normalize_scopes(&scopes).expect("valid scopes"),
            vec!["a".to_owned(), "b".to_owned()]
        );
        assert!(normalize_scopes(&[" ".to_owned()]).is_err());
    }

    #[test]
    fn argument_json_is_compact_and_round_trips() {
        let mut arguments = JsonMap::new();
        arguments.insert("query".to_owned(), Value::String("q".to_owned()));
        let encoded = arguments_json(&arguments).expect("json object");
        assert_eq!(encoded, r#"{"query":"q"}"#);
        assert_eq!(
            decode_json(&encoded),
            Some(Value::Object(arguments.clone()))
        );
        assert!(decode_json("not-json").is_none());
    }

    #[test]
    fn audit_record_json_is_safe_and_timestamped() {
        let record = AuditRecord {
            id: "id-1".to_owned(),
            session_id: "session-1".to_owned(),
            tool: "search".to_owned(),
            risk: "read".to_owned(),
            scopes: vec!["info:read".to_owned()],
            arguments: JsonMap::new(),
            outcome: AuditOutcome::Ok,
            error_code: None,
            confirmed: false,
            actor: "agent".to_owned(),
            created_at: inflow_domain::validate::utc_now(),
        };
        let payload = record.to_json();
        assert_eq!(payload["outcome"], "ok");
        assert!(payload["created_at"]
            .as_str()
            .is_some_and(|text| text.contains('T')));
        assert!(serde_json::to_string(&payload).is_ok());
    }
}
