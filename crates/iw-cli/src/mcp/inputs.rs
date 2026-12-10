use rmcp::schemars;
use serde::Deserialize;
use serde_json::Value;

// ----------------------------------------------------------------------
// Typed tool inputs (the transport schema is generated from these types)
// ----------------------------------------------------------------------

/// Parameters of `info_search`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoSearchInput {
    /// Full-text search query over locally captured items.
    pub query: String,
    /// Maximum number of hits; defaults to 10 and is capped by the policy.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Restrict the search to one item type (e.g. `note`, `webpage`).
    #[serde(default)]
    pub item_type: Option<String>,
    /// Retrieval mode: `hybrid` (default), `fts` or `vector`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Restrict the search to one category.
    #[serde(default)]
    pub category: Option<String>,
    /// Restrict the search to items carrying all of these tags.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

/// Parameters of `info_ask`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoAskInput {
    /// Question answered from local evidence with numbered citations.
    pub question: String,
    /// Maximum number of evidence chunks; defaults to 8.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Answer mode: `auto` (default), `extractive` or `llm`.
    #[serde(default)]
    pub mode: Option<String>,
}

/// Parameters of `info_job_status`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoJobStatusInput {
    /// One job id; mutually exclusive with `item_id`.
    #[serde(default)]
    pub job_id: Option<String>,
    /// List the jobs of one item id; mutually exclusive with `job_id`.
    #[serde(default)]
    pub item_id: Option<String>,
    /// Maximum number of jobs; defaults to 20.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Parameters of `info_get`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoGetInput {
    /// Item id (canonical UUID).
    pub item_id: String,
    /// Include the canonical document text; defaults to true.
    #[serde(default)]
    pub include_text: Option<bool>,
    /// Starting character offset in the canonical document text (>= 0, default 0).
    #[serde(default)]
    pub offset: Option<i64>,
    /// Per-call text budget; can only tighten the policy value.
    #[serde(default)]
    pub max_text_chars: Option<i64>,
}

/// Parameters of `info_folder_entries`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoFolderEntriesInput {
    /// Folder item id returned by `info_search` or `info_get`.
    pub item_id: String,
    /// Optional filter over relative path, file name, or excerpt.
    #[serde(default)]
    pub query: Option<String>,
    /// Optional kind/format filter: `file`, `dir`, `code`, `doc`, `image`, `model`, `media`, `other`.
    #[serde(default)]
    pub entry_type: Option<String>,
    /// Maximum entries per page (1-50, default 20).
    #[serde(default)]
    pub limit: Option<i64>,
    /// Pagination offset (>= 0, default 0).
    #[serde(default)]
    pub offset: Option<i64>,
}

/// Parameters of `info_view_image`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoViewImageInput {
    /// Item id returned by `info_search` or `info_get`.
    pub item_id: String,
    /// Optional folder entry id from `folder.matched_children` or `info_folder_entries`.
    #[serde(default)]
    pub entry_id: Option<String>,
    /// Requested image resolution (`low` default <= 512px, or `high` <= 1024px).
    #[serde(default)]
    pub detail: Option<String>,
}

/// Parameters of `info_update`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoUpdateInput {
    /// Item id (canonical UUID).
    pub item_id: String,
    /// The revision the caller expects; a stale value is a `revision_conflict`.
    pub expected_revision: i64,
    /// New title (whitelisted metadata).
    #[serde(default)]
    pub title: Option<String>,
    /// New summary (`null` clears it).
    #[serde(default)]
    pub summary: Option<String>,
    /// New category (`null` clears it).
    #[serde(default)]
    pub category: Option<String>,
    /// Replacement tag list.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Whether the item may be sent to a remote model: `cloud_allowed` or
    /// `local_only`. Remote model stages require `cloud_allowed`, and `private`
    /// items always stay `local_only`.
    #[serde(default)]
    pub cloud_policy: Option<String>,
}

/// Parameters of `info_capture`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoCaptureInput {
    /// Inline text note to persist; mutually exclusive with `url`.
    #[serde(default)]
    pub text: Option<String>,
    /// HTTP(S) URL captured as metadata only; mutually exclusive with `text`.
    #[serde(default)]
    pub url: Option<String>,
    /// Display title; defaults are derived from the text or URL.
    #[serde(default)]
    pub title: Option<String>,
    /// `normal` (default) or `private`; `secret` is refused.
    #[serde(default)]
    pub security_level: Option<String>,
    /// Whether the captured item may be sent to a remote model: `cloud_allowed`
    /// (default for `normal`) or `local_only` (always required for `private`).
    #[serde(default)]
    pub cloud_policy: Option<String>,
}

/// Parameters of `info_job_details`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoJobDetailsInput {
    /// One durable job id (canonical UUID).
    pub job_id: String,
}

/// Parameters of `info_pipeline_settings_update`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoPipelineSettingsUpdateInput {
    /// Pipeline settings with the same shape `info_pipeline_settings_get`
    /// returns under `settings`; unknown fields, stages or options and
    /// wrong-typed or out-of-range values are rejected without writing.
    pub settings: Value,
}

/// Parameters of `info_narratives_list`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoNarrativesListInput {
    /// Maximum number of narratives; defaults to 20 and is capped at 200.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Row offset into the narrative page; defaults to 0.
    #[serde(default)]
    pub offset: Option<i64>,
}

/// Parameters of `info_narratives_for_item` and `info_relations_for_item`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoItemInput {
    /// Item id (canonical UUID).
    pub item_id: String,
}

/// Parameters of `info_entity_search`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoEntitySearchInput {
    /// Free-text query embedded and compared with the entity vectors.
    pub query: String,
    /// Entity kind: `category`, `tag` or `narrative` (case-insensitive).
    pub kind: String,
    /// Maximum number of hits; defaults to 10 and is capped at 20. The wire
    /// type matches the other paged tools (`Option<i64>`) so an out-of-range
    /// value is answered with the `validation_error` envelope instead of a
    /// transport-level deserialisation failure.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// The empty parameter object of `memory_status`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct EmptyInput {}

/// Parameters of `memory_overview`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryOverviewInput {
    /// `snapshot` (default) never silently switches to `live`.
    #[serde(default)]
    pub read_mode: Option<String>,
    /// Optional ISO-8601 instant for the overview.
    #[serde(default)]
    pub as_of: Option<String>,
}

/// Parameters of `memory_find`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryFindInput {
    /// Literal query over entry titles.
    #[serde(default)]
    pub query: Option<String>,
    /// Restrict to one memory kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Restrict to one memory status.
    #[serde(default)]
    pub status: Option<String>,
    /// Restrict to one memory intent.
    #[serde(default)]
    pub intent: Option<String>,
    /// Maximum number of entries; defaults to 20 and is capped at 100.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Opaque keyset cursor returned by the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// Parameters of `memory_read`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryReadInput {
    /// Opaque `iwmem1.` reference returned by `memory_find`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Start offset in code points; defaults to 0.
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size in code points; defaults to 2000 and is capped at 8000.
    #[serde(default)]
    pub limit: Option<i64>,
}
