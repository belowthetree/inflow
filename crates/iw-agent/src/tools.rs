//! Real information tools bound to [`InfoPort`] and [`MemoryReadPort`].
//!
//! [`build_info_tools`] is the only place the agent layer attaches real
//! capabilities to the registry. Every handler is deliberately thin: it
//! validates and clamps the model-provided arguments, calls exactly one port
//! method, and returns JSON. Handlers never touch a database, file or network
//! transport; `iw-core` implements the ports in a later batch. Domain errors
//! are *not* caught here: they propagate unchanged so the registry turns them
//! into the frozen `{"ok": false, "error": {...}}` envelope and audits the
//! attempt.
//!
//! ## Permission boundaries
//!
//! * The four read tools are registered unconditionally and require
//!   `info:read` (the default policy scope).
//! * `info_capture`/`info_update` are registered only with `allow_writes` and
//!   require `info:write`; writes stay denied by default because
//!   [`AgentPolicy::default`](crate::AgentPolicy) has `allow_writes == false`.
//! * `memory_find`/`memory_read` are registered only when `allow_memory` is set
//!   *and* a [`MemoryReadPort`] is supplied. They require the separate
//!   `memory:read` scope, which is never implied by `info:read`.
//!
//! ## Stable tool payloads
//!
//! | tool | payload |
//! | --- | --- |
//! | `info_search` | `{ok, query, count, hits, degraded, degraded_reason}` |
//! | `info_ask` | `{ok, status, answer, citations, grounded, mode, degraded, degraded_reason}` |
//! | `info_get` | `{ok, item_id, item, sources, document}` |
//! | `info_job_status` | `{ok, job}` |
//! | `info_capture` | `{ok, item_id, captured: "text", item}` |
//! | `info_update` | `{ok, item_id, revision, item}` |
//! | `memory_find` | `{ok, count, entries, offset}` |
//! | `memory_read` | `{ok, reference, current, content, entry}` |
//!
//! The jobs payload wraps the single job returned by
//! [`InfoPort::job_status`]; unlike the Python multi-job tool this port can
//! only query one job id, so the wrapper is a single `job` object.
//!
//! ## Persistent-memory audit whitelists
//!
//! Memory tools record only numeric budgets (`{limit, offset}`) and a fixed
//! flat whitelist of error details. Query text, references, titles, content
//! and cursors never reach the audit log even though the model supplied them.

use std::sync::Arc;

use iw_domain::enums::ItemType;
use iw_domain::models::JsonMap;
use iw_domain::retrieval::SearchFilters;
use iw_domain::{IwError, Result};
use iw_rag::{AnswerMode, SearchMode};
use serde_json::{json, Value};

use crate::contracts::{InfoPort, MemoryReadPort, Risk, ToolSpec};
use crate::registry::ToolRegistry;

/// Scope required by the four read-only information tools.
pub const READ_SCOPE: &str = "info:read";
/// Scope required by the optional capture/update write tools.
pub const WRITE_SCOPE: &str = "info:write";
/// Scope required by the optional persistent-memory read tools.
pub const MEMORY_READ_SCOPE: &str = "memory:read";

/// Default `info_search` hit limit (matches the Python tool).
pub const DEFAULT_SEARCH_LIMIT: u32 = 10;
/// Maximum `info_search` hit limit (matches the Python tool).
pub const MAX_SEARCH_LIMIT: u32 = 20;
/// Default `info_ask` retrieval limit (matches the Python tool).
pub const DEFAULT_ASK_LIMIT: u32 = 8;
/// Maximum `info_ask` retrieval limit (matches the Python tool).
pub const MAX_ASK_LIMIT: u32 = 20;
/// Default `memory_find` entry limit (matches the Python tool).
pub const DEFAULT_MEMORY_FIND_LIMIT: u32 = 10;
/// Maximum `memory_find` entry limit; out-of-range budgets are rejected.
pub const MAX_MEMORY_FIND_LIMIT: u32 = 100;
/// Maximum `memory_find` offset; out-of-range offsets are rejected.
pub const MAX_MEMORY_FIND_OFFSET: u32 = 1_000_000;

/// Longest snippet kept for one search hit.
const MAX_SNIPPET_CHARS: usize = 400;
/// Longest extractive/LLM answer kept by `info_ask`.
const MAX_ANSWER_CHARS: usize = 4_000;
/// Maximum number of citations kept by `info_ask`.
const MAX_CITATIONS: usize = 12;
/// Longest canonical document text returned by `info_get`.
const MAX_DOCUMENT_TEXT: usize = 4_000;
/// Longest title accepted by `info_capture`/`info_update` schemas.
const MAX_TITLE_CHARS: u32 = 500;
/// Longest inline text accepted by `info_capture`.
const MAX_CAPTURE_TEXT_CHARS: u32 = 200_000;
/// Longest query/question accepted by the read schemas.
const MAX_QUERY_CHARS: u32 = 2_000;

/// Item metadata exposed by `info_get` and the write tools.
const ITEM_KEYS: [&str; 13] = [
    "id",
    "title",
    "primary_type",
    "category",
    "format",
    "tags",
    "summary",
    "current_revision",
    "security_level",
    "cloud_policy",
    "created_at",
    "updated_at",
    "deleted_at",
];

/// One search hit exposed to the model (never the raw chunk content).
const HIT_KEYS: [&str; 13] = [
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "primary_type",
    "category",
    "tags",
    "snippet",
    "score",
    "source_locator",
    "fts_rank",
    "vector_rank",
    "vector_similarity",
];

/// One numbered answer citation exposed to the model.
const CITATION_KEYS: [&str; 7] = [
    "index",
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "source_locator",
    "snippet",
];

/// One item source exposed by `info_get`.
const SOURCE_KEYS: [&str; 5] = ["id", "kind", "uri", "captured_at", "source_app"];

/// Memory entry fields exposed by `memory_find` (no content).
const MEMORY_ENTRY_KEYS: [&str; 15] = [
    "entry_id",
    "kind",
    "status",
    "origin",
    "is_derived",
    "title",
    "intent",
    "pinned",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "revision",
    "last_activity_at",
    "updated_at",
    "ref",
];

/// Memory entry summary exposed alongside `memory_read` content.
const MEMORY_READ_ENTRY_KEYS: [&str; 10] = [
    "entry_id",
    "kind",
    "status",
    "title",
    "revision",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "pinned",
    "content_length",
];

/// Audit whitelist for memory tools: numeric budgets only.
const MEMORY_AUDIT_ARGUMENTS: [&str; 2] = ["limit", "offset"];

/// Error-detail whitelist for memory tools: flat, non-content metadata only.
const MEMORY_AUDIT_DETAILS: [&str; 13] = [
    "audience",
    "entry_id",
    "expected",
    "field",
    "intent",
    "kind",
    "limit",
    "max",
    "offset",
    "operation",
    "reason",
    "revision",
    "status",
];

const SEARCH_DESCRIPTION: &str = "Search the user's local information library (notes, files, web pages) by keywords. Returns ranked hits with item ids, snippets, and citation metadata; use info_get for full text.";
const GET_DESCRIPTION: &str = "Read one item from the local information library: metadata, sources, and the latest canonical text.";
const ASK_DESCRIPTION: &str = "Ask a question and answer it only from retrieved local evidence. Returns status, answer, and numbered citations. The default extractive mode is fully offline.";
const JOB_STATUS_DESCRIPTION: &str = "Check one background parsing/embedding job by job id.";
const CAPTURE_DESCRIPTION: &str =
    "Save new text into the local information library. Requires write permission.";
const UPDATE_DESCRIPTION: &str = "Update an item's title/summary/category/tags using its current revision for optimistic concurrency. Requires write permission and explicit confirmation.";
const MEMORY_FIND_DESCRIPTION: &str = "Find semantic memories the user has stored (notes, preferences, learned demand summaries). Returns entry ids, titles, status and opaque refs; use memory_read for content. Requires the memory:read scope.";
const MEMORY_READ_DESCRIPTION: &str = "Read one stored semantic memory by its opaque reference (from memory_find). Returns the revision text and an entry summary. Requires the memory:read scope.";

/// Build the registry of real information tools for `info`.
///
/// `memory` supplies the optional persistent-memory read seam; memory tools are
/// registered only when both `allow_memory` is true and a port is present.
/// Write tools are registered only when `allow_writes` is true; registration is
/// not permission — the registry still enforces scopes and confirmation.
///
/// # Errors
///
/// `internal_error` when a static tool definition is malformed (a programming
/// error, not caller input); `validation_error` never originates here.
pub fn build_info_tools(
    info: Arc<dyn InfoPort>,
    memory: Option<Arc<dyn MemoryReadPort>>,
    allow_writes: bool,
    allow_memory: bool,
) -> Result<ToolRegistry> {
    let mut registry = ToolRegistry::new();
    register_read_tools(&mut registry, Arc::clone(&info))?;
    if allow_memory {
        if let Some(memory) = memory {
            register_memory_tools(&mut registry, memory)?;
        }
    }
    if allow_writes {
        register_write_tools(&mut registry, info)?;
    }
    Ok(registry)
}

// ----------------------------------------------------------------------
// Registration
// ----------------------------------------------------------------------

fn register_read_tools(registry: &mut ToolRegistry, info: Arc<dyn InfoPort>) -> Result<()> {
    let search = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_search",
            SEARCH_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keyword query treated as literal words.",
                        "maxLength": MAX_QUERY_CHARS,
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_SEARCH_LIMIT,
                        "description": "Maximum number of hits (default 10).",
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["hybrid", "fts", "vector"],
                        "description": "hybrid (default), fts, or vector only.",
                    },
                    "item_type": {
                        "type": "string",
                        "description": "Optional item type filter, e.g. note or webpage.",
                    },
                    "category": {
                        "type": "string",
                        "description": "Optional category filter.",
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "string"},
                        "maxItems": 8,
                        "description": "Optional tag filter (all tags must match).",
                    },
                },
                "required": ["query"],
            }))?,
        )?,
        move |arguments, _context| handle_search(search.as_ref(), arguments),
    )?;

    let get = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_get",
            GET_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Item id returned by info_search or info_capture.",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, _context| handle_get(get.as_ref(), arguments),
    )?;

    let ask = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_ask",
            ASK_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "Natural-language question.",
                        "maxLength": MAX_QUERY_CHARS,
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_ASK_LIMIT,
                        "description": "Maximum retrieved chunks (default 8).",
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["auto", "extractive", "llm"],
                        "description": "extractive (default, offline) or auto/llm when a model was explicitly configured.",
                    },
                    "item_type": {
                        "type": "string",
                        "description": "Optional item type filter, e.g. note or webpage.",
                    },
                    "category": {
                        "type": "string",
                        "description": "Optional category filter.",
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "string"},
                        "maxItems": 8,
                        "description": "Optional tag filter (all tags must match).",
                    },
                },
                "required": ["question"],
            }))?,
        )?,
        move |arguments, _context| handle_ask(ask.as_ref(), arguments),
    )?;

    registry.register(
        ToolSpec::new(
            "info_job_status",
            JOB_STATUS_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "job_id": {
                        "type": "string",
                        "description": "One background job id.",
                        "maxLength": 200,
                    },
                },
                "required": ["job_id"],
            }))?,
        )?,
        move |arguments, _context| handle_job_status(info.as_ref(), arguments),
    )?;
    Ok(())
}

fn register_memory_tools(
    registry: &mut ToolRegistry,
    memory: Arc<dyn MemoryReadPort>,
) -> Result<()> {
    let memory_spec = |name: &str, description: &str, parameters: Value| -> Result<ToolSpec> {
        let mut spec = ToolSpec::new(
            name,
            description,
            Risk::Read,
            [MEMORY_READ_SCOPE],
            object_schema(parameters)?,
        )?;
        spec.audit_arguments = Some(
            MEMORY_AUDIT_ARGUMENTS
                .iter()
                .map(|key| (*key).to_owned())
                .collect(),
        );
        spec.audit_error_details = Some(
            MEMORY_AUDIT_DETAILS
                .iter()
                .map(|key| (*key).to_owned())
                .collect(),
        );
        Ok(spec)
    };

    let find = Arc::clone(&memory);
    registry.register(
        memory_spec(
            "memory_find",
            MEMORY_FIND_DESCRIPTION,
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Literal words to look for in memory entries.",
                        "maxLength": MAX_QUERY_CHARS,
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum entries (default 10, max 100).",
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Entry offset for paging (default 0).",
                    },
                },
                "required": ["query"],
            }),
        )?,
        move |arguments, _context| handle_memory_find(find.as_ref(), arguments),
    )?;

    registry.register(
        memory_spec(
            "memory_read",
            MEMORY_READ_DESCRIPTION,
            json!({
                "type": "object",
                "properties": {
                    "reference": {
                        "type": "string",
                        "description": "Opaque reference returned by memory_find.",
                        "maxLength": 4_000,
                    },
                },
                "required": ["reference"],
            }),
        )?,
        move |arguments, _context| handle_memory_read(memory.as_ref(), arguments),
    )?;
    Ok(())
}

fn register_write_tools(registry: &mut ToolRegistry, info: Arc<dyn InfoPort>) -> Result<()> {
    let capture = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_capture",
            CAPTURE_DESCRIPTION,
            Risk::LowWrite,
            [WRITE_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "maxLength": MAX_CAPTURE_TEXT_CHARS,
                        "description": "Inline text to save.",
                    },
                    "title": {
                        "type": "string",
                        "maxLength": MAX_TITLE_CHARS,
                        "description": "Optional explicit title.",
                    },
                },
            }))?,
        )?,
        move |arguments, _context| handle_capture(capture.as_ref(), arguments),
    )?;

    registry.register(
        ToolSpec::new(
            "info_update",
            UPDATE_DESCRIPTION,
            Risk::HighWrite,
            [WRITE_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Item id returned by info_search or info_get.",
                    },
                    "expected_revision": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The revision the model believes is current.",
                    },
                    "patch": {
                        "type": "object",
                        "description": "Metadata fields to update.",
                        "properties": {
                            "title": {"type": "string", "maxLength": MAX_TITLE_CHARS},
                            "summary": {"type": "string", "maxLength": 4_000},
                            "category": {"type": "string", "maxLength": 120},
                            "tags": {
                                "type": "array",
                                "items": {"type": "string"},
                                "maxItems": 12,
                            },
                        },
                    },
                },
                "required": ["item_id", "expected_revision"],
            }))?,
        )?,
        move |arguments, _context| handle_update(info.as_ref(), arguments),
    )?;
    Ok(())
}

// ----------------------------------------------------------------------
// Read-only handlers
// ----------------------------------------------------------------------

fn handle_search(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let query = required_text(arguments, "query")?;
    let limit = bounded_u32(
        arguments,
        "limit",
        DEFAULT_SEARCH_LIMIT,
        1,
        MAX_SEARCH_LIMIT,
    )?;
    let mode = search_mode(arguments)?;
    let filters = search_filters(arguments)?;

    let payload = info.search_hybrid(&query, limit, mode, &filters)?;
    let hits: Vec<Value> = payload
        .get("hits")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .map(compact_hit)
                .collect()
        })
        .unwrap_or_default();
    let count = hits.len();
    let query_value = payload
        .get("query")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(query));
    let degraded = payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let degraded_reason = payload
        .get("degraded_reason")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "query": query_value,
        "count": count,
        "hits": hits,
        "degraded": degraded,
        "degraded_reason": degraded_reason,
    }))
}

fn handle_get(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let detail = info.get_item(&item_id)?;
    let item_id_value = detail
        .get("id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(item_id));
    let sources: Vec<Value> = detail
        .get("sources")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .map(|item| subset(item, &SOURCE_KEYS))
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "item_id": item_id_value,
        "item": subset(&detail, &ITEM_KEYS),
        "sources": sources,
        "document": latest_document(&detail),
    }))
}

fn handle_ask(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let question = required_text(arguments, "question")?;
    let limit = bounded_u32(arguments, "limit", DEFAULT_ASK_LIMIT, 1, MAX_ASK_LIMIT)?;
    let mode = answer_mode(arguments)?;
    let filters = search_filters(arguments)?;

    let payload = info.ask(&question, limit, mode, &filters)?;
    let answer = match payload.get("answer") {
        Some(Value::String(text)) => Value::String(clip_chars(text, MAX_ANSWER_CHARS)),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    let citations: Vec<Value> = payload
        .get("citations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_CITATIONS)
                .map(|item| subset(item, &CITATION_KEYS))
                .collect()
        })
        .unwrap_or_default();
    let grounded = payload
        .get("grounded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode_value = payload
        .get("mode")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or_else(|| Value::String(mode.as_str().to_owned()));
    let degraded = payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let degraded_reason = payload
        .get("degraded_reason")
        .cloned()
        .unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "status": payload.get("status").cloned().unwrap_or(Value::Null),
        "answer": answer,
        "citations": citations,
        "grounded": grounded,
        "mode": mode_value,
        "degraded": degraded,
        "degraded_reason": degraded_reason,
    }))
}

fn handle_job_status(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let job_id = required_text(arguments, "job_id")?;
    let job = info.job_status(&job_id)?;
    Ok(json!({"ok": true, "job": job}))
}

// ----------------------------------------------------------------------
// Persistent-memory handlers
// ----------------------------------------------------------------------

fn handle_memory_find(memory: &dyn MemoryReadPort, arguments: &JsonMap) -> Result<Value> {
    let query = required_text(arguments, "query")?;
    let limit = strict_u32(
        arguments,
        "limit",
        DEFAULT_MEMORY_FIND_LIMIT,
        1,
        MAX_MEMORY_FIND_LIMIT,
    )?;
    let offset = strict_u32(arguments, "offset", 0, 0, MAX_MEMORY_FIND_OFFSET)?;

    let payload = memory.find(&query, limit, offset)?;
    let entries: Vec<Value> = payload
        .get("entries")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .map(|item| subset(item, &MEMORY_ENTRY_KEYS))
                .collect()
        })
        .unwrap_or_default();
    let count = payload
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(entries.len() as u64);
    Ok(json!({
        "ok": true,
        "count": count,
        "entries": entries,
        "offset": offset,
    }))
}

fn handle_memory_read(memory: &dyn MemoryReadPort, arguments: &JsonMap) -> Result<Value> {
    let reference = required_text(arguments, "reference")?;
    let payload = memory.read(&reference)?;
    let reference_value = payload
        .get("ref")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(reference));
    let current = payload
        .get("current")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = payload
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let entry = payload
        .get("entry")
        .filter(|value| value.is_object())
        .map(|value| subset(value, &MEMORY_READ_ENTRY_KEYS))
        .unwrap_or_else(|| subset(&Value::Null, &MEMORY_READ_ENTRY_KEYS));
    Ok(json!({
        "ok": true,
        "reference": reference_value,
        "current": current,
        "content": content,
        "entry": entry,
    }))
}

// ----------------------------------------------------------------------
// Write handlers
// ----------------------------------------------------------------------

fn handle_capture(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    // Preserve the caller's text verbatim (Python does too) but reject
    // whitespace-only captures.
    let Some(text) = arguments.get("text").and_then(Value::as_str) else {
        return Err(IwError::validation("text", "provide text to capture"));
    };
    if text.trim().is_empty() {
        return Err(IwError::validation("text", "provide text to capture"));
    }
    let title = optional_text(arguments, "title")?;
    let item = info.capture_text(text, title.as_deref())?;
    let item_id = item.get("id").cloned().unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "item_id": item_id,
        "captured": "text",
        "item": subset(&item, &ITEM_KEYS),
    }))
}

fn handle_update(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let expected_revision = positive_u32(arguments, "expected_revision")?;
    let patch = arguments
        .get("patch")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let updated = info.update_item(&item_id, expected_revision, &patch)?;
    let item_id_value = updated
        .get("id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(item_id));
    Ok(json!({
        "ok": true,
        "item_id": item_id_value,
        "revision": updated.get("current_revision").cloned().unwrap_or(Value::Null),
        "item": subset(&updated, &ITEM_KEYS),
    }))
}

// ----------------------------------------------------------------------
// Argument helpers
// ----------------------------------------------------------------------

fn required_text(arguments: &JsonMap, field: &str) -> Result<String> {
    let Some(value) = arguments.get(field) else {
        return Err(IwError::validation(field, format!("{field} is required")));
    };
    let Some(text) = value.as_str() else {
        return Err(IwError::validation(field, format!("{field} must be text")));
    };
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must not be empty"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn optional_text(arguments: &JsonMap, field: &str) -> Result<Option<String>> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let cleaned = text.trim();
            Ok(if cleaned.is_empty() {
                None
            } else {
                Some(cleaned.to_owned())
            })
        }
        Some(_other) => Err(IwError::validation(field, format!("{field} must be text"))),
    }
}

/// Python-compatible bounded integer: below `minimum` is an error, above
/// `maximum` is clamped (the registry subset does not enforce `minimum`).
fn bounded_u32(
    arguments: &JsonMap,
    field: &str,
    default: u32,
    minimum: u32,
    maximum: u32,
) -> Result<u32> {
    let Some(value) = arguments.get(field) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    let number = value
        .as_i64()
        .ok_or_else(|| IwError::validation(field, format!("{field} must be an integer")))?;
    if number < i64::from(minimum) {
        return Err(IwError::validation(
            field,
            format!("{field} must be at least {minimum}"),
        ));
    }
    let clamped = number.min(i64::from(maximum));
    u32::try_from(clamped)
        .map_err(|_| IwError::validation(field, format!("{field} is out of range")))
}

/// Strict integer: any out-of-range value is a validation error (memory
/// budgets must never be silently clamped).
fn strict_u32(
    arguments: &JsonMap,
    field: &str,
    default: u32,
    minimum: u32,
    maximum: u32,
) -> Result<u32> {
    let Some(value) = arguments.get(field) else {
        return Ok(default);
    };
    if value.is_null() {
        return Ok(default);
    }
    let number = value
        .as_i64()
        .ok_or_else(|| IwError::validation(field, format!("{field} must be an integer")))?;
    if number < i64::from(minimum) || number > i64::from(maximum) {
        return Err(IwError::validation(
            field,
            format!("{field} must be between {minimum} and {maximum}"),
        )
        .with_detail("min", minimum)
        .with_detail("max", maximum));
    }
    u32::try_from(number)
        .map_err(|_| IwError::validation(field, format!("{field} is out of range")))
}

fn positive_u32(arguments: &JsonMap, field: &str) -> Result<u32> {
    let Some(value) = arguments.get(field) else {
        return Err(IwError::validation(
            field,
            format!("{field} must be a positive integer"),
        ));
    };
    let Some(number) = value.as_u64().filter(|number| *number >= 1) else {
        return Err(IwError::validation(
            field,
            format!("{field} must be a positive integer"),
        ));
    };
    u32::try_from(number).map_err(|_| IwError::validation(field, format!("{field} is too large")))
}

fn search_mode(arguments: &JsonMap) -> Result<SearchMode> {
    match optional_text(arguments, "mode")? {
        Some(value) => SearchMode::parse(&value),
        None => Ok(SearchMode::Hybrid),
    }
}

fn answer_mode(arguments: &JsonMap) -> Result<AnswerMode> {
    match optional_text(arguments, "mode")? {
        Some(value) => AnswerMode::parse(&value),
        None => Ok(AnswerMode::Extractive),
    }
}

fn optional_tags(arguments: &JsonMap) -> Result<Vec<String>> {
    match arguments.get("tags") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut tags = Vec::with_capacity(items.len());
            for item in items {
                let Some(tag) = item.as_str() else {
                    return Err(IwError::validation(
                        "tags",
                        "tags must be a list of strings",
                    ));
                };
                tags.push(tag.to_owned());
            }
            Ok(tags)
        }
        Some(_other) => Err(IwError::validation(
            "tags",
            "tags must be a list of strings",
        )),
    }
}

fn search_filters(arguments: &JsonMap) -> Result<SearchFilters> {
    let item_type = optional_text(arguments, "item_type")?
        .map(|value| ItemType::parse(&value, "item_type"))
        .transpose()?;
    let category = optional_text(arguments, "category")?;
    let tags = optional_tags(arguments)?;
    let mut builder = SearchFilters::builder();
    if let Some(item_type) = item_type {
        builder = builder.item_type(item_type);
    }
    builder = builder.category(category.as_deref())?;
    builder = builder.tags(&tags)?;
    builder.build()
}

// ----------------------------------------------------------------------
// Payload helpers
// ----------------------------------------------------------------------

/// Copy only `keys` from an object payload; missing keys become explicit
/// `null` so the model-visible shape is stable.
fn subset(value: &Value, keys: &[&str]) -> Value {
    let mut output = JsonMap::new();
    for key in keys {
        output.insert(
            (*key).to_owned(),
            value.get(*key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(output)
}

fn compact_hit(hit: &Value) -> Value {
    let mut compact = match subset(hit, &HIT_KEYS) {
        Value::Object(mapping) => mapping,
        _other => JsonMap::new(),
    };
    if let Some(Value::String(snippet)) = compact.get("snippet") {
        if snippet.chars().count() > MAX_SNIPPET_CHARS {
            compact.insert(
                "snippet".to_owned(),
                Value::String(clip_chars(snippet, MAX_SNIPPET_CHARS)),
            );
        }
    }
    Value::Object(compact)
}

fn clip_chars(text: &str, maximum: usize) -> String {
    text.chars().take(maximum).collect()
}

/// Latest canonical document summary, mirroring the Python tool.
fn latest_document(detail: &Value) -> Value {
    let Some(documents) = detail.get("documents").and_then(Value::as_array) else {
        return Value::Null;
    };
    let candidates: Vec<&Value> = documents
        .iter()
        .filter(|document| document.is_object())
        .collect();
    if candidates.is_empty() {
        return Value::Null;
    }
    let latest_id = detail.get("latest_document_id").and_then(Value::as_str);
    let chosen = latest_id
        .and_then(|id| {
            candidates
                .iter()
                .copied()
                .find(|document| document.get("id").and_then(Value::as_str) == Some(id))
        })
        .unwrap_or_else(|| newest_document(&candidates));
    let raw_text = chosen
        .get("canonical_text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let truncated = raw_text.chars().count() > MAX_DOCUMENT_TEXT;
    json!({
        "document_id": chosen.get("id").cloned().unwrap_or(Value::Null),
        "revision": chosen.get("revision").cloned().unwrap_or(Value::Null),
        "text": if truncated {
            Value::String(clip_chars(raw_text, MAX_DOCUMENT_TEXT))
        } else {
            Value::String(raw_text.to_owned())
        },
        "text_truncated": truncated,
        "source_locator": chosen.get("source_locator").cloned().unwrap_or(Value::Null),
    })
}

/// Highest-revision document; ties keep the first occurrence (like Python).
fn newest_document<'a>(documents: &[&'a Value]) -> &'a Value {
    let mut best = documents[0];
    let mut best_revision = best.get("revision").and_then(Value::as_u64).unwrap_or(0);
    for document in &documents[1..] {
        let revision = document
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if revision > best_revision {
            best = document;
            best_revision = revision;
        }
    }
    best
}

/// Convert a static JSON schema literal into the registry's map form.
fn object_schema(value: Value) -> Result<JsonMap> {
    match value {
        Value::Object(mapping) => Ok(mapping),
        _other => Err(IwError::internal("tool schema must be a JSON object")),
    }
}
