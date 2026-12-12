//! Real information tools bound to [`InfoPort`], [`MemoryReadPort`] and
//! [`MemoryWritePort`].
//!
//! [`build_info_tools`] is the only place the agent layer attaches real
//! capabilities to the registry. Every handler is deliberately thin: it
//! validates and clamps the model-provided arguments, calls exactly one port
//! method, and returns JSON. Handlers never touch a database, file or network
//! transport; `inflow-core` implements the ports in a later batch. Domain errors
//! are *not* caught here: they propagate unchanged so the registry turns them
//! into the frozen `{"ok": false, "error": {...}}` envelope and audits the
//! attempt.
//!
//! ## Permission boundaries
//!
//! * The eight read tools are registered unconditionally and require
//!   `info:read` (the default policy scope).
//! * `info_capture`/`info_update` are registered only with `allow_writes` and
//!   require `info:write`; writes stay denied by default because
//!   [`AgentPolicy::default`](crate::AgentPolicy) has `allow_writes == false`.
//! * `memory_find`/`memory_read` are registered only when `allow_memory` is set
//!   *and* a [`MemoryReadPort`] is supplied. They require the separate
//!   `memory:read` scope, which is never implied by `info:read`.
//! * `memory_upsert`/`memory_feedback` are registered when a
//!   [`MemoryWritePort`] is supplied. They are `high_write` under the separate
//!   `memory:write` scope and always require explicit confirmation, so the
//!   registry's `allow_writes` check and the confirmation gate both have to pass
//!   before the model can write memory.
//!
//! ## Stable tool payloads
//!
//! | tool | payload |
//! | --- | --- |
//! | `info_search` | `{ok, query, count, hits, degraded, degraded_reason, expansion}` |
//! | `info_ask` | `{ok, status, answer, citations, grounded, mode, degraded, degraded_reason}` |
//! | `info_get` | `{ok, item_id, item, sources, document, narratives, related}` |
//! | `info_job_status` | `{ok, job}` |
//! | `info_categories` | `{ok, count, categories}` |
//! | `info_narratives_for_item` | `{ok, item_id, count, narratives}` |
//! | `info_relations_for_item` | `{ok, item_id, count, relations}` |
//! | `info_entity_search` | `{ok, query, kind, total, hits}` |
//! | `info_capture` | `{ok, item_id, captured: "text", item}` |
//! | `info_update` | `{ok, item_id, revision, item}` |
//! | `memory_find` | `{ok, count, entries, offset}` |
//! | `memory_read` | `{ok, reference, current, content, entry}` |
//! | `memory_upsert` | `{ok, entry}` |
//! | `memory_feedback` | `{ok, entry}` |
//!
//! The jobs payload wraps the single job returned by
//! [`InfoPort::job_status`]; unlike the Python multi-job tool this port can
//! only query one job id, so the wrapper is a single `job` object.
//!
//! ## Persistent-memory audit whitelists
//!
//! Memory tools record only numeric budgets (`{limit, offset}`), the upsert
//! `{kind, intent}` / feedback `{entry_id, action, expected_revision}` pairs and
//! a fixed flat whitelist of error details. Query text, references, titles,
//! content, cursors and memory bodies never reach the audit log even though the
//! model supplied them.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use inflow_domain::enums::ItemType;
use inflow_domain::models::JsonMap;
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_rag::{AnswerMode, SearchMode};
use serde_json::{json, Value};

use std::collections::HashMap;

use crate::contracts::{
    InfoPort, MemoryReadPort, MemoryWritePort, PresentationPort, Risk, ToolContext, ToolSpec,
};
use crate::registry::{ToolHandlerOutput, ToolRegistry};

/// Scope required by the four read-only information tools.
pub const READ_SCOPE: &str = "info:read";
/// Scope required by the optional capture/update write tools.
pub const WRITE_SCOPE: &str = "info:write";
/// Scope required by the optional persistent-memory read tools.
pub const MEMORY_READ_SCOPE: &str = "memory:read";
/// Scope required by the optional persistent-memory write tools.
pub const MEMORY_WRITE_SCOPE: &str = "memory:write";
/// Scope required by the desktop UI presentation tool (`ui_present`).
pub const UI_PRESENT_SCOPE: &str = "ui:present";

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
/// Default `info_entity_search` hit limit.
pub const DEFAULT_ENTITY_SEARCH_LIMIT: u32 = 10;
/// Maximum `info_entity_search` hit limit; out-of-range limits are rejected.
pub const MAX_ENTITY_SEARCH_LIMIT: u32 = 20;
/// Maximum narratives kept by `info_narratives_for_item` and `info_get`.
pub const MAX_TOOL_NARRATIVES: usize = 5;
/// Maximum relations kept by `info_relations_for_item` and `info_get`.
pub const MAX_TOOL_RELATIONS: usize = 10;
/// Maximum categories kept by `info_categories`.
pub const MAX_TOOL_CATEGORIES: usize = 50;
/// Entity hits requested per kind before expansion.
pub const ENTITY_EXPANSION_LIMIT: u32 = 5;
/// Lowest entity similarity that may drive a filtered search.
pub const ENTITY_EXPANSION_MIN_SCORE: f64 = 0.5;
/// Most labels used per kind, so one search never fans out without bound.
pub const ENTITY_EXPANSION_MAX_LABELS: usize = 2;

/// Total serialized budget for the `info_search` tool response envelope.
const MAX_SEARCH_RESPONSE_CHARS: usize = 5_500;
/// Adaptive per-hit snippet caps depending on result cardinality.
const MAX_SNIPPET_CHARS_HIGH: usize = 360;
const MAX_SNIPPET_CHARS_MED: usize = 220;
const MAX_SNIPPET_CHARS_LOW: usize = 140;
/// Default and bounded character limits for paginated `info_get` text.
const DEFAULT_GET_TEXT_CHARS: u32 = 4_000;
const MIN_GET_TEXT_CHARS: u32 = 200;
const MAX_GET_TEXT_CHARS: u32 = 6_000;
const MAX_GET_OFFSET_CHARS: u32 = 1_000_000;
/// Pagination bounds for `info_folder_entries`.
const DEFAULT_FOLDER_ENTRIES_LIMIT: u32 = 20;
const MAX_FOLDER_ENTRIES_LIMIT: u32 = 50;
const MAX_FOLDER_ENTRIES_OFFSET: u32 = 100_000;
const MAX_FOLDER_EXCERPT_CHARS: usize = 160;
const MAX_FILTER_SHORT_CHARS: usize = 64;
const MAX_ENTRY_ID_CHARS: usize = 200;

/// Longest extractive/LLM answer kept by `info_ask`.
const MAX_ANSWER_CHARS: usize = 4_000;
/// Maximum number of citations kept by `info_ask`.
const MAX_CITATIONS: usize = 12;
/// Longest title accepted by `info_capture`/`info_update` schemas.
const MAX_TITLE_CHARS: u32 = 500;
/// Longest inline text accepted by `info_capture`.
const MAX_CAPTURE_TEXT_CHARS: u32 = 200_000;
/// Longest query/question accepted by the read schemas.
const MAX_QUERY_CHARS: u32 = 2_000;
/// Maximum narrative members kept by one model-visible narrative.
const MAX_NARRATIVE_ITEM_IDS: usize = 12;
/// Longest narrative title kept for the model.
const MAX_NARRATIVE_TITLE_CHARS: usize = 200;
/// Longest narrative purpose kept for the model.
const MAX_NARRATIVE_PURPOSE_CHARS: usize = 500;
/// Longest narrative summary kept for the model.
const MAX_NARRATIVE_SUMMARY_CHARS: usize = 800;
/// Longest memory title accepted by `memory_upsert`.
const MAX_MEMORY_TITLE_CHARS: u32 = 200;
/// Longest memory content accepted by `memory_upsert`.
const MAX_MEMORY_CONTENT_CHARS: u32 = 2_000;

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

/// One narrative reference inside `info_get` (no membership list).
const NARRATIVE_REF_KEYS: [&str; 4] = ["id", "title", "purpose", "summary"];

/// The entity kinds `info_entity_search` accepts.
const ENTITY_KINDS: [&str; 3] = ["category", "tag", "narrative"];

/// The entity kinds that can filter an `info_search` expansion search.
const EXPANSION_KINDS: [&str; 2] = ["category", "tag"];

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

/// Audit whitelist for `memory_upsert`: the kind and the optional intent only.
///
/// `title` and `content` are deliberately absent: they are the user's semantic
/// content and must never reach the audit log.
const MEMORY_UPSERT_AUDIT_ARGUMENTS: [&str; 2] = ["kind", "intent"];

/// Audit whitelist for `memory_feedback`: the entry, the action and the revision.
const MEMORY_FEEDBACK_AUDIT_ARGUMENTS: [&str; 3] = ["entry_id", "action", "expected_revision"];

/// The entry kinds an agent may ask to remember.
const MEMORY_WRITE_KINDS: [&str; 2] = ["preference", "note"];

/// The only feedback actions an agent may perform (a user stays authoritative).
const MEMORY_WRITE_ACTIONS: [&str; 2] = ["confirm", "pin"];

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

const SEARCH_DESCRIPTION: &str = "Search the user's local information library (notes, files, web pages, folders, images) by keywords. Returns item-deduplicated hits with snippets, match signals, folder child matches, and lightweight preview handles within a compact budget; use info_get, info_folder_entries, or info_view_image for details. Set expand_entities=false to skip category/tag entity expansion.";
const GET_DESCRIPTION: &str = "Read one item from the local information library: metadata, sources, optional folder summary, lightweight image preview handles, and paginated canonical text (via offset and max_chars).";
const FOLDER_ENTRIES_DESCRIPTION: &str = "List or search files and subfolders inside one scanned folder item. Supports substring query filtering, entry kind filtering, and pagination.";
const VIEW_IMAGE_DESCRIPTION: &str = "Inspect a bounded JPEG preview of an image item or a visual file inside a scanned folder (returns image context out-of-band to vision-capable models). Use detail='low' first and detail='high' only when fine visual detail is needed.";
const ASK_DESCRIPTION: &str = "Ask a question and answer it only from retrieved local evidence. Returns status, answer, and numbered citations. The default extractive mode is fully offline.";
const JOB_STATUS_DESCRIPTION: &str = "Check one background parsing/embedding job by job id.";
const CAPTURE_DESCRIPTION: &str =
    "Save new text into the local information library. Requires write permission.";
const UPDATE_DESCRIPTION: &str = "Update an item's title/summary/category/tags using its current revision for optimistic concurrency. Requires write permission and explicit confirmation.";
const MEMORY_FIND_DESCRIPTION: &str = "Find semantic memories the user has stored (notes, preferences, learned demand summaries). Returns entry ids, titles, status and opaque refs; use memory_read for content. Requires the memory:read scope.";
const MEMORY_READ_DESCRIPTION: &str = "Read one stored semantic memory by its opaque reference (from memory_find). Returns the revision text and an entry summary. Requires the memory:read scope.";
const MEMORY_UPSERT_DESCRIPTION: &str = "Propose one new memory entry (a preference or a note) for the user to confirm. The entry starts as a candidate and stays invisible to retrieval and context until the user confirms it. Ask the user first: this is a high-risk write that the host must explicitly confirm, and it never modifies an existing entry. Requires the memory:write scope.";
const MEMORY_FEEDBACK_DESCRIPTION: &str = "Confirm or pin one stored memory entry using its current revision. Confirming activates a candidate so later runs may use it; an agent may never reject or unpin. Requires the memory:write scope and explicit confirmation.";
const CATEGORIES_DESCRIPTION: &str = "List the categories of the local library with their visible item counts, largest first. Use it to learn the category vocabulary before filtering info_search.";
const NARRATIVES_FOR_ITEM_DESCRIPTION: &str = "List the narratives (recurring projects or topics, with the purpose they serve) that contain one item. Use it when the question asks what an item is for or which bigger topic it belongs to.";
const RELATIONS_FOR_ITEM_DESCRIPTION: &str = "List the items related to one item with the relation kind, score and the shared category or tags behind the link. Use it when the question asks what else is related to an item.";
const ENTITY_SEARCH_DESCRIPTION: &str = "Semantic search over the library's pipeline entities: categories, tags and narratives. Maps a natural-language question to the closest labels or narratives so they can filter info_search.";

/// Build the registry of real information tools for `info`.
///
/// `memory` supplies the optional persistent-memory read seam; memory tools are
/// registered only when both `allow_memory` is true and a port is present.
/// Write tools are registered only when `allow_writes` is true; registration is
/// not permission — the registry still enforces scopes and confirmation.
///
/// `memory_write` supplies the optional memory-write seam. When it is present the
/// two memory write tools are registered (and the caller is expected to grant
/// `memory:write`); they stay subject to the registry's `policy.allow_writes`
/// check and to explicit confirmation on every call, so a read-only policy still
/// denies them and an unconfirmed call is rejected before the port is reached.
///
/// # Errors
///
/// `internal_error` when a static tool definition is malformed (a programming
/// error, not caller input); `validation_error` never originates here.
pub fn build_info_tools(
    info: Arc<dyn InfoPort>,
    memory: Option<Arc<dyn MemoryReadPort>>,
    memory_write: Option<Arc<dyn MemoryWritePort>>,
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
        register_write_tools(&mut registry, Arc::clone(&info))?;
    }
    if let Some(memory_write) = memory_write {
        register_memory_write_tools(&mut registry, memory_write)?;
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
                    "expand_entities": {
                        "type": "boolean",
                        "default": true,
                        "description": "Expand the query with category / tag entity search and merge the label-filtered results (default true); expand_entities=false runs one plain search.",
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
                    "updated_after": {
                        "type": "string",
                        "description": "Optional inclusive lower bound on updated_at (RFC 3339, e.g. 2026-01-01T00:00:00Z).",
                    },
                    "updated_before": {
                        "type": "string",
                        "description": "Optional inclusive upper bound on updated_at (RFC 3339). Must not be earlier than updated_after.",
                    },
                },
                "required": ["query"],
            }))?,
        )?,
        move |arguments, context| handle_search(search.as_ref(), arguments, context),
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
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_GET_OFFSET_CHARS,
                        "description": "Zero-based character offset into the latest canonical document text (default 0).",
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": MIN_GET_TEXT_CHARS,
                        "maximum": MAX_GET_TEXT_CHARS,
                        "description": "Maximum characters returned from canonical document text (default 4000, max 6000).",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, context| handle_get(get.as_ref(), arguments, context),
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

    let jobs = Arc::clone(&info);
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
        move |arguments, _context| handle_job_status(jobs.as_ref(), arguments),
    )?;

    let categories = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_categories",
            CATEGORIES_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {},
            }))?,
        )?,
        move |arguments, _context| handle_categories(categories.as_ref(), arguments),
    )?;

    let narratives = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_narratives_for_item",
            NARRATIVES_FOR_ITEM_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Item id returned by info_search or info_get.",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, _context| handle_narratives_for_item(narratives.as_ref(), arguments),
    )?;

    let relations = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_relations_for_item",
            RELATIONS_FOR_ITEM_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Item id returned by info_search or info_get.",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, _context| handle_relations_for_item(relations.as_ref(), arguments),
    )?;

    let entities = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_entity_search",
            ENTITY_SEARCH_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Natural-language question or topic to map onto the library's labels and narratives.",
                        "maxLength": MAX_QUERY_CHARS,
                    },
                    "kind": {
                        "type": "string",
                        "enum": ENTITY_KINDS,
                        "description": "Entity kind to search: category, tag or narrative.",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_ENTITY_SEARCH_LIMIT,
                        "description": "Maximum number of hits (default 10, max 20).",
                    },
                },
                "required": ["query", "kind"],
            }))?,
        )?,
        move |arguments, _context| handle_entity_search(entities.as_ref(), arguments),
    )?;

    let folder_entries = Arc::clone(&info);
    registry.register(
        ToolSpec::new(
            "info_folder_entries",
            FOLDER_ENTRIES_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Folder item id returned by info_search or info_get.",
                    },
                    "query": {
                        "type": "string",
                        "maxLength": 200,
                        "description": "Optional substring filter matching entry name, relative path, or excerpt.",
                    },
                    "entry_type": {
                        "type": "string",
                        "maxLength": MAX_FILTER_SHORT_CHARS,
                        "description": "Optional entry kind filter (e.g. markdown, text, code, document, image, directory, binary).",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_FOLDER_ENTRIES_LIMIT,
                        "description": "Maximum entries per page (default 20, max 50).",
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_FOLDER_ENTRIES_OFFSET,
                        "description": "Zero-based pagination offset (default 0).",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, _context| handle_folder_entries(folder_entries.as_ref(), arguments),
    )?;

    registry.register(
        ToolSpec::new(
            "info_view_image",
            VIEW_IMAGE_DESCRIPTION,
            Risk::Read,
            [READ_SCOPE],
            object_schema(json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "string",
                        "description": "Item id returned by info_search or info_get.",
                    },
                    "entry_id": {
                        "type": "string",
                        "maxLength": MAX_ENTRY_ID_CHARS,
                        "description": "Optional folder entry id when inspecting an image or preview inside a folder.",
                    },
                    "detail": {
                        "type": "string",
                        "enum": ["low", "high"],
                        "description": "Resolution tier: low (default, <=512px) or high (<=1024px, at most 1 per run).",
                    },
                },
                "required": ["item_id"],
            }))?,
        )?,
        move |arguments, context| handle_view_image(info.as_ref(), arguments, context),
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

/// Register the two confirmed memory-write tools.
///
/// Both are `high_write` under `memory:write` and set
/// `require_confirmation = true`, so a call is denied before the port is reached
/// unless the host explicitly confirmed that tool for the invocation. Audit
/// whitelists keep `title`/`content` out of the audit log.
fn register_memory_write_tools(
    registry: &mut ToolRegistry,
    memory_write: Arc<dyn MemoryWritePort>,
) -> Result<()> {
    let write_spec = |name: &str,
                      description: &str,
                      audit_arguments: &[&str],
                      parameters: Value|
     -> Result<ToolSpec> {
        let mut spec = ToolSpec::new(
            name,
            description,
            Risk::HighWrite,
            [MEMORY_WRITE_SCOPE],
            object_schema(parameters)?,
        )?;
        spec.require_confirmation = true;
        spec.audit_arguments = Some(
            audit_arguments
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

    let upsert = Arc::clone(&memory_write);
    registry.register(
        write_spec(
            "memory_upsert",
            MEMORY_UPSERT_DESCRIPTION,
            &MEMORY_UPSERT_AUDIT_ARGUMENTS,
            json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": MEMORY_WRITE_KINDS,
                        "description": "preference (a durable user preference) or note (a fact worth remembering).",
                    },
                    "title": {
                        "type": "string",
                        "maxLength": MAX_MEMORY_TITLE_CHARS,
                        "description": "Short title the user will recognize the memory by.",
                    },
                    "content": {
                        "type": "string",
                        "maxLength": MAX_MEMORY_CONTENT_CHARS,
                        "description": "The memory itself, in one or two sentences.",
                    },
                    "intent": {
                        "type": "string",
                        "description": "Optional purpose label, e.g. retrieve, summarize or organize.",
                    },
                },
                "required": ["kind", "title", "content"],
            }),
        )?,
        move |arguments, _context| handle_memory_upsert(upsert.as_ref(), arguments),
    )?;

    registry.register(
        write_spec(
            "memory_feedback",
            MEMORY_FEEDBACK_DESCRIPTION,
            &MEMORY_FEEDBACK_AUDIT_ARGUMENTS,
            json!({
                "type": "object",
                "properties": {
                    "entry_id": {
                        "type": "string",
                        "description": "Entry id returned by memory_find or memory_upsert.",
                    },
                    "action": {
                        "type": "string",
                        "enum": MEMORY_WRITE_ACTIONS,
                        "description": "confirm (activate the candidate) or pin (keep it in front).",
                    },
                    "expected_revision": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The revision the model believes is current.",
                    },
                },
                "required": ["entry_id", "action", "expected_revision"],
            }),
        )?,
        move |arguments, _context| handle_memory_feedback(memory_write.as_ref(), arguments),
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

fn handle_search(info: &dyn InfoPort, arguments: &JsonMap, context: &ToolContext) -> Result<Value> {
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
    let expand_entities = optional_bool(arguments, "expand_entities")?.unwrap_or(true);

    let payload = info.search_hybrid(&query, limit, mode, &filters)?;
    let raw_baseline = extract_raw_hits(&payload);
    let query_value = payload
        .get("query")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(query.clone()));
    let degraded = payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let degraded_reason = payload
        .get("degraded_reason")
        .cloned()
        .unwrap_or(Value::Null);

    let requested = expand_entities && mode != SearchMode::Fts;
    let mut labels: Vec<Value> = Vec::new();
    let mut searches = 0usize;
    let mut expansion_error: Option<&'static str> = None;
    let combined_raw = if requested {
        match expanded_hits(info, &query, limit, mode, &filters, &raw_baseline) {
            Ok((merged, found_labels, issued_searches)) => {
                labels = found_labels;
                searches = issued_searches;
                merged
            }
            Err(error) => {
                expansion_error = Some(error.code().as_str());
                raw_baseline
            }
        }
    } else {
        raw_baseline
    };

    let cap = usize::try_from(limit).unwrap_or(MAX_SEARCH_LIMIT as usize);
    let mut deduped = dedup_and_merge_hits(combined_raw, cap);
    let item_ids: Vec<String> = deduped.iter().map(|entry| entry.item_id.clone()).collect();
    if !item_ids.is_empty() {
        if let Ok(Value::Object(enriched_root)) =
            info.enrich_search_hits(&item_ids, &query, !context.provider_is_remote)
        {
            if let Some(items_map) = enriched_root.get("items").and_then(Value::as_object) {
                for hit in &mut deduped {
                    if let Some(extra) = items_map.get(&hit.item_id).and_then(Value::as_object) {
                        hit.apply_enrichment(extra);
                    }
                }
            }
        }
    }

    let total_available = deduped.len();
    let snippet_cap = adaptive_snippet_cap(total_available);
    let mut final_hits: Vec<Value> = Vec::with_capacity(total_available);
    let mut approx_chars = 400usize;
    for entry in deduped {
        let rendered = entry.into_json(snippet_cap);
        let entry_chars = serde_json::to_string(&rendered)
            .map(|text| text.chars().count())
            .unwrap_or(0);
        if !final_hits.is_empty()
            && approx_chars.saturating_add(entry_chars) > MAX_SEARCH_RESPONSE_CHARS
        {
            break;
        }
        approx_chars = approx_chars.saturating_add(entry_chars);
        final_hits.push(rendered);
    }
    let truncated = final_hits.len() < total_available;
    let count = final_hits.len();
    let mut result = serde_json::Map::new();
    result.insert("ok".to_owned(), Value::Bool(true));
    result.insert("query".to_owned(), query_value);
    result.insert("count".to_owned(), Value::from(count));
    result.insert("total_available".to_owned(), Value::from(total_available));
    if truncated {
        result.insert("truncated".to_owned(), Value::Bool(true));
    }
    result.insert("hits".to_owned(), Value::Array(final_hits));
    result.insert("degraded".to_owned(), Value::Bool(degraded));
    if !degraded_reason.is_null() {
        result.insert("degraded_reason".to_owned(), degraded_reason);
    }
    result.insert(
        "expansion".to_owned(),
        json!({
            "requested": requested,
            "labels": labels,
            "searches": searches,
            "error": expansion_error,
        }),
    );
    Ok(Value::Object(result))
}

// ----------------------------------------------------------------------
// Entity-expanded search
// ----------------------------------------------------------------------

/// One entity label strong enough to filter an expansion search.
struct ExpansionLabel {
    /// The entity kind that produced it (`category` or `tag`).
    kind: &'static str,
    label: String,
    score: f64,
}

/// Run the entity expansion: pick labels, search once per label, merge.
///
/// Returns the merged hits, the label report and the number of filtered
/// searches issued. A port failure or a malformed payload is returned to
/// [`handle_search`], which falls back to the baseline ranking.
fn expanded_hits(
    info: &dyn InfoPort,
    query: &str,
    limit: u32,
    mode: SearchMode,
    filters: &SearchFilters,
    baseline: &[Value],
) -> Result<(Vec<Value>, Vec<Value>, usize)> {
    let labels = expansion_labels(info, query, filters)?;
    let mut filtered: Vec<Vec<Value>> = Vec::with_capacity(labels.len());
    let mut searches = 0usize;
    for label in &labels {
        // A label that no longer builds a filter is stale entity data, not
        // caller input: it simply does not expand.
        let Some(label_filters) = expansion_filters(filters, label.kind, &label.label) else {
            continue;
        };
        let payload = info.search_hybrid(query, limit, mode, &label_filters)?;
        if !payload.get("hits").is_some_and(Value::is_array) {
            return Err(IwError::internal("search payload has no hits array"));
        }
        searches += 1;
        filtered.push(extract_raw_hits(&payload));
    }
    let cap = usize::try_from(limit).unwrap_or(MAX_SEARCH_LIMIT as usize);
    let merged = merge_expanded(cap, baseline, &filtered);
    let label_values: Vec<Value> = labels
        .iter()
        .map(|label| {
            json!({
                "kind": label.kind,
                "label": label.label,
                "score": rounded_score(Some(&Value::from(label.score))),
            })
        })
        .collect();
    Ok((merged, label_values, searches))
}

/// The labels above the expansion cutoff, best first, at most
/// [`ENTITY_EXPANSION_MAX_LABELS`] per kind.
///
/// A kind the caller already filtered is skipped: the caller's own filter is
/// the stronger statement about that dimension.
fn expansion_labels(
    info: &dyn InfoPort,
    query: &str,
    filters: &SearchFilters,
) -> Result<Vec<ExpansionLabel>> {
    let mut labels: Vec<ExpansionLabel> = Vec::new();
    for kind in EXPANSION_KINDS {
        if expansion_skipped(kind, filters) {
            continue;
        }
        let payload = info.semantic_entity_search(query, kind, ENTITY_EXPANSION_LIMIT)?;
        let Some(hits) = payload.get("hits").and_then(Value::as_array) else {
            return Err(IwError::internal("entity search payload has no hits array"));
        };
        let mut candidates: Vec<ExpansionLabel> = Vec::new();
        for hit in hits {
            let Some(label) = hit.get("key").and_then(Value::as_str) else {
                continue;
            };
            let Some(score) = hit.get("score").and_then(Value::as_f64) else {
                continue;
            };
            if score >= ENTITY_EXPANSION_MIN_SCORE {
                candidates.push(ExpansionLabel {
                    kind,
                    label: label.to_owned(),
                    score,
                });
            }
        }
        // Strongest first; equal scores keep a stable, caller-visible order.
        candidates.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| left.label.cmp(&right.label))
        });
        candidates.truncate(ENTITY_EXPANSION_MAX_LABELS);
        labels.extend(candidates);
    }
    Ok(labels)
}

/// Whether the caller's own filter already constrains this entity kind.
fn expansion_skipped(kind: &str, filters: &SearchFilters) -> bool {
    match kind {
        "category" => filters.category().is_some(),
        _ => !filters.tags().is_empty(),
    }
}

/// The caller's filters plus one expansion label, or `None` when the builder
/// rejects the label.
fn expansion_filters(base: &SearchFilters, kind: &str, label: &str) -> Option<SearchFilters> {
    let mut builder = SearchFilters::builder();
    if let Some(item_type) = base.item_type() {
        builder = builder.item_type(item_type);
    }
    if let Some(security_level) = base.security_level() {
        builder = builder.security_level(security_level).ok()?;
    }
    if let Some(updated_after) = base.updated_after() {
        builder = builder.updated_after(updated_after);
    }
    if let Some(updated_before) = base.updated_before() {
        builder = builder.updated_before(updated_before);
    }
    // The dimension the label targets is empty: the caller's own category /
    // tags would have skipped this kind.
    builder = builder.category(base.category()).ok()?;
    let mut tags = base.tags().to_vec();
    if kind == "category" {
        builder = builder.category(Some(label)).ok()?;
    } else {
        tags.push(label.to_owned());
    }
    builder = builder.tags(&tags).ok()?;
    builder.build().ok()
}

/// Merge the label-filtered hit lists into one ranking of at most `cap`.
///
/// The lists are interleaved by rank (first of every list, then second of every
/// list, ...) and de-duplicated by `item_id`, so a strong label can displace a
/// weak unfiltered hit. The baseline then fills the remaining slots. With no
/// label contributing a hit the baseline ranking is returned untouched, so an
/// expansion that finds nothing is the identity.
fn merge_expanded(cap: usize, baseline: &[Value], filtered: &[Vec<Value>]) -> Vec<Value> {
    if filtered.iter().all(Vec::is_empty) {
        return baseline.to_vec();
    }
    let mut merged: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut rank = 0usize;
    while seen.len() < cap {
        let mut progressed = false;
        for list in filtered {
            let Some(hit) = list.get(rank) else {
                continue;
            };
            progressed = true;
            push_unique_hit(&mut merged, &mut seen, hit, cap);
            if seen.len() >= cap {
                break;
            }
        }
        if !progressed {
            break;
        }
        rank += 1;
    }
    for hit in baseline {
        push_unique_hit(&mut merged, &mut seen, hit, cap);
    }
    merged
}

/// Append `hit` so `dedup_and_merge_hits` merges duplicate signals, while
/// ensuring at most `cap` distinct `item_id`s enter the candidate set.
fn push_unique_hit(merged: &mut Vec<Value>, seen: &mut Vec<String>, hit: &Value, cap: usize) {
    if let Some(item_id) = hit.get("item_id").and_then(Value::as_str) {
        if seen.iter().any(|existing| existing.as_str() == item_id) {
            merged.push(hit.clone());
            return;
        }
        if seen.len() >= cap {
            return;
        }
        seen.push(item_id.to_owned());
        merged.push(hit.clone());
    } else if seen.len() < cap {
        merged.push(hit.clone());
    }
}

fn handle_get(info: &dyn InfoPort, arguments: &JsonMap, context: &ToolContext) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let offset = bounded_u32(arguments, "offset", 0, 0, MAX_GET_OFFSET_CHARS)?;
    let max_chars = bounded_u32(
        arguments,
        "max_chars",
        DEFAULT_GET_TEXT_CHARS,
        MIN_GET_TEXT_CHARS,
        MAX_GET_TEXT_CHARS,
    )?;
    let detail = info.get_item(&item_id)?;
    // The two semantic-layer reads are part of one result: a failure from
    // either is returned unchanged instead of being shown as "no context".
    let narratives_payload = info.narratives_for_item(&item_id)?;
    let relations_payload = info.relations_for_item(&item_id)?;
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
    let narratives: Vec<Value> = narratives_payload
        .get("narratives")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_TOOL_NARRATIVES)
                .map(|item| subset(&compact_narrative(item), &NARRATIVE_REF_KEYS))
                .collect()
        })
        .unwrap_or_default();
    let related: Vec<Value> = relations_payload
        .get("relations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_TOOL_RELATIONS)
                .map(|item| {
                    json!({
                        "other_item_id": item.get("other_item_id").cloned().unwrap_or(Value::Null),
                        "score": item.get("score").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let is_secret = detail.get("security_level").and_then(Value::as_str) == Some("secret");
    let is_local_only = is_secret
        || detail.get("security_level").and_then(Value::as_str) == Some("private")
        || detail.get("cloud_policy").and_then(Value::as_str) == Some("local_only");
    let raw_previews = detail
        .get("previews")
        .and_then(Value::as_array)
        .map(|arr| compact_previews_array(arr))
        .unwrap_or_default();

    let mut result = JsonMap::new();
    result.insert("ok".to_owned(), Value::Bool(true));
    result.insert("item_id".to_owned(), item_id_value);
    result.insert("item".to_owned(), subset(&detail, &ITEM_KEYS));
    result.insert("sources".to_owned(), Value::Array(sources));
    result.insert(
        "document".to_owned(),
        latest_document(&detail, offset as usize, max_chars as usize),
    );
    if let Some(folder) = detail.get("folder_summary").filter(|v| v.is_object()) {
        result.insert("folder".to_owned(), folder.clone());
    }
    if context.provider_is_remote && is_local_only {
        if !raw_previews.is_empty() {
            result.insert(
                "preview_unavailable_reason".to_owned(),
                Value::String(if is_secret { "secret" } else { "local_only" }.to_owned()),
            );
        }
    } else if !raw_previews.is_empty() {
        result.insert("previews".to_owned(), Value::Array(raw_previews));
    }
    result.insert("narratives".to_owned(), Value::Array(narratives));
    result.insert("related".to_owned(), Value::Array(related));
    Ok(Value::Object(result))
}

fn handle_folder_entries(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let query = optional_text(arguments, "query")?;
    if let Some(q) = query.as_deref() {
        if q.chars().count() > 200 {
            return Err(IwError::validation(
                "query",
                "query must be at most 200 characters",
            ));
        }
    }
    let entry_type = optional_text(arguments, "entry_type")?;
    if let Some(kind) = entry_type.as_deref() {
        if kind.chars().count() > MAX_FILTER_SHORT_CHARS {
            return Err(IwError::validation("entry_type", "entry_type is too long"));
        }
    }
    let limit = bounded_u32(
        arguments,
        "limit",
        DEFAULT_FOLDER_ENTRIES_LIMIT,
        1,
        MAX_FOLDER_ENTRIES_LIMIT,
    )?;
    let offset = bounded_u32(arguments, "offset", 0, 0, MAX_FOLDER_ENTRIES_OFFSET)?;

    let payload = info.list_folder_entries(
        &item_id,
        query.as_deref(),
        entry_type.as_deref(),
        limit,
        offset,
    )?;
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(compact_folder_entry)
                .take(limit as usize)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let total = payload
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(entries.len() as u64);
    let has_more = u64::from(offset).saturating_add(entries.len() as u64) < total;
    Ok(json!({
        "ok": true,
        "item_id": payload.get("item_id").cloned().unwrap_or(Value::String(item_id)),
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
        "entries": entries,
    }))
}

fn handle_view_image(
    info: &dyn InfoPort,
    arguments: &JsonMap,
    context: &ToolContext,
) -> Result<ToolHandlerOutput> {
    if !context.vision_enabled {
        return Err(IwError::new(
            ErrorCode::ToolError,
            "vision is disabled for the active model",
        ));
    }
    let item_id = required_text(arguments, "item_id")?;
    let entry_id = optional_text(arguments, "entry_id")?;
    if let Some(id) = entry_id.as_deref() {
        if id.chars().count() > MAX_ENTRY_ID_CHARS {
            return Err(IwError::validation("entry_id", "entry_id is too long"));
        }
    }
    let detail = match optional_text(arguments, "detail")?.as_deref() {
        None => "low",
        Some(raw) if raw.eq_ignore_ascii_case("low") => "low",
        Some(raw) if raw.eq_ignore_ascii_case("high") => "high",
        Some(_) => return Err(IwError::validation("detail", "detail must be low or high")),
    };
    let attachment = info.view_image(
        &item_id,
        entry_id.as_deref(),
        detail,
        !context.provider_is_remote,
    )?;
    let mut output = JsonMap::new();
    output.insert("ok".to_owned(), Value::Bool(true));
    output.insert(
        "item_id".to_owned(),
        Value::String(attachment.item_id.clone()),
    );
    if let Some(eid) = attachment.entry_id.as_deref() {
        output.insert("entry_id".to_owned(), Value::String(eid.to_owned()));
    }
    output.insert(
        "detail".to_owned(),
        Value::String(attachment.detail.clone()),
    );
    output.insert(
        "media_type".to_owned(),
        Value::String(attachment.media_type.clone()),
    );
    output.insert("width".to_owned(), Value::from(attachment.width));
    output.insert("height".to_owned(), Value::from(attachment.height));
    output.insert("byte_len".to_owned(), Value::from(attachment.byte_len));
    output.insert("label".to_owned(), Value::String(attachment.label.clone()));
    output.insert("attached".to_owned(), Value::Bool(true));
    Ok(ToolHandlerOutput {
        output: Value::Object(output),
        attachments: vec![attachment],
    })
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

fn handle_categories(info: &dyn InfoPort, _arguments: &JsonMap) -> Result<Value> {
    let payload = info.list_categories()?;
    let categories: Vec<Value> = payload
        .get("categories")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_TOOL_CATEGORIES)
                .map(|item| {
                    json!({
                        "name": item.get("name").cloned().unwrap_or(Value::Null),
                        "count": item.get("count").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "count": categories.len(),
        "categories": categories,
    }))
}

fn handle_narratives_for_item(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let payload = info.narratives_for_item(&item_id)?;
    let item_id_value = payload
        .get("item_id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(item_id));
    let narratives: Vec<Value> = payload
        .get("narratives")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_TOOL_NARRATIVES)
                .map(compact_narrative)
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "item_id": item_id_value,
        "count": narratives.len(),
        "narratives": narratives,
    }))
}

fn handle_relations_for_item(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let item_id = required_text(arguments, "item_id")?;
    let payload = info.relations_for_item(&item_id)?;
    let item_id_value = payload
        .get("item_id")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(item_id));
    let relations: Vec<Value> = payload
        .get("relations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_TOOL_RELATIONS)
                .map(|item| {
                    json!({
                        "other_item_id": item.get("other_item_id").cloned().unwrap_or(Value::Null),
                        "kind": item.get("kind").cloned().unwrap_or(Value::Null),
                        "score": item.get("score").cloned().unwrap_or(Value::Null),
                        "shared_category": item.get("shared_category").cloned().unwrap_or(Value::Null),
                        "shared_tags": item
                            .get("shared_tags")
                            .filter(|value| value.is_array())
                            .cloned()
                            .unwrap_or_else(|| Value::Array(Vec::new())),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "item_id": item_id_value,
        "count": relations.len(),
        "relations": relations,
    }))
}

fn handle_entity_search(info: &dyn InfoPort, arguments: &JsonMap) -> Result<Value> {
    let query = required_text(arguments, "query")?;
    let kind = entity_kind(arguments)?;
    let limit = strict_u32(
        arguments,
        "limit",
        DEFAULT_ENTITY_SEARCH_LIMIT,
        1,
        MAX_ENTITY_SEARCH_LIMIT,
    )?;
    let payload = info.semantic_entity_search(&query, &kind, limit)?;
    let cap = usize::try_from(limit).unwrap_or(MAX_ENTITY_SEARCH_LIMIT as usize);
    let hits: Vec<Value> = payload
        .get("hits")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(cap)
                .map(|item| {
                    json!({
                        "kind": item.get("kind").cloned().unwrap_or(Value::Null),
                        "key": item.get("key").cloned().unwrap_or(Value::Null),
                        "score": rounded_score(item.get("score")),
                        "title": item.get("title").cloned().unwrap_or(Value::Null),
                        "summary": item.get("summary").cloned().unwrap_or(Value::Null),
                        "item_count": item.get("item_count").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let total = payload
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(hits.len() as u64);
    let query_value = payload
        .get("query")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(query));
    let kind_value = payload
        .get("kind")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::String(kind));
    Ok(json!({
        "ok": true,
        "query": query_value,
        "kind": kind_value,
        "total": total,
        "hits": hits,
    }))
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

fn handle_memory_upsert(memory: &dyn MemoryWritePort, arguments: &JsonMap) -> Result<Value> {
    let kind = required_text(arguments, "kind")?.to_ascii_lowercase();
    if !MEMORY_WRITE_KINDS.contains(&kind.as_str()) {
        return Err(IwError::validation(
            "kind",
            "kind must be preference or note",
        ));
    }
    let title = required_text(arguments, "title")?;
    let content = required_text(arguments, "content")?;
    let intent = optional_text(arguments, "intent")?;
    let entry = memory.upsert(&kind, &title, &content, intent.as_deref())?;
    Ok(json!({
        "ok": true,
        "entry": subset(&entry, &MEMORY_ENTRY_KEYS),
    }))
}

fn handle_memory_feedback(memory: &dyn MemoryWritePort, arguments: &JsonMap) -> Result<Value> {
    let entry_id = required_text(arguments, "entry_id")?;
    let action = required_text(arguments, "action")?.to_ascii_lowercase();
    if !MEMORY_WRITE_ACTIONS.contains(&action.as_str()) {
        return Err(IwError::validation(
            "action",
            "action must be confirm or pin",
        ));
    }
    let expected_revision = positive_u32(arguments, "expected_revision")?;
    let entry = memory.feedback(&entry_id, &action, expected_revision)?;
    Ok(json!({
        "ok": true,
        "entry": subset(&entry, &MEMORY_ENTRY_KEYS),
    }))
}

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

fn optional_bool(arguments: &JsonMap, field: &str) -> Result<Option<bool>> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_other) => Err(IwError::validation(
            field,
            format!("{field} must be a boolean"),
        )),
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
    let updated_after = filter_timestamp(arguments, "updated_after")?;
    let updated_before = filter_timestamp(arguments, "updated_before")?;
    let mut builder = SearchFilters::builder();
    if let Some(item_type) = item_type {
        builder = builder.item_type(item_type);
    }
    builder = builder.category(category.as_deref())?;
    builder = builder.tags(&tags)?;
    if let Some(updated_after) = updated_after {
        builder = builder.updated_after(updated_after);
    }
    if let Some(updated_before) = updated_before {
        builder = builder.updated_before(updated_before);
    }
    // The builder rejects an inverted window as `validation_error`
    // (`details["field"] = "updated_before"`), so the tool must not pre-check it.
    builder.build()
}

/// Parse one optional RFC 3339 time bound into a UTC instant.
///
/// A malformed timestamp is a `validation_error` naming the field; the time
/// window itself is validated by `SearchFilters::builder`.
fn filter_timestamp(arguments: &JsonMap, field: &str) -> Result<Option<DateTime<Utc>>> {
    let Some(text) = optional_text(arguments, field)? else {
        return Ok(None);
    };
    let parsed = DateTime::parse_from_rfc3339(&text).map_err(|_error| {
        IwError::validation(field, format!("{field} must be an RFC 3339 timestamp"))
    })?;
    Ok(Some(parsed.with_timezone(&Utc)))
}

/// The `kind` argument of `info_entity_search`: one of `category`, `tag`,
/// `narrative` (case-insensitive), normalized to its stable wire form.
fn entity_kind(arguments: &JsonMap) -> Result<String> {
    let kind = required_text(arguments, "kind")?;
    let normalized = kind.to_ascii_lowercase();
    if !ENTITY_KINDS.contains(&normalized.as_str()) {
        return Err(IwError::validation(
            "kind",
            "kind must be one of category, tag or narrative",
        ));
    }
    Ok(normalized)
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

/// The compacted hits of one search payload; a payload without a `hits` array
/// yields no hits (the baseline search stays tolerant of the port shape).
fn extract_raw_hits(payload: &Value) -> Vec<Value> {
    payload
        .get("hits")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .cloned()
                .collect()
        })
}

fn adaptive_snippet_cap(hit_count: usize) -> usize {
    match hit_count {
        0..=3 => MAX_SNIPPET_CHARS_HIGH,
        4..=6 => MAX_SNIPPET_CHARS_MED,
        _ => MAX_SNIPPET_CHARS_LOW,
    }
}

struct DedupHit {
    item_id: String,
    title: String,
    kind: String,
    category: Option<String>,
    tags: Vec<String>,
    snippet: String,
    extra_snippet: Option<String>,
    score: Option<f64>,
    updated_at: Option<String>,
    source: Option<String>,
    fts_rank: Option<u64>,
    vector_rank: Option<u64>,
    vector_similarity: Option<f64>,
    folder: Option<Value>,
    previews: Vec<Value>,
    preview_unavailable_reason: Option<String>,
}

impl DedupHit {
    fn from_raw(hit: &JsonMap, item_id: String) -> Self {
        let kind = hit
            .get("kind")
            .or_else(|| hit.get("primary_type"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("note")
            .to_owned();
        let title = hit
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let category = non_empty_string(hit.get("category"));
        let tags = string_list(hit.get("tags"));
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let score = rounded_f64(hit.get("score"));
        let updated_at = non_empty_string(hit.get("updated_at"));
        let source = non_empty_string(hit.get("source"))
            .or_else(|| non_empty_string(hit.get("source_locator")));
        let fts_rank = hit.get("fts_rank").and_then(Value::as_u64);
        let vector_rank = hit.get("vector_rank").and_then(Value::as_u64);
        let vector_similarity = rounded_f64(hit.get("vector_similarity"));
        let folder = hit.get("folder").filter(|v| v.is_object()).cloned();
        let previews = hit
            .get("previews")
            .and_then(Value::as_array)
            .map(|a| compact_previews_array(a))
            .unwrap_or_default();
        let preview_unavailable_reason = non_empty_string(hit.get("preview_unavailable_reason"));
        Self {
            item_id,
            title,
            kind,
            category,
            tags,
            snippet,
            extra_snippet: None,
            score,
            updated_at,
            source,
            fts_rank,
            vector_rank,
            vector_similarity,
            folder,
            previews,
            preview_unavailable_reason,
        }
    }

    fn merge_raw(&mut self, other: &JsonMap) {
        if let Some(new_score) = rounded_f64(other.get("score")) {
            self.score = Some(match self.score {
                Some(prev) => prev.max(new_score),
                None => new_score,
            });
        }
        if let Some(rank) = other.get("fts_rank").and_then(Value::as_u64) {
            self.fts_rank = Some(self.fts_rank.map_or(rank, |prev| prev.min(rank)));
        }
        if let Some(rank) = other.get("vector_rank").and_then(Value::as_u64) {
            self.vector_rank = Some(self.vector_rank.map_or(rank, |prev| prev.min(rank)));
        }
        if let Some(sim) = rounded_f64(other.get("vector_similarity")) {
            self.vector_similarity = Some(match self.vector_similarity {
                Some(prev) => prev.max(sim),
                None => sim,
            });
        }
        if self.source.is_none() {
            self.source = non_empty_string(other.get("source"))
                .or_else(|| non_empty_string(other.get("source_locator")));
        }
        if self.category.is_none() {
            self.category = non_empty_string(other.get("category"));
        }
        if self.tags.is_empty() {
            self.tags = string_list(other.get("tags"));
        }
        if let Some(next_snip) = other.get("snippet").and_then(Value::as_str).map(str::trim) {
            if !next_snip.is_empty() && next_snip != self.snippet && self.extra_snippet.is_none() {
                self.extra_snippet = Some(next_snip.to_owned());
            }
        }
    }

    fn apply_enrichment(&mut self, extra: &JsonMap) {
        if let Some(kind) = non_empty_string(extra.get("kind")) {
            self.kind = kind;
        }
        if let Some(source) = non_empty_string(extra.get("source")) {
            self.source = Some(source);
        }
        if let Some(folder) = extra.get("folder").filter(|v| v.is_object()) {
            self.folder = Some(folder.clone());
        }
        if let Some(previews) = extra.get("previews").and_then(Value::as_array) {
            let compact = compact_previews_array(previews);
            if !compact.is_empty() {
                self.previews = compact;
            }
        }
        if let Some(reason) = non_empty_string(extra.get("preview_unavailable_reason")) {
            self.preview_unavailable_reason = Some(reason);
        }
    }

    fn into_json(self, snippet_cap: usize) -> Value {
        let mut map = JsonMap::new();
        map.insert("item_id".to_owned(), Value::String(self.item_id));
        map.insert("title".to_owned(), Value::String(self.title));
        map.insert("kind".to_owned(), Value::String(self.kind));
        if let Some(category) = self.category {
            map.insert("category".to_owned(), Value::String(category));
        }
        if !self.tags.is_empty() {
            map.insert(
                "tags".to_owned(),
                Value::Array(self.tags.into_iter().map(Value::String).collect()),
            );
        }
        let combined_snippet = match self.extra_snippet {
            Some(extra) if !self.snippet.is_empty() => format!("{}\n...\n{}", self.snippet, extra),
            Some(extra) => extra,
            None => self.snippet,
        };
        if !combined_snippet.is_empty() {
            map.insert(
                "snippet".to_owned(),
                Value::String(clip_chars(&combined_snippet, snippet_cap)),
            );
        }
        if let Some(score) = self.score {
            map.insert("score".to_owned(), Value::from(score));
        }
        if let Some(updated_at) = self.updated_at {
            map.insert("updated_at".to_owned(), Value::String(updated_at));
        }
        if let Some(source) = self.source {
            map.insert("source".to_owned(), Value::String(source));
        }
        let mut signals = JsonMap::new();
        if let Some(rank) = self.fts_rank {
            signals.insert("fts_rank".to_owned(), Value::from(rank));
        }
        if let Some(rank) = self.vector_rank {
            signals.insert("vector_rank".to_owned(), Value::from(rank));
        }
        if let Some(sim) = self.vector_similarity {
            signals.insert("vector_similarity".to_owned(), Value::from(sim));
        }
        if !signals.is_empty() {
            map.insert("match".to_owned(), Value::Object(signals));
        }
        if let Some(folder) = self.folder {
            map.insert("folder".to_owned(), folder);
        }
        if !self.previews.is_empty() {
            map.insert("previews".to_owned(), Value::Array(self.previews));
        } else if let Some(reason) = self.preview_unavailable_reason {
            map.insert(
                "preview_unavailable_reason".to_owned(),
                Value::String(reason),
            );
        }
        Value::Object(map)
    }
}

fn dedup_and_merge_hits(hits: Vec<Value>, cap: usize) -> Vec<DedupHit> {
    let mut ordered: Vec<DedupHit> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for hit in hits {
        let Some(obj) = hit.as_object() else {
            continue;
        };
        let Some(item_id) = non_empty_string(obj.get("item_id")) else {
            continue;
        };
        if let Some(&idx) = index_by_id.get(&item_id) {
            ordered[idx].merge_raw(obj);
        } else {
            if ordered.len() >= cap {
                continue;
            }
            let idx = ordered.len();
            index_by_id.insert(item_id.clone(), idx);
            ordered.push(DedupHit::from_raw(obj, item_id));
        }
    }
    ordered
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn rounded_f64(value: Option<&Value>) -> Option<f64> {
    let number = value.and_then(Value::as_f64)?;
    if number.is_finite() {
        Some((number * 1_000.0).round() / 1_000.0)
    } else {
        None
    }
}

fn compact_previews_array(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let mut preview = JsonMap::new();
            for key in ["entry_id", "label", "media_type"] {
                if let Some(val) = non_empty_string(obj.get(key)) {
                    preview.insert(key.to_owned(), Value::String(val));
                }
            }
            for key in ["width", "height"] {
                if let Some(num) = obj.get(key).and_then(Value::as_u64) {
                    preview.insert(key.to_owned(), Value::from(num));
                }
            }
            if preview.is_empty() {
                None
            } else {
                Some(Value::Object(preview))
            }
        })
        .take(4)
        .collect()
}

fn compact_folder_entry(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let mut entry = JsonMap::new();
    for key in ["entry_id", "path", "name", "kind", "extension"] {
        if let Some(text) = non_empty_string(obj.get(key)) {
            entry.insert(key.to_owned(), Value::String(text));
        }
    }
    if let Some(size) = obj.get("size_bytes").and_then(Value::as_u64) {
        entry.insert("size_bytes".to_owned(), Value::from(size));
    }
    if let Some(excerpt) = non_empty_string(obj.get("excerpt")) {
        entry.insert(
            "excerpt".to_owned(),
            Value::String(clip_chars(&excerpt, MAX_FOLDER_EXCERPT_CHARS)),
        );
    }
    if let Some(has_preview) = obj.get("has_preview").and_then(Value::as_bool) {
        if has_preview {
            entry.insert("has_preview".to_owned(), Value::Bool(true));
        }
    }
    if entry.is_empty() {
        None
    } else {
        Some(Value::Object(entry))
    }
}

/// One narrative projected for the model: bounded text and at most twelve
/// member ids, while `item_count` keeps the true total membership.
fn compact_narrative(narrative: &Value) -> Value {
    let item_ids: Vec<Value> = narrative
        .get("item_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .take(MAX_NARRATIVE_ITEM_IDS)
                .map(|item_id| Value::String(item_id.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": narrative.get("id").cloned().unwrap_or(Value::Null),
        "title": bounded_field(narrative, "title", MAX_NARRATIVE_TITLE_CHARS),
        "purpose": bounded_field(narrative, "purpose", MAX_NARRATIVE_PURPOSE_CHARS),
        "summary": bounded_field(narrative, "summary", MAX_NARRATIVE_SUMMARY_CHARS),
        "status": narrative.get("status").cloned().unwrap_or(Value::Null),
        "item_count": narrative.get("item_count").cloned().unwrap_or(Value::Null),
        "item_ids": item_ids,
    })
}

/// One field clipped to `maximum` characters; a missing or non-string value is
/// explicit `null` so the model-visible shape stays stable.
fn bounded_field(value: &Value, field: &str, maximum: usize) -> Value {
    match value.get(field).and_then(Value::as_str) {
        Some(text) => Value::String(clip_chars(text, maximum)),
        None => Value::Null,
    }
}

/// Round a similarity score to three decimals (the tool contract); a missing or
/// non-numeric score stays `null`.
fn rounded_score(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_f64) {
        Some(score) => Value::from((score * 1_000.0).round() / 1_000.0),
        None => Value::Null,
    }
}

fn clip_chars(text: &str, maximum: usize) -> String {
    text.chars().take(maximum).collect()
}

fn slice_chars(text: &str, offset: usize, max_chars: usize) -> (String, usize, usize, bool) {
    let total_chars = text.chars().count();
    if offset >= total_chars || max_chars == 0 {
        return (String::new(), total_chars, 0, false);
    }
    let slice: String = text.chars().skip(offset).take(max_chars).collect();
    let returned = slice.chars().count();
    let truncated = offset.saturating_add(returned) < total_chars;
    (slice, total_chars, returned, truncated)
}

/// Paginated latest canonical document summary.
fn latest_document(detail: &Value, offset: usize, max_chars: usize) -> Value {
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
    let (sliced, total_chars, returned_chars, truncated) = slice_chars(raw_text, offset, max_chars);
    let mut doc = JsonMap::new();
    doc.insert(
        "document_id".to_owned(),
        chosen.get("id").cloned().unwrap_or(Value::Null),
    );
    doc.insert(
        "revision".to_owned(),
        chosen.get("revision").cloned().unwrap_or(Value::Null),
    );
    doc.insert("text".to_owned(), Value::String(sliced));
    doc.insert("offset".to_owned(), Value::from(offset));
    doc.insert("total_chars".to_owned(), Value::from(total_chars));
    doc.insert("text_truncated".to_owned(), Value::Bool(truncated));
    if truncated {
        doc.insert(
            "next_offset".to_owned(),
            Value::from(offset.saturating_add(returned_chars)),
        );
    }
    if let Some(locator) = chosen.get("source_locator").filter(|v| !v.is_null()) {
        doc.insert("source_locator".to_owned(), locator.clone());
    }
    Value::Object(doc)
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

/// Register the desktop-only semantic presentation tool (`ui_present`).
///
/// `ui_present` is `Risk::Read` under the `ui:present` scope so CLI/MCP registries
/// never expose it unless explicitly attached.
pub fn register_presentation_tools(
    registry: &mut ToolRegistry,
    port: Arc<dyn PresentationPort>,
) -> Result<()> {
    let present_schema = object_schema(json!({
        "type": "object",
        "properties": {
            "title": { "type": "string", "maxLength": 200 },
            "summary": { "type": "string", "maxLength": 1000 },
            "layout_hint": {
                "type": "string",
                "enum": ["auto", "cards", "text", "media", "compare", "timeline"]
            },
            "items": {
                "type": "array",
                "maxItems": 20,
                "items": { "type": "object" }
            },
            "sections": {
                "type": "array",
                "maxItems": 12,
                "items": { "type": "object" }
            },
            "followups": {
                "type": "array",
                "maxItems": 6,
                "items": { "type": "object" }
            }
        },
        "additionalProperties": false
    }))?;
    let present_spec = ToolSpec::new(
        "ui_present",
        "Present structured evidence and curated library references cleanly to the user. Supply semantic sections or item references (item_id, reason, optional display_hint='auto'|'card'|'text'|'media'|'compact', highlights, folder_entry_ids, expand_children) and let the app choose concrete visual formatting.",
        Risk::Read,
        [UI_PRESENT_SCOPE],
        present_schema,
    )?;
    registry.register(present_spec, move |arguments, _context| {
        let presentation = port.validate_presentation(arguments)?;
        Ok(json!({
            "ok": true,
            "presentation": presentation,
        }))
    })?;

    Ok(())
}
