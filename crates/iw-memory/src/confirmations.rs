//! One-time, target-bound confirmation tokens for high-risk memory actions.
//!
//! The design requires `forget`, suppression release, and behaviour backfill to
//! be authorised by a short-lived token bound to the operation, the exact target,
//! the entry revision/content hash, the audience, an optional `action_id` and
//! the caller's authorization scopes. A tool-name-level confirmation is
//! explicitly *not* enough: a token issued for one target must never authorise
//! another.
//!
//! Tokens are random and single-use. SQLite stores only a SHA-256 hash; the raw
//! token is returned exactly once. To bind material that has no dedicated
//! `memory_confirmations` column (the entry evidence epoch and authorization
//! scopes) without a schema change, that material is folded into the stored
//! token hash: the database still only keeps a hash, while a mismatch in epoch
//! or scopes fails closed as an unknown token. Consumption marks the row in the
//! caller's transaction, so a replayed token fails even across a crash.

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use uuid::Uuid;

use iw_domain::ids::MemoryEntryId;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::ts_to_micros;

use crate::contracts::{canonical_json, sha256_hex, MemoryAudience};
use crate::timezones::truncate_micros;

/// Operations that may be confirmed with a one-time token.
pub const CONFIRMATION_OPERATIONS: [&str; 5] = [
    "memory_forget",
    "memory_rebuild",
    "memory_clear_behavior_history",
    "memory_clear_all",
    "memory_release_suppression",
];

/// Confirmation target kinds accepted by the token store.
pub const CONFIRMATION_TARGET_KINDS: [&str; 4] = [
    "memory_entry",
    "memory_suppression",
    "memory_scope",
    "memory_store",
];

/// Default token lifetime in seconds.
pub const DEFAULT_CONFIRMATION_TTL_SECONDS: u32 = 300;
/// Largest accepted token lifetime in seconds.
pub const MAX_CONFIRMATION_TTL_SECONDS: u32 = 3_600;
/// Maximum accepted target identifier length.
pub const MAX_TARGET_ID_CHARS: usize = 120;
/// Maximum accepted action identifier length.
pub const MAX_ACTION_ID_CHARS: usize = 200;
/// Maximum number of bound authorization scopes.
pub const MAX_CONFIRMATION_SCOPES: usize = 8;
/// Maximum characters in one bound authorization scope.
pub const MAX_CONFIRMATION_SCOPE_CHARS: usize = 64;

/// Binding material that has no dedicated `memory_confirmations` column.
///
/// It is folded into the stored token hash, so the database still stores only a
/// hash and a mismatch fails closed. `evidence_epoch` binds the token to the
/// evidence generation an entry had when the token was issued; `scopes` binds
/// the authorization scopes the caller must still hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmationBinding {
    /// Entry evidence epoch at issue time (`None` when not applicable).
    pub evidence_epoch: Option<i64>,
    /// Sorted, deduplicated permission scopes.
    pub scopes: Vec<String>,
}

impl ConfirmationBinding {
    /// Whether this binding carries no extra material.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.evidence_epoch.is_none() && self.scopes.is_empty()
    }

    fn normalize(mut self) -> Result<Self> {
        if let Some(epoch) = self.evidence_epoch {
            if epoch < 0 {
                return Err(IwError::validation(
                    "evidence_epoch",
                    "evidence_epoch must be a non-negative integer",
                )
                .with_detail("field", "evidence_epoch"));
            }
        }
        if self.scopes.len() > MAX_CONFIRMATION_SCOPES {
            return Err(IwError::validation(
                "scopes",
                format!("scopes must contain at most {MAX_CONFIRMATION_SCOPES} values"),
            ));
        }
        let mut scopes = Vec::with_capacity(self.scopes.len());
        for raw in &self.scopes {
            let cleaned = raw.trim();
            if cleaned.is_empty()
                || cleaned.chars().count() > MAX_CONFIRMATION_SCOPE_CHARS
                || cleaned.chars().any(|character| (character as u32) < 0x20)
            {
                return Err(IwError::validation(
                    "scopes",
                    "each scope must be 1-64 printable characters",
                ));
            }
            scopes.push(cleaned.to_owned());
        }
        scopes.sort();
        scopes.dedup();
        self.scopes = scopes;
        Ok(self)
    }
}

/// Input for issuing one token.
#[derive(Debug, Clone)]
pub struct ConfirmationRequest<'a> {
    /// Confirmed operation (one of [`CONFIRMATION_OPERATIONS`]).
    pub operation: &'a str,
    /// Target kind (one of [`CONFIRMATION_TARGET_KINDS`]).
    pub target_kind: &'a str,
    /// Exact target identifier.
    pub target_id: Option<&'a str>,
    /// Bound entry revision, when the target has one.
    pub expected_revision: Option<u32>,
    /// Bound entry semantic content hash, when the target has one.
    pub content_hash: Option<&'a str>,
    /// Bound agent/action id, when the caller has one.
    pub action_id: Option<&'a str>,
    /// Audience the token may authorise.
    pub audience: MemoryAudience,
    /// Lifetime in seconds (defaults to 300).
    pub ttl_seconds: u32,
    /// Extra binding material without a dedicated column.
    pub binding: ConfirmationBinding,
}

impl<'a> ConfirmationRequest<'a> {
    /// Start a request for one operation and target kind.
    #[must_use]
    pub fn new(operation: &'a str, target_kind: &'a str) -> Self {
        Self {
            operation,
            target_kind,
            target_id: None,
            expected_revision: None,
            content_hash: None,
            action_id: None,
            audience: MemoryAudience::Local,
            ttl_seconds: DEFAULT_CONFIRMATION_TTL_SECONDS,
            binding: ConfirmationBinding::default(),
        }
    }

    /// Bind the exact target identifier.
    #[must_use]
    pub fn with_target_id(mut self, target_id: &'a str) -> Self {
        self.target_id = Some(target_id);
        self
    }

    /// Bind the entry revision the action expects.
    #[must_use]
    pub fn with_expected_revision(mut self, revision: u32) -> Self {
        self.expected_revision = Some(revision);
        self
    }

    /// Bind the entry semantic content hash.
    #[must_use]
    pub fn with_content_hash(mut self, content_hash: &'a str) -> Self {
        self.content_hash = Some(content_hash);
        self
    }

    /// Bind an action identifier.
    #[must_use]
    pub fn with_action_id(mut self, action_id: &'a str) -> Self {
        self.action_id = Some(action_id);
        self
    }

    /// Require one audience.
    #[must_use]
    pub fn with_audience(mut self, audience: MemoryAudience) -> Self {
        self.audience = audience;
        self
    }

    /// Override the token lifetime.
    #[must_use]
    pub fn with_ttl_seconds(mut self, ttl_seconds: u32) -> Self {
        self.ttl_seconds = ttl_seconds;
        self
    }

    /// Attach extra binding material.
    #[must_use]
    pub fn with_binding(mut self, binding: ConfirmationBinding) -> Self {
        self.binding = binding;
        self
    }
}

/// One issued token. The raw `token` is returned exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedConfirmation {
    /// `memory_confirmations.id`.
    pub confirmation_id: String,
    /// Raw single-use token (only the hash is stored).
    pub token: String,
    /// Confirmed operation.
    pub operation: String,
    /// Target kind.
    pub target_kind: String,
    /// Canonical target identifier.
    pub target_id: Option<String>,
    /// Bound entry revision.
    pub expected_revision: Option<u32>,
    /// Audience the token authorises.
    pub audience: String,
    /// Expiry instant.
    pub expires_at: DateTime<Utc>,
}

impl IssuedConfirmation {
    /// JSON-safe payload for the API boundary (contains the raw token once).
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        json!({
            "confirmation_token": self.token,
            "confirmation_id": self.confirmation_id,
            "operation": self.operation,
            "target_kind": self.target_kind,
            "target_id": self.target_id,
            "expected_revision": self.expected_revision,
            "audience": self.audience,
            "expires_at": crate::timezones::format_utc_micros(self.expires_at),
        })
    }
}

/// Input for consuming one token.
#[derive(Debug, Clone)]
pub struct ConfirmationConsume<'a> {
    /// Raw token supplied by the caller.
    pub token: &'a str,
    /// Operation being authorised.
    pub operation: &'a str,
    /// Target kind being authorised.
    pub target_kind: &'a str,
    /// Exact target identifier.
    pub target_id: Option<&'a str>,
    /// Revision the caller is acting on.
    pub expected_revision: Option<u32>,
    /// Current semantic content hash of the target.
    pub content_hash: Option<&'a str>,
    /// Action identifier supplied by the caller.
    pub action_id: Option<&'a str>,
    /// Audience the caller acts for.
    pub audience: MemoryAudience,
    /// Extra binding material the caller currently holds.
    pub binding: ConfirmationBinding,
}

impl<'a> ConfirmationConsume<'a> {
    /// Start a consume request for one token and operation.
    #[must_use]
    pub fn new(token: &'a str, operation: &'a str, target_kind: &'a str) -> Self {
        Self {
            token,
            operation,
            target_kind,
            target_id: None,
            expected_revision: None,
            content_hash: None,
            action_id: None,
            audience: MemoryAudience::Local,
            binding: ConfirmationBinding::default(),
        }
    }

    /// Bind the exact target identifier.
    #[must_use]
    pub fn with_target_id(mut self, target_id: &'a str) -> Self {
        self.target_id = Some(target_id);
        self
    }

    /// Bind the revision the caller is acting on.
    #[must_use]
    pub fn with_expected_revision(mut self, revision: u32) -> Self {
        self.expected_revision = Some(revision);
        self
    }

    /// Bind the current semantic content hash of the target.
    #[must_use]
    pub fn with_content_hash(mut self, content_hash: &'a str) -> Self {
        self.content_hash = Some(content_hash);
        self
    }

    /// Bind an action identifier.
    #[must_use]
    pub fn with_action_id(mut self, action_id: &'a str) -> Self {
        self.action_id = Some(action_id);
        self
    }

    /// Require one audience.
    #[must_use]
    pub fn with_audience(mut self, audience: MemoryAudience) -> Self {
        self.audience = audience;
        self
    }

    /// Attach the extra binding material the caller currently holds.
    #[must_use]
    pub fn with_binding(mut self, binding: ConfirmationBinding) -> Self {
        self.binding = binding;
        self
    }
}

/// Result of a successful, single-use token consumption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedConfirmation {
    /// `memory_confirmations.id` that was consumed.
    pub confirmation_id: String,
    /// Confirmed operation.
    pub operation: String,
    /// Target kind.
    pub target_kind: String,
    /// Target identifier recorded at issue time.
    pub target_id: Option<String>,
    /// Revision recorded at issue time.
    pub expected_revision: Option<u32>,
}

/// Issue, consume, and prune one-time confirmation tokens.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConfirmationService;

impl ConfirmationService {
    /// Create one token; the raw token is returned exactly once.
    pub fn issue(
        &self,
        conn: &Connection,
        request: &ConfirmationRequest<'_>,
        now: DateTime<Utc>,
    ) -> Result<IssuedConfirmation> {
        let now = truncate_micros(now);
        let operation = validate_operation(request.operation)?;
        let target_kind = validate_target_kind(request.target_kind)?;
        let target_id = validate_target_id(target_kind, request.target_id)?;
        let expected_revision = validate_revision(request.expected_revision)?;
        let content_hash = validate_content_hash(request.content_hash)?;
        let action_id = validate_action_id(request.action_id)?;
        validate_ttl(request.ttl_seconds)?;
        let binding = request.binding.clone().normalize()?;
        let expires_at = now + chrono::TimeDelta::seconds(i64::from(request.ttl_seconds));
        let token = generate_token();
        let token_hash = token_hash(&token, &binding)?;
        let confirmation_id = Uuid::now_v7().to_string();
        conn.execute(
            "INSERT INTO memory_confirmations(\
             id, token_hash, operation, target_kind, target_id, expected_revision, \
             content_hash, action_id, audience, expires_at, created_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                confirmation_id,
                token_hash,
                operation,
                target_kind,
                target_id,
                expected_revision.map(i64::from),
                content_hash,
                action_id,
                request.audience.as_str(),
                ts_to_micros(expires_at),
                ts_to_micros(now),
            ],
        )
        .map_err(|error| storage_error("failed to issue a memory confirmation token", &error))?;
        Ok(IssuedConfirmation {
            confirmation_id,
            token,
            operation: operation.to_owned(),
            target_kind: target_kind.to_owned(),
            target_id,
            expected_revision,
            audience: request.audience.as_str().to_owned(),
            expires_at,
        })
    }

    /// Validate and consume one token, or raise a stable error.
    pub fn consume(
        &self,
        conn: &Connection,
        request: &ConfirmationConsume<'_>,
        now: DateTime<Utc>,
    ) -> Result<ConsumedConfirmation> {
        let now = truncate_micros(now);
        let token = request.token.trim();
        if token.is_empty() {
            return Err(confirmation_required("missing_token"));
        }
        let operation = validate_operation(request.operation)?;
        let target_kind = validate_target_kind(request.target_kind)?;
        let target_id = validate_target_id(target_kind, request.target_id)?;
        let expected_revision = validate_revision(request.expected_revision)?;
        let content_hash = validate_content_hash(request.content_hash)?;
        let action_id = validate_action_id(request.action_id)?;
        let binding = request.binding.clone().normalize()?;
        let hash = token_hash(token, &binding)?;
        let row = conn
            .query_row(
                "SELECT id, operation, target_kind, target_id, expected_revision, \
                 content_hash, action_id, audience, expires_at, consumed_at \
                 FROM memory_confirmations WHERE token_hash = ?1",
                [hash.as_str()],
                |row| {
                    Ok(ConfirmationRow {
                        id: row.get(0)?,
                        operation: row.get(1)?,
                        target_kind: row.get(2)?,
                        target_id: row.get(3)?,
                        expected_revision: row.get(4)?,
                        content_hash: row.get(5)?,
                        action_id: row.get(6)?,
                        audience: row.get(7)?,
                        expires_at: row.get(8)?,
                        consumed_at: row.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory confirmation token", &error))?;
        let Some(row) = row else {
            return Err(confirmation_required("unknown_token"));
        };
        if row.consumed_at.is_some() {
            return Err(confirmation_required("consumed"));
        }
        if row.expires_at <= ts_to_micros(now) {
            return Err(confirmation_required("expired"));
        }
        if row.operation != operation {
            return Err(confirmation_required("operation_mismatch"));
        }
        if row.target_kind != target_kind {
            return Err(confirmation_required("target_kind_mismatch"));
        }
        if let (Some(bound), Some(requested)) = (row.target_id.as_deref(), target_id.as_deref()) {
            if bound != requested {
                return Err(confirmation_required("target_mismatch"));
            }
        }
        if let (Some(bound), Some(requested)) = (row.expected_revision, expected_revision) {
            if bound != i64::from(requested) {
                return Err(confirmation_required("revision_mismatch"));
            }
        }
        if let (Some(bound), Some(requested)) =
            (row.content_hash.as_deref(), content_hash.as_deref())
        {
            if bound != requested {
                return Err(confirmation_required("content_mismatch"));
            }
        }
        if let (Some(bound), Some(requested)) = (row.action_id.as_deref(), action_id.as_deref()) {
            if bound != requested {
                return Err(confirmation_required("action_mismatch"));
            }
        }
        if row.audience != request.audience.as_str() {
            return Err(confirmation_required("audience_mismatch"));
        }
        let changed = conn
            .execute(
                "UPDATE memory_confirmations SET consumed_at = ?1 \
                 WHERE id = ?2 AND consumed_at IS NULL",
                params![ts_to_micros(now), row.id.as_str()],
            )
            .map_err(|error| storage_error("failed to consume a memory confirmation", &error))?;
        if changed == 0 {
            return Err(confirmation_required("consumed"));
        }
        Ok(ConsumedConfirmation {
            confirmation_id: row.id,
            operation: row.operation,
            target_kind: row.target_kind,
            target_id: row.target_id,
            expected_revision: row
                .expected_revision
                .and_then(|value| u32::try_from(value).ok()),
        })
    }

    /// Delete expired tokens (used and unused) from the store.
    pub fn prune_expired(&self, conn: &Connection, now: DateTime<Utc>) -> Result<usize> {
        let changed = conn
            .execute(
                "DELETE FROM memory_confirmations WHERE expires_at <= ?1",
                [ts_to_micros(truncate_micros(now))],
            )
            .map_err(|error| storage_error("failed to prune memory confirmations", &error))?;
        Ok(changed)
    }
}

/// Canonical confirmation target id for one entry.
pub fn entry_confirmation_target(entry_id: &str) -> Result<String> {
    Ok(MemoryEntryId::parse(entry_id.trim(), "entry_id")?.to_string())
}

struct ConfirmationRow {
    id: String,
    operation: String,
    target_kind: String,
    target_id: Option<String>,
    expected_revision: Option<i64>,
    content_hash: Option<String>,
    action_id: Option<String>,
    audience: String,
    expires_at: i64,
    consumed_at: Option<i64>,
}

fn validate_operation(operation: &str) -> Result<&str> {
    let cleaned = operation.trim();
    if !CONFIRMATION_OPERATIONS.contains(&cleaned) {
        return Err(IwError::validation(
            "operation",
            "unknown confirmation operation",
        ));
    }
    Ok(cleaned)
}

fn validate_target_kind(target_kind: &str) -> Result<&str> {
    let cleaned = target_kind.trim();
    if !CONFIRMATION_TARGET_KINDS.contains(&cleaned) {
        return Err(IwError::validation(
            "target_kind",
            "unknown confirmation target kind",
        ));
    }
    Ok(cleaned)
}

fn validate_target_id(target_kind: &str, target_id: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = target_id else {
        if target_kind == "memory_entry" {
            return Err(IwError::validation(
                "target_id",
                "an entry target is required",
            ));
        }
        return Ok(None);
    };
    let cleaned = raw.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_TARGET_ID_CHARS {
        return Err(IwError::validation(
            "target_id",
            format!("target_id must be 1-{MAX_TARGET_ID_CHARS} characters"),
        ));
    }
    if target_kind == "memory_entry" {
        return Ok(Some(
            MemoryEntryId::parse(cleaned, "target_id")?.to_string(),
        ));
    }
    if cleaned.chars().any(|character| (character as u32) < 0x20) {
        return Err(IwError::validation(
            "target_id",
            "target_id must be printable text",
        ));
    }
    Ok(Some(cleaned.to_owned()))
}

fn validate_revision(revision: Option<u32>) -> Result<Option<u32>> {
    match revision {
        None => Ok(None),
        Some(value) if value > 0 => Ok(Some(value)),
        Some(_) => Err(IwError::validation(
            "expected_revision",
            "expected_revision must be a positive integer",
        )),
    }
}

fn validate_content_hash(content_hash: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = content_hash else {
        return Ok(None);
    };
    let cleaned = raw.trim();
    if cleaned.len() != 64
        || !cleaned
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(IwError::validation(
            "content_hash",
            "content_hash must be a SHA-256 hex digest",
        ));
    }
    Ok(Some(cleaned.to_owned()))
}

fn validate_action_id(action_id: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = action_id else {
        return Ok(None);
    };
    let cleaned = raw.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_ACTION_ID_CHARS {
        return Err(IwError::validation(
            "action_id",
            format!("action_id must be 1-{MAX_ACTION_ID_CHARS} characters"),
        ));
    }
    if cleaned.chars().any(|character| (character as u32) < 0x20) {
        return Err(IwError::validation(
            "action_id",
            "action_id must be printable text",
        ));
    }
    Ok(Some(cleaned.to_owned()))
}

fn validate_ttl(ttl_seconds: u32) -> Result<()> {
    if !(1..=MAX_CONFIRMATION_TTL_SECONDS).contains(&ttl_seconds) {
        return Err(IwError::validation(
            "ttl_seconds",
            format!("ttl_seconds must be between 1 and {MAX_CONFIRMATION_TTL_SECONDS}"),
        ));
    }
    Ok(())
}

/// Derive the stored token hash, folding column-less binding material into it.
fn token_hash(token: &str, binding: &ConfirmationBinding) -> Result<String> {
    if binding.is_empty() {
        return Ok(sha256_hex(token));
    }
    Ok(sha256_hex(&canonical_json(&json!({
        "v": 1,
        "token": token,
        "evidence_epoch": binding.evidence_epoch,
        "scopes": binding.scopes,
    }))?))
}

/// Generate one high-entropy token without an extra dependency.
///
/// Four OS-random UUIDv7 values are hashed with SHA-256 (the same approach the
/// suppression key generation uses); the persisted form is only the hash.
fn generate_token() -> String {
    use sha2::{Digest, Sha256};
    let mut material = [0_u8; 64];
    for chunk in material.chunks_mut(16) {
        let uuid = Uuid::now_v7();
        for (slot, byte) in chunk.iter_mut().zip(uuid.as_bytes()) {
            *slot = *byte;
        }
    }
    let digest = Sha256::digest(material);
    use std::fmt::Write as _;
    let mut output = String::with_capacity(64);
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn confirmation_required(reason: &'static str) -> IwError {
    IwError::new(
        ErrorCode::MemoryConfirmationRequired,
        "a valid one-time confirmation token is required",
    )
    .with_detail("reason", reason)
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_is_sorted_and_deduplicated() {
        let binding = ConfirmationBinding {
            evidence_epoch: Some(3),
            scopes: vec![
                "memory:read".to_owned(),
                "memory:write".to_owned(),
                "memory:read".to_owned(),
            ],
        }
        .normalize()
        .expect("binding");
        assert_eq!(binding.scopes, vec!["memory:read", "memory:write"]);
        assert_eq!(binding.evidence_epoch, Some(3));
        assert!(!binding.is_empty());
        assert!(ConfirmationBinding::default().is_empty());
    }

    #[test]
    fn token_hash_binds_epoch_and_scopes() {
        let token = "abc";
        let plain = token_hash(token, &ConfirmationBinding::default()).expect("hash");
        assert_eq!(plain, sha256_hex(token));
        let epoch = token_hash(
            token,
            &ConfirmationBinding {
                evidence_epoch: Some(1),
                scopes: Vec::new(),
            },
        )
        .expect("hash");
        let scopes = token_hash(
            token,
            &ConfirmationBinding {
                evidence_epoch: Some(1),
                scopes: vec!["memory:write".to_owned()],
            },
        )
        .expect("hash");
        assert_ne!(plain, epoch);
        assert_ne!(epoch, scopes);
    }

    #[test]
    fn expiry_timestamp_round_trips() {
        let now = truncate_micros(Utc::now());
        assert_eq!(
            iw_storage::db::ts_from_micros(ts_to_micros(now)).expect("round trip"),
            now
        );
    }
}
