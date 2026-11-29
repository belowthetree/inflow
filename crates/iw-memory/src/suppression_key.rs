//! Local signing-key helpers for forgotten-memory suppressions.
//!
//! A suppression signature is a keyed HMAC over the canonical semantic identity
//! of a forgotten memory. The key itself never enters SQLite, DTOs or logs: it
//! lives in [`crate::events::SUPPRESSION_KEY_FILENAME`] under the application
//! data directory and only its public `key_id` fingerprint is stored next to a
//! suppression row.
//!
//! The signing wire format matches the Python projection exactly:
//!
//! ```text
//! semantic_key = sha256(canonical_json({
//!     "kind": kind, "intent": intent, "subject": subject_json,
//!     "semantic": normalized_semantic_text,
//! }))
//! signature = HMAC-SHA256(key, canonical_json({
//!     "algorithm_version": "suppression-v1", "kind": kind,
//!     "intent": intent, "subject": subject_json, "semantic_key": semantic_key,
//! }))
//! ```
//!
//! `normalized_semantic_text` is whitespace-collapsed and lower-cased, so a
//! trivially reworded copy still matches the suppression. Only the hash and
//! signature are persisted; the semantic text never is.
//!
//! The flag `allow_create` is only for the first `forget`: matching an existing
//! suppression must never create a replacement key, because a new key would
//! silently fail to match forgotten semantics and let them be relearned.

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::ts_to_micros;

use crate::contracts::{
    canonical_json, sha256_hex, MemoryIntent, MemoryKind, SUPPRESSION_ALGORITHM_VERSION,
};
use crate::events::{
    load_or_create_suppression_key, read_suppression_key, SuppressionKey, SUPPRESSION_KEY_FILENAME,
};

/// Maximum persisted suppression algorithm version length (matches the DDL).
pub const MAX_SUPPRESSION_ALGORITHM_VERSION_CHARS: usize = 64;
/// Maximum persisted suppression reason-code length (matches the DDL).
pub const MAX_SUPPRESSION_REASON_CODE_CHARS: usize = 64;

/// One computed suppression signature and the public fingerprint of its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionSignature {
    /// Hex HMAC-SHA256 over the canonical semantic identity.
    pub signature: String,
    /// Public 16-hex-character fingerprint of the signing key.
    pub key_id: String,
    /// Hex SHA-256 of the normalised semantic key material.
    pub semantic_key: String,
    /// Algorithm version mixed into the signed message.
    pub algorithm_version: String,
}

/// A matched suppression row (id plus the key that signed it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionHit {
    /// `memory_suppressions.id`.
    pub suppression_id: String,
    /// `memory_suppressions.key_id` of the matched row.
    pub key_id: String,
}

/// A suppression row that was released by an explicit user action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasedSuppression {
    /// `memory_suppressions.id` that was removed.
    pub suppression_id: String,
    /// Algorithm version the released signature was written with.
    pub algorithm_version: String,
    /// Instant recorded when the memory was forgotten.
    pub forgotten_at: DateTime<Utc>,
}

/// Stable public fingerprint of a raw signing key (16 lowercase hex chars).
#[must_use]
pub fn key_id_for(key: &[u8]) -> String {
    sha256_hex_bytes(key)[..16].to_owned()
}

/// Hash the normalised semantic identity used inside a suppression.
///
/// The text is whitespace-collapsed and lower-cased before hashing so cosmetic
/// rewording does not evade the suppression. The caller supplies the same
/// `kind/intent/subject` identity that the forgotten entry had.
pub fn semantic_key_hash(
    kind: MemoryKind,
    intent: Option<MemoryIntent>,
    subject_json: &str,
    semantic_text: &str,
) -> Result<String> {
    if !subject_json.trim_start().starts_with('[') || !subject_json.trim_end().ends_with(']') {
        return Err(IwError::validation(
            "subject_json",
            "subject_json must be a JSON array",
        ));
    }
    let normalized = semantic_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    Ok(sha256_hex(&canonical_json(&json!({
        "kind": kind.as_str(),
        "intent": intent.map(MemoryIntent::as_str),
        "subject": subject_json,
        "semantic": normalized,
    }))?))
}

/// Compute the hex HMAC-SHA256 suppression signature.
pub fn compute_signature(
    key: &[u8],
    kind: MemoryKind,
    intent: Option<MemoryIntent>,
    subject_json: &str,
    semantic_key: &str,
    algorithm_version: &str,
) -> Result<String> {
    if key.is_empty() {
        return Err(suppression_key_error(
            "the suppression signing key is invalid",
        ));
    }
    let algorithm_version = clean_algorithm_version(algorithm_version)?;
    let message = canonical_json(&json!({
        "algorithm_version": algorithm_version,
        "kind": kind.as_str(),
        "intent": intent.map(MemoryIntent::as_str),
        "subject": subject_json,
        "semantic_key": semantic_key,
    }))?;
    Ok(hmac_sha256_hex(key, message.as_bytes()))
}

/// Compute one full signature, creating the local key on first use.
///
/// This is only correct for the `forget` writer (the first suppression may
/// initialise the key). Verification paths must use [`read_suppression_key`]
/// through [`crate::suppression`] instead.
pub fn suppression_signature(
    data_dir: &std::path::Path,
    kind: MemoryKind,
    intent: Option<MemoryIntent>,
    subject_json: &str,
    semantic_text: &str,
) -> Result<SuppressionSignature> {
    let key = load_or_create_suppression_key(data_dir)?;
    let semantic_key = semantic_key_hash(kind, intent, subject_json, semantic_text)?;
    let signature = compute_signature(
        key.bytes(),
        kind,
        intent,
        subject_json,
        &semantic_key,
        SUPPRESSION_ALGORITHM_VERSION,
    )?;
    Ok(SuppressionSignature {
        signature,
        key_id: key.key_id().to_owned(),
        semantic_key,
        algorithm_version: SUPPRESSION_ALGORITHM_VERSION.to_owned(),
    })
}

/// Compute a signature with an already-resolved key (no filesystem access).
pub fn signature_with_key(
    key: &SuppressionKey,
    kind: MemoryKind,
    intent: Option<MemoryIntent>,
    subject_json: &str,
    semantic_text: &str,
    algorithm_version: &str,
) -> Result<SuppressionSignature> {
    let semantic_key = semantic_key_hash(kind, intent, subject_json, semantic_text)?;
    let signature = compute_signature(
        key.bytes(),
        kind,
        intent,
        subject_json,
        &semantic_key,
        algorithm_version,
    )?;
    Ok(SuppressionSignature {
        signature,
        key_id: key.key_id().to_owned(),
        semantic_key,
        algorithm_version: algorithm_version.to_owned(),
    })
}

/// Read the local verification key, never creating a replacement.
pub fn verification_key(data_dir: &std::path::Path) -> Result<SuppressionKey> {
    read_suppression_key(data_dir)
}

/// Fail closed unless every stored suppression verifies with `key`.
///
/// A stored suppression whose `key_id` or `algorithm_version` does not match the
/// current key material means the forgotten semantics can no longer be
/// recognised; creating a new key would resurrect them, so a stable
/// `memory_suppression_key_missing` error is returned instead.
pub fn verify_stored_suppressions(conn: &Connection, key: &SuppressionKey) -> Result<()> {
    let mut statement = conn
        .prepare("SELECT DISTINCT key_id, algorithm_version FROM memory_suppressions")
        .map_err(|error| storage_error("failed to read stored suppression keys", &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage_error("failed to read stored suppression keys", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode stored suppression keys", &error))?;
    for (key_id, algorithm_version) in rows {
        if key_id != key.key_id() {
            return Err(suppression_key_error(
                "stored suppressions cannot be verified with the current key",
            )
            .with_detail("reason", "key_id_mismatch"));
        }
        if algorithm_version != SUPPRESSION_ALGORITHM_VERSION {
            return Err(suppression_key_error(
                "stored suppressions use an unsupported algorithm version",
            )
            .with_detail("reason", "algorithm_version_mismatch"));
        }
    }
    Ok(())
}

/// Return the matched suppression id/key fingerprint for a signature.
pub fn suppression_exists(conn: &Connection, signature: &str) -> Result<Option<SuppressionHit>> {
    if signature.len() != 64 {
        return Err(IwError::validation(
            "signature",
            "signature must be a SHA-256 hex digest",
        ));
    }
    let row = conn
        .query_row(
            "SELECT id, key_id FROM memory_suppressions WHERE signature = ?1",
            [signature],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|error| storage_error("failed to look up a memory suppression", &error))?;
    Ok(row.map(|(suppression_id, key_id)| SuppressionHit {
        suppression_id,
        key_id,
    }))
}

/// Insert one suppression row, idempotent per signature, and return its id.
pub fn create_suppression(
    conn: &Connection,
    signature: &str,
    key_id: &str,
    reason_code: Option<&str>,
    algorithm_version: &str,
    now: DateTime<Utc>,
) -> Result<String> {
    if let Some(hit) = suppression_exists(conn, signature)? {
        return Ok(hit.suppression_id);
    }
    let algorithm_version = clean_algorithm_version(algorithm_version)?;
    if key_id.len() < 8 || key_id.len() > 64 {
        return Err(IwError::validation(
            "key_id",
            "key_id must be 8-64 characters",
        ));
    }
    let reason_code = match reason_code {
        None => None,
        Some(value) => {
            let cleaned = value.trim();
            if cleaned.is_empty() || cleaned.chars().count() > MAX_SUPPRESSION_REASON_CODE_CHARS {
                return Err(IwError::validation(
                    "reason_code",
                    "reason_code must be 1-64 characters",
                ));
            }
            Some(cleaned.to_owned())
        }
    };
    let stamp = ts_to_micros(now);
    let suppression_id = Uuid::now_v7().to_string();
    conn.execute(
        "INSERT INTO memory_suppressions(\
         id, signature, key_id, algorithm_version, reason_code, forgotten_at, created_at\
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![
            suppression_id,
            signature,
            key_id,
            algorithm_version,
            reason_code,
            stamp,
        ],
    )
    .map_err(|error| storage_error("failed to record a memory suppression", &error))?;
    Ok(suppression_id)
}

/// Release (delete) one suppression row; `None` when it does not exist.
pub fn delete_suppression(
    conn: &Connection,
    suppression_id: &str,
) -> Result<Option<ReleasedSuppression>> {
    let canonical = canonical_uuid(suppression_id, "suppression_id")?;
    let row = conn
        .query_row(
            "SELECT id, algorithm_version, forgotten_at FROM memory_suppressions \
             WHERE id = ?1",
            [canonical.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| storage_error("failed to read a memory suppression", &error))?;
    let Some((suppression_id, algorithm_version, forgotten_at)) = row else {
        return Ok(None);
    };
    conn.execute(
        "DELETE FROM memory_suppressions WHERE id = ?1",
        [suppression_id.as_str()],
    )
    .map_err(|error| storage_error("failed to release a memory suppression", &error))?;
    Ok(Some(ReleasedSuppression {
        suppression_id,
        algorithm_version,
        forgotten_at: iw_storage::db::ts_from_micros(forgotten_at)?,
    }))
}

/// Minimal DTO returned to a forget caller (never includes the signature).
#[must_use]
pub fn suppression_payload(
    suppression_id: &str,
    key_id: &str,
    signature_length: usize,
) -> serde_json::Value {
    json!({
        "suppression_id": suppression_id,
        "key_id": key_id,
        "algorithm_version": SUPPRESSION_ALGORITHM_VERSION,
        "signature_length": signature_length,
    })
}

fn clean_algorithm_version(value: &str) -> Result<&str> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_SUPPRESSION_ALGORITHM_VERSION_CHARS {
        return Err(IwError::validation(
            "algorithm_version",
            "algorithm_version must be 1-64 characters",
        ));
    }
    Ok(cleaned)
}

fn canonical_uuid(value: &str, field: &str) -> Result<String> {
    use iw_domain::validate::parse_uuid;
    parse_uuid(value.trim(), field).map(|uuid| uuid.to_string())
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Hex HMAC-SHA256 (no extra dependency; matches the Python `hmac` module).
pub(crate) fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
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
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    let mut inner_pad = [0x36_u8; BLOCK];
    let mut outer_pad = [0x5c_u8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] ^= key_block[index];
        outer_pad[index] ^= key_block[index];
    }
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    outer.update(outer_pad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    use std::fmt::Write as _;
    let mut output = String::with_capacity(64);
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn suppression_key_error(message: &str) -> IwError {
    IwError::new(ErrorCode::MemorySuppressionKeyMissing, message)
        .with_detail("key_file", SUPPRESSION_KEY_FILENAME)
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        // RFC 4231 test case 2.
        let digest = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            digest,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn semantic_key_is_normalised_and_kind_bound() {
        let first = semantic_key_hash(MemoryKind::Note, None, "[]", "Alpha\nContent")
            .expect("semantic key");
        let second = semantic_key_hash(MemoryKind::Note, None, "[]", "  alpha   content ")
            .expect("semantic key");
        assert_eq!(first, second);
        let preference = semantic_key_hash(MemoryKind::Preference, None, "[]", "Alpha Content")
            .expect("semantic key");
        assert_ne!(first, preference);
    }
}
