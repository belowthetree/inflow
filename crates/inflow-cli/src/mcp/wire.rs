use super::policy::MEMORY_READ_SCOPE;

use inflow_core::dto::LibraryItem;
use inflow_core::{ItemType, IwError, SearchFilters};
use serde_json::{json, Map, Value};

// ----------------------------------------------------------------------
// Structured refusals
// ----------------------------------------------------------------------

pub(super) fn denied(scope: &str, operation: &str) -> Value {
    json!({
        "ok": false,
        "error": {
            "code": format!("{scope}_not_allowed"),
            "message": format!("{scope} access is not enabled for this MCP client"),
            "details": {"operation": operation, "scope": scope},
        },
    })
}

pub(super) fn denied_memory(operation: &str) -> Value {
    json!({
        "ok": false,
        "error": {
            "code": "memory_scope_not_allowed",
            "message": format!("{MEMORY_READ_SCOPE} is not enabled for this MCP client"),
            "details": {"operation": operation, "scope": MEMORY_READ_SCOPE},
        },
    })
}

/// The structured `memory_scope_not_allowed` refusal shared by the tool layer
/// and the transport-level guard for an unregistered memory tool.
#[must_use]
pub fn memory_scope_denied(operation: &str) -> Value {
    denied_memory(operation)
}

// ----------------------------------------------------------------------
// Python-compatible item/memory wire shapes
// ----------------------------------------------------------------------

pub(super) fn success(fields: Map<String, Value>) -> Value {
    let mut map = fields;
    map.insert("ok".to_owned(), Value::Bool(true));
    Value::Object(map)
}

pub(super) fn insert_optional_text(map: &mut Map<String, Value>, key: &str, raw: Option<&str>) {
    if let Some(raw) = raw {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            map.insert(key.to_owned(), Value::String(trimmed.to_owned()));
        }
    }
}

pub(super) fn pick_fields(source: &Value, keys: &[&str]) -> Value {
    let mut map = Map::new();
    for key in keys {
        map.insert(
            (*key).to_owned(),
            source.get(*key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(map)
}

/// Item fields shared by `info_get` / `info_update` / `info_capture`.
///
/// The core facade exposes aggregated [`LibraryItem`] rows rather than the
/// legacy Python item-detail dictionary, so `summary` is `null` and
/// `cloud_policy` comes from the row; every other field keeps the Python name.
pub(super) fn item_fields(item: &LibraryItem) -> Value {
    json!({
        "id": item.id,
        "title": item.title,
        "primary_type": item.primary_type.as_str(),
        "category": item.category,
        "format": item.format.map(|format| format.as_str()),
        "tags": item.tags,
        "summary": Value::Null,
        "current_revision": item.revision,
        "security_level": item.security_level.as_str(),
        "cloud_policy": item.cloud_policy.as_str(),
        "created_at": item.created_at,
        "updated_at": item.updated_at,
        "deleted_at": item.deleted_at,
    })
}

/// One source row in the Python `[{id, kind, uri, source_app, captured_at}]`
/// shape. The aggregated core row keeps one source descriptor, so the id and
/// source app are surfaced as `null` instead of being invented.
pub(super) fn item_sources(item: &LibraryItem) -> Value {
    let uri = item
        .source
        .location
        .clone()
        .unwrap_or_else(|| item.source.label.clone());
    json!([{
        "id": Value::Null,
        "kind": item.source.kind.as_str(),
        "uri": uri,
        "source_app": Value::Null,
        "captured_at": item.created_at,
    }])
}

/// The whitelisted item field subset returned by `info_update`.
pub(super) fn item_subset(detail: &Value) -> Value {
    let mut map = Map::new();
    for key in [
        "id",
        "title",
        "primary_type",
        "category",
        "tags",
        "summary",
        "current_revision",
        "updated_at",
    ] {
        map.insert(
            key.to_owned(),
            detail.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(map)
}

pub(super) fn document_payload(
    item: &LibraryItem,
    include_text: bool,
    offset: usize,
    text_limit: usize,
) -> Value {
    if item.content.is_empty() {
        return Value::Null;
    }
    let full_text = &item.content;
    let total_chars = full_text.chars().count();
    let clipped_offset = offset.min(total_chars);
    let (text, text_truncated, next_offset) = if include_text {
        let remaining = total_chars.saturating_sub(clipped_offset);
        let text_truncated = remaining > text_limit;
        let page: String = full_text
            .chars()
            .skip(clipped_offset)
            .take(text_limit)
            .collect();
        let taken = page.chars().count();
        let next_offset = if clipped_offset + taken < total_chars {
            Some(clipped_offset + taken)
        } else {
            None
        };
        (page, text_truncated, next_offset)
    } else {
        (String::new(), false, None)
    };
    let mut doc = Map::new();
    doc.insert("document_id".to_owned(), Value::Null);
    doc.insert("revision".to_owned(), json!(item.revision));
    doc.insert("parser_id".to_owned(), Value::Null);
    doc.insert("content_hash".to_owned(), Value::Null);
    doc.insert("source_locator".to_owned(), json!(item.source.location));
    doc.insert("text".to_owned(), Value::String(text));
    doc.insert("text_truncated".to_owned(), Value::Bool(text_truncated));
    doc.insert("total_chars".to_owned(), json!(total_chars));
    doc.insert("offset".to_owned(), json!(clipped_offset));
    if let Some(next) = next_offset {
        doc.insert("next_offset".to_owned(), json!(next));
    }
    Value::Object(doc)
}

/// Drop the free-text job error message from a memory status payload.
pub(super) fn strip_job_error_messages(payload: &mut Value) {
    let Value::Object(fields) = payload else {
        return;
    };
    let Some(Value::Object(jobs)) = fields.get_mut("jobs") else {
        return;
    };
    for bucket in jobs.values_mut() {
        let Value::Object(bucket_fields) = bucket else {
            continue;
        };
        if let Some(Value::Object(latest)) = bucket_fields.get_mut("latest") {
            latest.remove("error_message");
        }
    }
}

const VECTOR_SUMMARY_KEYS: [&str; 9] = [
    "status",
    "generation",
    "chunk_count",
    "expected_chunk_count",
    "pending_chunks",
    "provider_id",
    "model",
    "dimensions",
    "usable",
];

pub(super) fn vector_summary(vector: &Value) -> Value {
    let mut map = Map::new();
    if let Value::Object(source) = vector {
        for key in VECTOR_SUMMARY_KEYS {
            if let Some(value) = source.get(key) {
                map.insert(key.to_owned(), value.clone());
            }
        }
    }
    Value::Object(map)
}

pub(super) fn build_filters(
    item_type: Option<&str>,
    category: Option<&str>,
    tags: Option<&[String]>,
) -> Result<SearchFilters, IwError> {
    let mut builder = SearchFilters::builder();
    if let Some(raw) = item_type {
        builder = builder.item_type(ItemType::parse(raw, "item_type")?);
    }
    builder = builder.category(category)?;
    builder = builder.tags(tags.unwrap_or(&[]))?;
    builder.build()
}
