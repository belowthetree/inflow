//! Persistent-memory domain values, canonical subject/ref formats and limits.
//!
//! These helpers are shared by every M6 projection. They never read SQLite,
//! authoritative document content or a credential store.

use std::collections::BTreeSet;

use inflow_domain::ids::MemoryEntryId;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const MEMORY_REF_PREFIX: &str = "iwmem1.";
pub const MEMORY_EVENT_ORIGIN: &str = "user_explicit";
pub const EVENT_ALGORITHM_VERSION: &str = "event-v1";
pub const DEMAND_ALGORITHM_VERSION: &str = "demand-v1";
pub const COMPOSITION_ALGORITHM_VERSION: &str = "composition-v1";
pub const COMPLETENESS_ALGORITHM_VERSION: &str = "completeness-v1";
pub const SNAPSHOT_ALGORITHM_VERSION: &str = "memory-snapshot-v1";
pub const ENTRY_ALGORITHM_VERSION: &str = "entry-v1";
pub const SUPPRESSION_ALGORITHM_VERSION: &str = "suppression-v1";
pub const CONTEXT_ALGORITHM_VERSION: &str = "memory-context-v1";
pub const MAX_SUBJECT_FILTERS: usize = 8;
pub const MAX_SUBJECT_VALUE_CHARS: usize = 200;
pub const MAX_MEMORY_TITLE_CHARS: usize = 200;
pub const MAX_MEMORY_CONTENT_CHARS: usize = 4_000;
pub const DEFAULT_FIND_LIMIT: u32 = 20;
pub const MAX_FIND_LIMIT: u32 = 100;
pub const DEFAULT_READ_LIMIT: u32 = 2_000;
pub const MAX_READ_LIMIT: u32 = 8_000;
pub const MAX_MEMORY_REF_CHARS: usize = 2_048;

pub const COMPOSITION_METRICS: [&str; 7] = [
    "item_count",
    "asset_count",
    "inline_bytes",
    "logical_bytes",
    "managed_logical_bytes",
    "referenced_bytes",
    "managed_unique_bytes",
];

macro_rules! memory_enum {
    ($name:ident, $field:literal, { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($variant),+ }

        impl $name {
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }

            pub fn parse(value: &str) -> Result<Self> {
                match value.trim().to_ascii_lowercase().as_str() {
                    $($wire => Ok(Self::$variant)),+,
                    _ => Err(IwError::validation($field, concat!("invalid ", $field))),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

memory_enum!(MemoryAudience, "audience", { Local => "local", Cloud => "cloud" });
memory_enum!(MemoryReadMode, "read_mode", { Snapshot => "snapshot", Live => "live" });
memory_enum!(MemoryKind, "kind", { Preference => "preference", Demand => "demand", Note => "note" });
memory_enum!(MemoryStatus, "status", {
    Candidate => "candidate", Active => "active", Rejected => "rejected", Archived => "archived",
});
memory_enum!(MemoryEventType, "event_type", {
    Search => "search", Ask => "ask", Capture => "capture", Open => "open",
    Update => "update", Export => "export",
});
memory_enum!(MemoryIntent, "intent", {
    Retrieve => "retrieve", Summarize => "summarize", Organize => "organize",
    TrackCompletion => "track_completion", Convert => "convert", Capture => "capture",
    Maintain => "maintain", Export => "export", Unknown => "unknown",
});
memory_enum!(MemoryCapability, "capability", {
    SourcePersisted => "source_persisted", CanonicalText => "canonical_text",
    Classification => "classification", Fts => "fts", Vector => "vector",
});
memory_enum!(MemoryUnitState, "state", {
    Succeeded => "succeeded", Pending => "pending", Failed => "failed",
    Unsupported => "unsupported", Unknown => "unknown", NotApplicable => "not_applicable",
});
memory_enum!(MemoryEvidenceState, "evidence_state", {
    Supported => "supported", Stale => "stale", Missing => "missing", Quarantined => "quarantined",
});
memory_enum!(MemorySnapshotState, "snapshot_state", {
    Building => "building", Ready => "ready", Stale => "stale", Failed => "failed",
});
memory_enum!(MemoryGranularity, "granularity", { Day => "day", Month => "month" });
memory_enum!(MemoryCoverage, "coverage", { Full => "full", Partial => "partial" });
memory_enum!(MemoryFeedbackAction, "action", {
    Confirm => "confirm", Reject => "reject", Pin => "pin", Unpin => "unpin",
});

/// One decoded, validated memory reference bound to a semantic revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRef {
    pub entry_id: MemoryEntryId,
    pub revision: u32,
    pub content_hash: String,
    pub algorithm_version: String,
}

#[must_use]
pub fn sha256_hex(text: &str) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(text.as_bytes());
    let mut output = String::with_capacity(64);
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Sorted, compact JSON used for every stored memory hash.
pub fn canonical_json(value: &Value) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|_| IwError::validation("value", "value must be JSON-serialisable"))
}

/// Validate and canonicalise explicit subject filters without free-text inference.
pub fn normalize_subject_filters(filters: &[JsonMap]) -> Result<Vec<JsonMap>> {
    if filters.len() > MAX_SUBJECT_FILTERS {
        return Err(IwError::validation(
            "subject",
            format!("subject must contain at most {MAX_SUBJECT_FILTERS} filters"),
        ));
    }
    const ALLOWED: &[&str] = &[
        "item",
        "primary_type",
        "category",
        "tag",
        "source",
        "source_kind",
        "source_app",
        "storage_mode",
        "mime_type",
    ];
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::with_capacity(filters.len());
    for (index, filter) in filters.iter().enumerate() {
        let field = format!("subject[{index}]");
        if filter.keys().any(|key| key != "type" && key != "value") {
            return Err(IwError::validation(&field, "unknown subject filter key"));
        }
        let subject_type = filter
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !ALLOWED.contains(&subject_type.as_str()) {
            return Err(IwError::validation(
                &field,
                "unsupported subject filter type",
            ));
        }
        let raw_value = filter
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| IwError::validation(&field, "subject filter value must be text"))?;
        let value = raw_value.split_whitespace().collect::<Vec<_>>().join(" ");
        if value.is_empty()
            || value.chars().count() > MAX_SUBJECT_VALUE_CHARS
            || value.chars().any(|character| (character as u32) < 0x20)
        {
            return Err(IwError::validation(&field, "invalid subject filter value"));
        }
        if !seen.insert((subject_type.clone(), value.clone())) {
            continue;
        }
        let mut item = Map::new();
        item.insert("type".to_owned(), Value::String(subject_type));
        item.insert("value".to_owned(), Value::String(value));
        normalized.push(item);
    }
    normalized.sort_by(|left, right| {
        let left_type = left["type"].as_str().unwrap_or_default();
        let right_type = right["type"].as_str().unwrap_or_default();
        left_type.cmp(right_type).then_with(|| {
            left["value"]
                .as_str()
                .unwrap_or_default()
                .cmp(right["value"].as_str().unwrap_or_default())
        })
    });
    Ok(normalized)
}

pub fn subject_json(filters: &[JsonMap]) -> Result<String> {
    canonical_json(&Value::Array(
        normalize_subject_filters(filters)?
            .into_iter()
            .map(Value::Object)
            .collect(),
    ))
}

pub fn subject_hash(filters: &[JsonMap]) -> Result<String> {
    Ok(sha256_hex(&subject_json(filters)?))
}

/// Deterministic event-to-intent mapping; no model or free-text inference.
#[must_use]
pub fn classify_intent(event: MemoryEventType) -> MemoryIntent {
    match event {
        MemoryEventType::Search | MemoryEventType::Ask | MemoryEventType::Open => {
            MemoryIntent::Retrieve
        }
        MemoryEventType::Capture => MemoryIntent::Capture,
        MemoryEventType::Update => MemoryIntent::Organize,
        MemoryEventType::Export => MemoryIntent::Export,
    }
}

/// Hash the semantic snapshot only; counts, pin and confirmation are excluded.
pub fn entry_content_hash(
    kind: MemoryKind,
    title: &str,
    content: &str,
    intent: Option<MemoryIntent>,
    subject: &str,
) -> Result<String> {
    let payload = serde_json::json!({
        "kind": kind.as_str(),
        "title": title,
        "content": content,
        "intent": intent.map(MemoryIntent::as_str),
        "subject": subject,
    });
    Ok(sha256_hex(&canonical_json(&payload)?))
}

/// Encode one revision-bound `iwmem1.` reference using base64url without padding.
pub fn encode_ref(reference: &MemoryRef) -> Result<String> {
    if reference.revision == 0
        || reference.algorithm_version.trim().is_empty()
        || reference.content_hash.len() != 64
        || !reference
            .content_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(IwError::new(
            ErrorCode::MemoryInvalidRef,
            "memory ref is invalid",
        ));
    }
    let payload = canonical_json(&serde_json::json!({
        "v": 1,
        "entry_id": reference.entry_id.to_string(),
        "revision": reference.revision,
        "content_hash": reference.content_hash,
        "algorithm_version": reference.algorithm_version,
    }))?;
    Ok(format!(
        "{MEMORY_REF_PREFIX}{}",
        base64_url(payload.as_bytes())
    ))
}

/// Decode and fully validate a memory ref; malformed/tampered values fail closed.
pub fn decode_ref(value: &str) -> Result<MemoryRef> {
    let invalid = || IwError::new(ErrorCode::MemoryInvalidRef, "memory ref is invalid");
    let encoded = value.strip_prefix(MEMORY_REF_PREFIX).ok_or_else(invalid)?;
    if encoded.is_empty() || encoded.len() > MAX_MEMORY_REF_CHARS {
        return Err(invalid());
    }
    let bytes = decode_base64_url(encoded).ok_or_else(invalid)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let Value::Object(map) = value else {
        return Err(invalid());
    };
    if map.len() != 5 || map.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid());
    }
    let entry_id = map
        .get("entry_id")
        .and_then(Value::as_str)
        .map(|value| MemoryEntryId::parse(value, "entry_id"))
        .transpose()
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let revision = map
        .get("revision")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(invalid)?;
    let content_hash = map
        .get("content_hash")
        .and_then(Value::as_str)
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        .map(str::to_owned)
        .ok_or_else(invalid)?;
    let algorithm_version = map
        .get("algorithm_version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 100)
        .map(str::to_owned)
        .ok_or_else(invalid)?;
    Ok(MemoryRef {
        entry_id,
        revision,
        content_hash,
        algorithm_version,
    })
}

fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut output = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        output.push(ALPHABET[(first >> 2) as usize] as char);
        output.push(ALPHABET[(((first & 0x03) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            output.push(ALPHABET[(((second & 0x0f) << 2) | (third >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            output.push(ALPHABET[(third & 0x3f) as usize] as char);
        }
    }
    output
}

fn decode_base64_url(value: &str) -> Option<Vec<u8>> {
    let mut accumulator = 0_u32;
    let mut bits = 0_u32;
    let mut output = Vec::new();
    for byte in value.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        accumulator = (accumulator << 6) | u32::from(digit);
        bits += 6;
        while bits >= 8 {
            bits -= 8;
            output.push(((accumulator >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (accumulator & ((1 << bits) - 1)) != 0 {
        return None;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_subjects_and_hashes_are_stable() {
        let mut first = Map::new();
        first.insert("type".to_owned(), Value::String("tag".to_owned()));
        first.insert("value".to_owned(), Value::String("项目  预算".to_owned()));
        let mut second = Map::new();
        second.insert("type".to_owned(), Value::String("category".to_owned()));
        second.insert("value".to_owned(), Value::String("工作".to_owned()));
        let text = subject_json(&[first.clone(), second]).expect("subject");
        assert_eq!(
            text,
            r#"[{"type":"category","value":"工作"},{"type":"tag","value":"项目 预算"}]"#
        );
        assert_eq!(subject_hash(&[first]).expect("hash").len(), 64);
    }

    #[test]
    fn references_round_trip_and_reject_tampering() {
        let reference = MemoryRef {
            entry_id: MemoryEntryId::new_v7(),
            revision: 2,
            content_hash: sha256_hex("semantic content"),
            algorithm_version: ENTRY_ALGORITHM_VERSION.to_owned(),
        };
        let encoded = encode_ref(&reference).expect("encode");
        assert!(encoded.starts_with(MEMORY_REF_PREFIX));
        assert_eq!(decode_ref(&encoded).expect("decode"), reference);
        assert!(decode_ref("iwmem1.not-valid!").is_err());
    }

    #[test]
    fn defaults_preserve_privacy_and_intent() {
        assert_eq!(
            classify_intent(MemoryEventType::Search),
            MemoryIntent::Retrieve
        );
        assert_eq!(
            classify_intent(MemoryEventType::Update),
            MemoryIntent::Organize
        );
        assert_eq!(MemoryAudience::Local.as_str(), "local");
        assert!(MemoryReadMode::parse("snapshot").is_ok());
    }
}
