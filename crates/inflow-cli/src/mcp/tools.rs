use std::collections::HashMap;

use super::budget::fit;
use super::inputs::{
    InfoAskInput, InfoCaptureInput, InfoEntitySearchInput, InfoFolderEntriesInput, InfoGetInput,
    InfoItemInput, InfoJobDetailsInput, InfoJobStatusInput, InfoNarrativesListInput,
    InfoPipelineSettingsUpdateInput, InfoSearchInput, InfoUpdateInput, InfoViewImageInput,
    MemoryFindInput, MemoryOverviewInput, MemoryReadInput,
};
use super::policy::{
    McpPolicy, DEFAULT_ENTITY_SEARCH_LIMIT, DEFAULT_MAX_SEARCH_LIMIT, ENTITY_SEARCH_KINDS,
    MAX_CITATIONS, MAX_ENTITY_SEARCH_LIMIT, MAX_MEMORY_FIND_LIMIT, MAX_MEMORY_READ_LIMIT,
    MAX_MEMORY_READ_OFFSET, MAX_NARRATIVES_LIMIT, MAX_NARRATIVES_OFFSET, MAX_SEARCH_OUTPUT_CHARS,
    MEMORY_ENTRY_KEYS, MEMORY_READ_ENTRY_KEYS,
};
use super::wire::{
    build_filters, denied, denied_memory, document_payload, insert_optional_text, item_fields,
    item_sources, item_subset, pick_fields, strip_job_error_messages, success, vector_summary,
};

use crate::contracts::failure_envelope;
use inflow_core::dto::{
    CaptureTextInput, CaptureUrlInput, PipelineSettings, SubscriptionDto, SubscriptionKind,
    SubscriptionRuntimeStatus, SubscriptionStatus,
};
use inflow_core::{
    AnswerMode, CloudPolicy, IwCore, IwError, SearchFilters, SearchMode, SecurityLevel,
    VisionPreviewResult,
};
use serde::Serialize;
use serde_json::{json, Map, Value};

#[derive(Serialize)]
struct McpSubscriptionSummary {
    id: String,
    name: String,
    kind: SubscriptionKind,
    enabled: bool,
    status: SubscriptionStatus,
    ingested_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_synced_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_sync_at: Option<String>,
    consecutive_failures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error_code: Option<String>,
}

impl From<&SubscriptionDto> for McpSubscriptionSummary {
    fn from(sub: &SubscriptionDto) -> Self {
        Self {
            id: sub.id.clone(),
            name: sub.name.clone(),
            kind: sub.kind,
            enabled: sub.enabled,
            status: sub.status,
            ingested_count: sub.ingested_count,
            last_synced_at: sub.last_synced_at.clone(),
            next_sync_at: sub.next_sync_at.clone(),
            consecutive_failures: sub.consecutive_failures,
            last_error_code: sub.last_error_code.clone(),
        }
    }
}

#[derive(Serialize)]
struct McpSubscriptionRuntimeSummary {
    running: bool,
    enabled: bool,
    paused_by_power: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    power_pause_reason: Option<String>,
    active_syncs: u32,
    total_subscriptions: u32,
    enabled_subscriptions: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_due_at: Option<String>,
}

impl From<SubscriptionRuntimeStatus> for McpSubscriptionRuntimeSummary {
    fn from(rt: SubscriptionRuntimeStatus) -> Self {
        Self {
            running: rt.running,
            enabled: rt.enabled,
            paused_by_power: rt.paused_by_power,
            power_pause_reason: rt.power_pause_reason,
            active_syncs: rt.active_syncs,
            total_subscriptions: rt.total_subscriptions,
            enabled_subscriptions: rt.enabled_subscriptions,
            next_due_at: rt.next_due_at,
        }
    }
}

const MAX_FOLDER_EXCERPT_CHARS: usize = 160;
const MAX_FOLDER_ENTRIES_LIMIT: u32 = 50;
const DEFAULT_FOLDER_ENTRIES_LIMIT: u32 = 20;

/// Result of `info_view_image`: base64-free metadata envelope plus optional JPEG bytes.
#[derive(Debug, Clone)]
pub struct McpImageOutcome {
    pub structured: Value,
    pub image: Option<VisionPreviewResult>,
}

// ----------------------------------------------------------------------
// Tool layer
// ----------------------------------------------------------------------

/// Permission-checked, transport-independent implementations of the tools.
pub struct McpTools<'a> {
    core: &'a IwCore,
    policy: McpPolicy,
}

impl<'a> McpTools<'a> {
    /// Bind the tool layer to one open core and one immutable policy.
    #[must_use]
    pub fn new(core: &'a IwCore, policy: McpPolicy) -> Self {
        Self { core, policy }
    }

    /// The policy in force for this tool layer.
    #[must_use]
    pub fn policy(&self) -> &McpPolicy {
        &self.policy
    }

    /// Hybrid search returning item-deduplicated, enriched, compact hits.
    #[must_use]
    pub fn info_search(&self, input: InfoSearchInput) -> Value {
        match self.try_info_search(input) {
            Ok(payload) => self.finish_with_cap(payload, MAX_SEARCH_OUTPUT_CHARS),
            Err(error) => failure_envelope(&error, Some("info_search")),
        }
    }

    /// Answer one question from local evidence with citations.
    #[must_use]
    pub fn info_ask(&self, input: InfoAskInput) -> Value {
        match self.try_info_ask(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_ask")),
        }
    }

    /// Return parse/embedding job status for one job or one item.
    #[must_use]
    pub fn info_job_status(&self, input: InfoJobStatusInput) -> Value {
        match self.try_info_job_status(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_job_status")),
        }
    }

    /// Return one item's metadata, sources, assets and optionally its text.
    #[must_use]
    pub fn info_get(&self, input: InfoGetInput) -> Value {
        match self.try_info_get(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_get")),
        }
    }

    /// Update whitelisted metadata with optimistic concurrency.
    #[must_use]
    pub fn info_update(&self, input: InfoUpdateInput) -> Value {
        match self.try_info_update(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_update")),
        }
    }

    /// Capture text or an HTTP(S) URL (writes are deny-by-default).
    #[must_use]
    pub fn info_capture(&self, input: InfoCaptureInput) -> Value {
        match self.try_info_capture(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_capture")),
        }
    }

    /// One durable job plus its optional pipeline projection.
    #[must_use]
    pub fn info_job_details(&self, input: InfoJobDetailsInput) -> Value {
        match self.try_info_job_details(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_job_details")),
        }
    }

    /// The persisted pipeline settings plus every declared stage definition.
    #[must_use]
    pub fn info_pipeline_settings_get(&self) -> Value {
        match self.try_info_pipeline_settings_get() {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_pipeline_settings_get")),
        }
    }

    /// Strictly validate and persist the pipeline settings (writes need the
    /// explicit write grant).
    #[must_use]
    pub fn info_pipeline_settings_update(&self, input: InfoPipelineSettingsUpdateInput) -> Value {
        match self.try_info_pipeline_settings_update(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_pipeline_settings_update")),
        }
    }

    /// One page of narratives, most recently updated first.
    #[must_use]
    pub fn info_narratives_list(&self, input: InfoNarrativesListInput) -> Value {
        match self.try_info_narratives_list(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_narratives_list")),
        }
    }

    /// Every narrative that contains one item.
    #[must_use]
    pub fn info_narratives_for_item(&self, input: InfoItemInput) -> Value {
        match self.try_info_narratives_for_item(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_narratives_for_item")),
        }
    }

    /// Every relation that has one item on either end.
    #[must_use]
    pub fn info_relations_for_item(&self, input: InfoItemInput) -> Value {
        match self.try_info_relations_for_item(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_relations_for_item")),
        }
    }

    /// Semantic search over the pipeline entity vectors.
    #[must_use]
    pub fn info_entity_search(&self, input: InfoEntitySearchInput) -> Value {
        match self.try_info_entity_search(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_entity_search")),
        }
    }

    /// Browse or filter indexed children inside a folder item with pagination.
    #[must_use]
    pub fn info_folder_entries(&self, input: InfoFolderEntriesInput) -> Value {
        match self.try_info_folder_entries(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_folder_entries")),
        }
    }

    /// Load a bounded JPEG preview of an image item, snapshot, or folder visual entry.
    #[must_use]
    pub fn info_view_image(&self, input: InfoViewImageInput) -> McpImageOutcome {
        match self.try_info_view_image(input) {
            Ok(outcome) => outcome,
            Err(error) => McpImageOutcome {
                structured: failure_envelope(&error, Some("info_view_image")),
                image: None,
            },
        }
    }

    /// List configured external subscriptions with safe status and scheduler metadata.
    #[must_use]
    pub fn info_subscriptions_list(&self) -> Value {
        match self.try_info_subscriptions_list() {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_subscriptions_list")),
        }
    }

    /// Aggregate persistent-memory status (metadata only).
    #[must_use]
    pub fn memory_status(&self) -> Value {
        match self.try_memory_status() {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_status")),
        }
    }

    /// Composition/completeness/demand summary for the local audience.
    #[must_use]
    pub fn memory_overview(&self, input: MemoryOverviewInput) -> Value {
        match self.try_memory_overview(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_overview")),
        }
    }

    /// Literal search over semantic memory entries (titles and refs only).
    #[must_use]
    pub fn memory_find(&self, input: MemoryFindInput) -> Value {
        match self.try_memory_find(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_find")),
        }
    }

    /// Read one bounded page of a memory entry revision.
    #[must_use]
    pub fn memory_read(&self, input: MemoryReadInput) -> Value {
        match self.try_memory_read(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_read")),
        }
    }

    // ------------------------------------------------------------------
    // Success paths
    // ------------------------------------------------------------------

    fn try_info_search(&self, input: InfoSearchInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_search"));
        }
        let limit = self.resolve_limit(input.limit, 10)?;
        let mode = match input.mode.as_deref() {
            Some(raw) => SearchMode::parse(raw)?,
            None => SearchMode::Hybrid,
        };
        let filters = build_filters(
            input.item_type.as_deref(),
            input.category.as_deref(),
            input.tags.as_deref(),
        )?;
        let data = self
            .core
            .search_hybrid(&input.query, limit, mode, &filters)?;

        let raw_hits = data
            .get("hits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut deduped = dedup_and_merge_hits(raw_hits, limit as usize);
        let item_ids: Vec<String> = deduped.iter().map(|hit| hit.item_id.clone()).collect();
        if !item_ids.is_empty() {
            // MCP is an external untrusted boundary: never expose local_only/private previews.
            if let Ok(Value::Object(enriched_root)) =
                self.core.enrich_search_hits(&item_ids, &input.query, false)
            {
                if let Some(items_map) = enriched_root.get("items").and_then(Value::as_object) {
                    for hit in &mut deduped {
                        if let Some(extra) = items_map.get(&hit.item_id).and_then(Value::as_object)
                        {
                            hit.apply_enrichment(extra);
                        }
                    }
                }
            }
        }
        let snippet_cap = snippet_cap_for_count(deduped.len());
        let results: Vec<Value> = deduped
            .into_iter()
            .map(|hit| hit.into_json(snippet_cap))
            .collect();

        let mut fields = Map::new();
        fields.insert(
            "query".to_owned(),
            data.get("query")
                .cloned()
                .unwrap_or(Value::String(input.query)),
        );
        fields.insert(
            "mode".to_owned(),
            data.get("mode").cloned().unwrap_or(Value::Null),
        );
        fields.insert("count".to_owned(), json!(results.len()));
        fields.insert("results".to_owned(), Value::Array(results));
        let degraded = data
            .get("degraded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        fields.insert("degraded".to_owned(), Value::Bool(degraded));
        if let Some(reason) = non_empty_string(data.get("degraded_reason")) {
            fields.insert("degraded_reason".to_owned(), Value::String(reason));
        }
        if let Some(channels) = data.get("channels").filter(|v| v.is_object()) {
            fields.insert("channels".to_owned(), channels.clone());
        }
        if degraded {
            fields.insert(
                "vector".to_owned(),
                vector_summary(data.get("vector").unwrap_or(&Value::Null)),
            );
        }
        Ok(success(fields))
    }

    fn try_info_ask(&self, input: InfoAskInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_ask"));
        }
        if !self.policy.allow_ask {
            return Ok(denied("ask", "info_ask"));
        }
        let limit = self.resolve_limit(input.limit, 8)?;
        let requested = match input.mode.as_deref() {
            Some(raw) => raw.trim().to_ascii_lowercase(),
            None => "auto".to_owned(),
        };
        if !matches!(requested.as_str(), "auto" | "extractive" | "llm") {
            return Err(IwError::validation(
                "mode",
                "mode must be one of: auto, extractive, llm",
            ));
        }
        if requested == "llm" && !self.policy.allow_llm {
            return Ok(denied("llm", "info_ask"));
        }
        let mode = if !self.policy.allow_llm {
            AnswerMode::Extractive
        } else {
            match requested.as_str() {
                "extractive" => AnswerMode::Extractive,
                "llm" => AnswerMode::Llm,
                _ => AnswerMode::Auto,
            }
        };
        let answer = self
            .core
            .ask(&input.question, limit, mode, &SearchFilters::none())?;
        let Value::Object(mut fields) = answer else {
            return Err(IwError::internal("answer payload is not an object"));
        };
        if let Some(Value::String(text)) = fields.get_mut("answer") {
            if text.chars().count() > self.policy.max_text_chars {
                let truncated: String = text.chars().take(self.policy.max_text_chars).collect();
                *text = format!("{truncated}…");
                fields.insert("truncated".to_owned(), Value::Bool(true));
            }
        }
        if let Some(Value::Array(citations)) = fields.get_mut("citations") {
            citations.truncate(MAX_CITATIONS);
        }
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_info_job_status(&self, input: InfoJobStatusInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_job_status"));
        }
        if input.job_id.is_some() && input.item_id.is_some() {
            return Err(IwError::validation(
                "job_id",
                "provide either job_id or item_id, not both",
            ));
        }
        let limit = self.resolve_limit(input.limit, DEFAULT_MAX_SEARCH_LIMIT)?;
        if let Some(job_id) = input.job_id {
            let job_id = job_id.trim().to_owned();
            if job_id.is_empty() {
                return Err(IwError::validation("job_id", "job_id must be text"));
            }
            let payload = self.core.list_jobs(None, None, 500, 0)?;
            let found = payload
                .get("jobs")
                .and_then(Value::as_array)
                .and_then(|jobs| {
                    jobs.iter()
                        .find(|job| job.get("id").and_then(Value::as_str) == Some(&job_id))
                        .cloned()
                });
            let Some(job) = found else {
                return Err(IwError::job_not_found(&job_id));
            };
            let mut fields = Map::new();
            fields.insert("count".to_owned(), json!(1));
            fields.insert("jobs".to_owned(), Value::Array(vec![job]));
            return Ok(success(fields));
        }
        let item_filter = match input.item_id.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(IwError::validation("item_id", "item_id must be text"));
                }
                Some(trimmed)
            }
            None => None,
        };
        let payload = self.core.list_jobs(None, item_filter, limit, 0)?;
        let mut fields = Map::new();
        fields.insert(
            "count".to_owned(),
            payload.get("count").cloned().unwrap_or(json!(0)),
        );
        fields.insert(
            "jobs".to_owned(),
            payload.get("jobs").cloned().unwrap_or_else(|| json!([])),
        );
        Ok(success(fields))
    }

    fn try_info_get(&self, input: InfoGetInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_get"));
        }
        let include_text = input.include_text.unwrap_or(true);
        let offset = match input.offset {
            Some(raw) => usize::try_from(raw).map_err(|_| {
                IwError::validation("offset", "offset must be a non-negative integer")
            })?,
            None => 0,
        };
        let text_limit = self.resolve_text_limit(input.max_text_chars)?;
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        if item.security_level == SecurityLevel::Secret {
            return Err(
                IwError::secret_not_supported("secret items are not exposed through MCP")
                    .with_detail("field", "security_level"),
            );
        }
        let document = document_payload(&item, include_text, offset, text_limit);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id.clone()));
        fields.insert("item".to_owned(), item_fields(&item));
        fields.insert("sources".to_owned(), item_sources(&item));
        fields.insert("assets".to_owned(), json!([]));
        fields.insert("document".to_owned(), document);
        fields.insert("revision".to_owned(), json!(item.revision));

        // Attach folder summary and remote-safe visual preview handles (no local_only/private previews).
        if let Ok(Value::Object(enriched_root)) =
            self.core
                .enrich_search_hits(std::slice::from_ref(&item.id), "", false)
        {
            if let Some(extra) = enriched_root
                .get("items")
                .and_then(Value::as_object)
                .and_then(|map| map.get(&item.id))
                .and_then(Value::as_object)
            {
                if let Some(folder) = extra.get("folder").filter(|v| v.is_object()) {
                    fields.insert("folder".to_owned(), compact_folder_summary(folder));
                }
                if let Some(previews) = extra.get("previews").and_then(Value::as_array) {
                    let compact = compact_previews_array(previews);
                    if !compact.is_empty() {
                        fields.insert("previews".to_owned(), Value::Array(compact));
                    }
                } else if let Some(reason) =
                    non_empty_string(extra.get("preview_unavailable_reason"))
                {
                    fields.insert(
                        "preview_unavailable_reason".to_owned(),
                        Value::String(reason),
                    );
                }
            }
        }
        Ok(success(fields))
    }

    fn try_info_update(&self, input: InfoUpdateInput) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_update"));
        }
        let expected_revision = u32::try_from(input.expected_revision).map_err(|_| {
            IwError::validation(
                "expected_revision",
                "expected_revision must be a non-negative integer",
            )
        })?;
        let mut patch = Map::new();
        if let Some(title) = input.title {
            patch.insert("title".to_owned(), Value::String(title));
        }
        if let Some(summary) = input.summary {
            patch.insert("summary".to_owned(), Value::String(summary));
        }
        if let Some(category) = input.category {
            patch.insert("category".to_owned(), Value::String(category));
        }
        if let Some(tags) = input.tags {
            patch.insert(
                "tags".to_owned(),
                Value::Array(tags.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(cloud_policy) = input.cloud_policy {
            let parsed = CloudPolicy::parse(&cloud_policy, "cloud_policy")?;
            patch.insert(
                "cloud_policy".to_owned(),
                Value::String(parsed.as_str().to_owned()),
            );
        }
        if patch.is_empty() {
            return Err(IwError::validation(
                "title",
                "provide at least one field to update",
            ));
        }
        let detail = self
            .core
            .update_item(&input.item_id, expected_revision, &patch)?;
        let mut fields = Map::new();
        fields.insert(
            "item_id".to_owned(),
            detail.get("id").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "revision".to_owned(),
            detail
                .get("current_revision")
                .cloned()
                .unwrap_or(Value::Null),
        );
        fields.insert("item".to_owned(), item_subset(&detail));
        Ok(success(fields))
    }

    fn try_info_capture(&self, input: InfoCaptureInput) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_capture"));
        }
        if input.text.is_some() && input.url.is_some() {
            return Err(IwError::validation(
                "text",
                "provide either text or url, not both",
            ));
        }
        if input.text.is_none() && input.url.is_none() {
            return Err(IwError::validation("text", "provide text or url"));
        }
        let security = match input.security_level.as_deref() {
            Some(raw) => SecurityLevel::parse(raw, "security_level")?,
            None => SecurityLevel::Normal,
        };
        if security == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be captured through MCP",
            )
            .with_detail("field", "security_level"));
        }
        let cloud_policy = match input.cloud_policy.as_deref() {
            Some(raw) => Some(CloudPolicy::parse(raw, "cloud_policy")?),
            None => None,
        };
        let (captured, kind) = if let Some(text) = input.text {
            let captured = self.core.capture_text(CaptureTextInput {
                text,
                title: input.title,
                item_type: None,
                security_level: Some(security),
                cloud_policy,
                source_app: None,
                metadata: None,
            })?;
            (captured.item, "text")
        } else if let Some(url) = input.url {
            let captured = self.core.capture_url(CaptureUrlInput {
                url,
                title: input.title,
                security_level: Some(security),
                cloud_policy,
                source_app: None,
                metadata: None,
                enqueue_fetch: false,
            })?;
            (captured.item, "url")
        } else {
            return Err(IwError::validation("text", "provide text or url"));
        };
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(captured.id.clone()));
        fields.insert("captured".to_owned(), Value::String(kind.to_owned()));
        fields.insert("item".to_owned(), item_fields(&captured));
        fields.insert("sources".to_owned(), item_sources(&captured));
        Ok(success(fields))
    }

    fn try_info_job_details(&self, input: InfoJobDetailsInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_job_details"));
        }
        let details = self.core.desktop_job_details(&input.job_id)?;
        let Value::Object(fields) = serde_json::to_value(details)
            .map_err(|_| IwError::internal("job details payload is not serializable"))?
        else {
            return Err(IwError::internal("job details payload is not an object"));
        };
        Ok(success(fields))
    }

    fn try_info_pipeline_settings_get(&self) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_pipeline_settings_get"));
        }
        let view = self.core.desktop_pipeline_settings()?;
        let Value::Object(fields) = serde_json::to_value(view)
            .map_err(|_| IwError::internal("pipeline settings payload is not serializable"))?
        else {
            return Err(IwError::internal(
                "pipeline settings payload is not an object",
            ));
        };
        Ok(success(fields))
    }

    fn try_info_pipeline_settings_update(
        &self,
        input: InfoPipelineSettingsUpdateInput,
    ) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_pipeline_settings_update"));
        }
        let settings: PipelineSettings = serde_json::from_value(input.settings).map_err(|_| {
            IwError::validation(
                "settings",
                "settings must match the pipeline settings contract",
            )
        })?;
        let view = self.core.desktop_update_pipeline_settings(&settings)?;
        let Value::Object(fields) = serde_json::to_value(view)
            .map_err(|_| IwError::internal("pipeline settings payload is not serializable"))?
        else {
            return Err(IwError::internal(
                "pipeline settings payload is not an object",
            ));
        };
        Ok(success(fields))
    }

    fn try_info_narratives_list(&self, input: InfoNarrativesListInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_narratives_list"));
        }
        let limit = self.resolve_narratives_limit(input.limit)?;
        let offset = self.resolve_narratives_offset(input.offset)?;
        let narratives = self.core.list_narratives(limit, offset)?;
        let narratives = serde_json::to_value(narratives)
            .map_err(|_| IwError::internal("narrative payload is not serializable"))?;
        let count = narratives.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("count".to_owned(), json!(count));
        fields.insert("limit".to_owned(), json!(limit));
        fields.insert("offset".to_owned(), json!(offset));
        fields.insert("narratives".to_owned(), narratives);
        Ok(success(fields))
    }

    fn try_info_narratives_for_item(&self, input: InfoItemInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_narratives_for_item"));
        }
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        let narratives = self.core.narratives_for_item(&item.id)?;
        let narratives = serde_json::to_value(narratives)
            .map_err(|_| IwError::internal("narrative payload is not serializable"))?;
        let count = narratives.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id));
        fields.insert("count".to_owned(), json!(count));
        fields.insert("narratives".to_owned(), narratives);
        Ok(success(fields))
    }

    fn try_info_relations_for_item(&self, input: InfoItemInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_relations_for_item"));
        }
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        let relations = self.core.relations_for_item(&item.id)?;
        let relations = serde_json::to_value(relations)
            .map_err(|_| IwError::internal("relation payload is not serializable"))?;
        let count = relations.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id));
        fields.insert("count".to_owned(), json!(count));
        fields.insert("relations".to_owned(), relations);
        Ok(success(fields))
    }

    fn try_info_entity_search(&self, input: InfoEntitySearchInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_entity_search"));
        }
        let kind = Self::resolve_entity_kind(&input.kind)?;
        let limit = Self::resolve_entity_limit(input.limit)?;
        let data = self
            .core
            .semantic_entity_search(&input.query, &kind, limit)?;
        let mut hits: Vec<Value> = Vec::new();
        if let Some(rows) = data.get("hits").and_then(Value::as_array) {
            for row in rows {
                let mut entry = Map::new();
                for key in ["kind", "key"] {
                    entry.insert(key.to_owned(), row.get(key).cloned().unwrap_or(Value::Null));
                }
                entry.insert(
                    "score".to_owned(),
                    json!(round_entity_score(row.get("score"))),
                );
                for key in ["title", "summary", "item_count"] {
                    entry.insert(key.to_owned(), row.get(key).cloned().unwrap_or(Value::Null));
                }
                hits.push(Value::Object(entry));
            }
        }
        let mut fields = Map::new();
        fields.insert(
            "query".to_owned(),
            data.get("query").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "kind".to_owned(),
            data.get("kind").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "total".to_owned(),
            data.get("total").cloned().unwrap_or(Value::Null),
        );
        fields.insert("hits".to_owned(), Value::Array(hits));
        Ok(success(fields))
    }

    fn try_info_folder_entries(&self, input: InfoFolderEntriesInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_folder_entries"));
        }
        let limit = match input.limit {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("limit", "limit must be a non-negative integer")
                })?;
                if !(1..=MAX_FOLDER_ENTRIES_LIMIT).contains(&value) {
                    return Err(IwError::validation(
                        "limit",
                        format!("limit must be between 1 and {MAX_FOLDER_ENTRIES_LIMIT}"),
                    )
                    .with_detail("max", MAX_FOLDER_ENTRIES_LIMIT));
                }
                value
            }
            None => DEFAULT_FOLDER_ENTRIES_LIMIT,
        };
        let offset = match input.offset {
            Some(raw) => u32::try_from(raw).map_err(|_| {
                IwError::validation("offset", "offset must be a non-negative integer")
            })?,
            None => 0,
        };
        let payload = self.core.list_folder_entries_compact(
            &input.item_id,
            input.query.as_deref(),
            input.entry_type.as_deref(),
            limit,
            offset,
        )?;
        let entries: Vec<Value> = payload
            .get("entries")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(compact_folder_entry).collect())
            .unwrap_or_default();
        let total = payload.get("total").and_then(Value::as_u64).unwrap_or(0);
        let mut fields = Map::new();
        fields.insert(
            "item_id".to_owned(),
            payload
                .get("item_id")
                .cloned()
                .unwrap_or(Value::String(input.item_id)),
        );
        fields.insert("total".to_owned(), json!(total));
        fields.insert("limit".to_owned(), json!(limit));
        fields.insert("offset".to_owned(), json!(offset));
        fields.insert("entries".to_owned(), Value::Array(entries));
        Ok(success(fields))
    }

    fn try_info_view_image(&self, input: InfoViewImageInput) -> Result<McpImageOutcome, IwError> {
        if !self.policy.allow_read {
            return Ok(McpImageOutcome {
                structured: denied("read", "info_view_image"),
                image: None,
            });
        }
        let detail = input.detail.as_deref().unwrap_or("low");
        // MCP clients are treated as an external boundary: disallow local_only/private images.
        let preview = self.core.view_item_image_preview(
            &input.item_id,
            input.entry_id.as_deref(),
            detail,
            false,
        )?;
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(preview.item_id.clone()));
        if let Some(ref entry_id) = preview.entry_id {
            fields.insert("entry_id".to_owned(), Value::String(entry_id.clone()));
        }
        fields.insert("detail".to_owned(), Value::String(preview.detail.clone()));
        fields.insert(
            "media_type".to_owned(),
            Value::String(preview.media_type.clone()),
        );
        fields.insert("width".to_owned(), json!(preview.width));
        fields.insert("height".to_owned(), json!(preview.height));
        fields.insert("byte_len".to_owned(), json!(preview.byte_len));
        fields.insert("label".to_owned(), Value::String(preview.label.clone()));
        Ok(McpImageOutcome {
            structured: success(fields),
            image: Some(preview),
        })
    }

    fn try_info_subscriptions_list(&self) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_subscriptions_list"));
        }
        let raw_subscriptions = self.core.list_subscriptions()?;
        let runtime =
            McpSubscriptionRuntimeSummary::from(self.core.get_subscription_runtime_status()?);
        let summaries: Vec<McpSubscriptionSummary> =
            raw_subscriptions.iter().map(Into::into).collect();
        let count = summaries.len();
        let subscriptions = serde_json::to_value(summaries)
            .map_err(|_| IwError::internal("subscription list payload is not serializable"))?;
        let runtime = serde_json::to_value(runtime)
            .map_err(|_| IwError::internal("subscription runtime payload is not serializable"))?;
        let mut fields = Map::new();
        fields.insert("count".to_owned(), json!(count));
        fields.insert("runtime".to_owned(), runtime);
        fields.insert("subscriptions".to_owned(), subscriptions);
        Ok(success(fields))
    }

    fn try_memory_status(&self) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_status"));
        }
        let mut payload = self.core.memory_status()?;
        strip_job_error_messages(&mut payload);
        let Value::Object(mut fields) = payload else {
            return Err(IwError::internal("memory status payload is not an object"));
        };
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_memory_overview(&self, input: MemoryOverviewInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_overview"));
        }
        let read_mode = match input.read_mode.as_deref() {
            Some(raw) => {
                let mode = raw.trim().to_ascii_lowercase();
                if !matches!(mode.as_str(), "snapshot" | "live") {
                    return Err(IwError::validation(
                        "read_mode",
                        "read_mode must be one of: snapshot, live",
                    ));
                }
                mode
            }
            None => "snapshot".to_owned(),
        };
        let payload = self.core.memory_overview(
            &read_mode,
            "local",
            input.as_of.as_deref().map(str::trim),
        )?;
        let Value::Object(mut fields) = payload else {
            return Err(IwError::internal(
                "memory overview payload is not an object",
            ));
        };
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_memory_find(&self, input: MemoryFindInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_find"));
        }
        let limit = match input.limit {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("limit", "limit must be a non-negative integer")
                })?;
                if !(1..=MAX_MEMORY_FIND_LIMIT).contains(&value) {
                    return Err(IwError::validation(
                        "limit",
                        format!("limit must be between 1 and {MAX_MEMORY_FIND_LIMIT}"),
                    )
                    .with_detail("max", MAX_MEMORY_FIND_LIMIT));
                }
                value
            }
            None => 20,
        };
        let mut params = Map::new();
        params.insert("audience".to_owned(), Value::String("local".to_owned()));
        params.insert("limit".to_owned(), json!(limit));
        insert_optional_text(&mut params, "query", input.query.as_deref());
        insert_optional_text(&mut params, "kind", input.kind.as_deref());
        insert_optional_text(&mut params, "status", input.status.as_deref());
        insert_optional_text(&mut params, "intent", input.intent.as_deref());
        insert_optional_text(&mut params, "cursor", input.cursor.as_deref());
        let payload = self.core.memory_find(&Value::Object(params))?;
        let entries: Vec<Value> = payload
            .get("entries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| pick_fields(entry, &MEMORY_ENTRY_KEYS))
                    .collect()
            })
            .unwrap_or_default();
        let mut fields = Map::new();
        fields.insert(
            "count".to_owned(),
            payload
                .get("count")
                .cloned()
                .unwrap_or(json!(entries.len())),
        );
        fields.insert("entries".to_owned(), Value::Array(entries));
        fields.insert(
            "cursor".to_owned(),
            payload.get("cursor").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "audience".to_owned(),
            payload
                .get("audience")
                .cloned()
                .unwrap_or_else(|| Value::String("local".to_owned())),
        );
        fields.insert(
            "coverage".to_owned(),
            payload.get("coverage").cloned().unwrap_or(Value::Null),
        );
        Ok(success(fields))
    }

    fn try_memory_read(&self, input: MemoryReadInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_read"));
        }
        let reference = input.reference.trim().to_owned();
        if reference.is_empty() {
            return Err(IwError::validation("ref", "ref must be text"));
        }
        let offset = match input.offset {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("offset", "offset must be a non-negative integer")
                })?;
                if value > MAX_MEMORY_READ_OFFSET {
                    return Err(IwError::validation(
                        "offset",
                        format!("offset must be between 0 and {MAX_MEMORY_READ_OFFSET}"),
                    )
                    .with_detail("max", MAX_MEMORY_READ_OFFSET));
                }
                value
            }
            None => 0,
        };
        let limit = match input.limit {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("limit", "limit must be a non-negative integer")
                })?;
                if !(1..=MAX_MEMORY_READ_LIMIT).contains(&value) {
                    return Err(IwError::validation(
                        "limit",
                        format!("limit must be between 1 and {MAX_MEMORY_READ_LIMIT}"),
                    )
                    .with_detail("max", MAX_MEMORY_READ_LIMIT));
                }
                value
            }
            None => 2_000,
        };
        let payload = self.core.memory_read(&reference, offset, limit, "local")?;
        let entry = payload
            .get("entry")
            .map(|entry| pick_fields(entry, &MEMORY_READ_ENTRY_KEYS))
            .unwrap_or_else(|| Value::Object(Map::new()));
        let content = payload.get("content").cloned().unwrap_or_else(|| json!(""));
        let mut fields = Map::new();
        fields.insert(
            "ref".to_owned(),
            payload
                .get("ref")
                .cloned()
                .unwrap_or(Value::String(reference)),
        );
        fields.insert(
            "current".to_owned(),
            payload
                .get("current")
                .cloned()
                .unwrap_or(Value::Bool(false)),
        );
        fields.insert(
            "revision".to_owned(),
            payload.get("revision").cloned().unwrap_or(Value::Null),
        );
        fields.insert("offset".to_owned(), json!(offset));
        fields.insert(
            "next_offset".to_owned(),
            payload.get("next_offset").cloned().unwrap_or(Value::Null),
        );
        fields.insert("content".to_owned(), content);
        fields.insert("entry".to_owned(), entry);
        fields.insert(
            "audience".to_owned(),
            payload
                .get("audience")
                .cloned()
                .unwrap_or_else(|| Value::String("local".to_owned())),
        );
        fields.insert(
            "coverage".to_owned(),
            payload.get("coverage").cloned().unwrap_or(Value::Null),
        );
        Ok(success(fields))
    }

    // ------------------------------------------------------------------
    // Input helpers
    // ------------------------------------------------------------------

    fn resolve_limit(&self, raw: Option<i64>, default: u32) -> Result<u32, IwError> {
        let limit = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("limit", "limit must be a non-negative integer")
            })?,
            None => default,
        };
        if !(1..=self.policy.max_search_limit).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!(
                    "limit must be between 1 and {}",
                    self.policy.max_search_limit
                ),
            )
            .with_detail("max", self.policy.max_search_limit));
        }
        Ok(limit)
    }

    /// Normalize the entity kind; unknown kinds never reach the core.
    fn resolve_entity_kind(raw: &str) -> Result<String, IwError> {
        let kind = raw.trim().to_ascii_lowercase();
        if !ENTITY_SEARCH_KINDS.contains(&kind.as_str()) {
            return Err(IwError::validation(
                "kind",
                "kind must be one of: category, tag, narrative",
            ));
        }
        Ok(kind)
    }

    /// Bound the entity-search page size (1-20, default 10).
    fn resolve_entity_limit(raw: Option<i64>) -> Result<u32, IwError> {
        let limit = raw.unwrap_or(i64::from(DEFAULT_ENTITY_SEARCH_LIMIT));
        if !(1..=i64::from(MAX_ENTITY_SEARCH_LIMIT)).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!("limit must be between 1 and {MAX_ENTITY_SEARCH_LIMIT}"),
            )
            .with_detail("max", MAX_ENTITY_SEARCH_LIMIT));
        }
        // The range check above bounds the value, so the narrowing cannot fail.
        Ok(u32::try_from(limit).unwrap_or(MAX_ENTITY_SEARCH_LIMIT))
    }

    fn resolve_text_limit(&self, raw: Option<i64>) -> Result<usize, IwError> {
        match raw {
            Some(value) => {
                let value = usize::try_from(value).map_err(|_| {
                    IwError::validation(
                        "max_text_chars",
                        "max_text_chars must be a non-negative integer",
                    )
                })?;
                Ok(value.min(self.policy.max_text_chars))
            }
            None => Ok(self.policy.max_text_chars),
        }
    }

    fn resolve_narratives_limit(&self, raw: Option<i64>) -> Result<u32, IwError> {
        let limit = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("limit", "limit must be a non-negative integer")
            })?,
            None => 20,
        };
        if !(1..=MAX_NARRATIVES_LIMIT).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!("limit must be between 1 and {MAX_NARRATIVES_LIMIT}"),
            )
            .with_detail("max", MAX_NARRATIVES_LIMIT));
        }
        Ok(limit)
    }

    fn resolve_narratives_offset(&self, raw: Option<i64>) -> Result<u32, IwError> {
        let offset = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("offset", "offset must be a non-negative integer")
            })?,
            None => 0,
        };
        if offset > MAX_NARRATIVES_OFFSET {
            return Err(IwError::validation(
                "offset",
                format!("offset must be between 0 and {MAX_NARRATIVES_OFFSET}"),
            )
            .with_detail("max", MAX_NARRATIVES_OFFSET));
        }
        Ok(offset)
    }

    // ------------------------------------------------------------------
    // Output size limiting
    // ------------------------------------------------------------------

    /// Apply the response budget to a successful payload; refusals and
    /// validation failures keep their fixed small envelope.
    fn finish(&self, payload: Value) -> Value {
        self.finish_with_cap(payload, self.policy.max_output_chars)
    }

    fn finish_with_cap(&self, payload: Value, cap: usize) -> Value {
        if payload.get("ok").and_then(Value::as_bool) != Some(true) {
            return payload;
        }
        fit(payload, self.policy.max_output_chars.min(cap))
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
    source: Option<String>,
    fts_rank: Option<u64>,
    vector_rank: Option<u64>,
    vector_similarity: Option<f64>,
    folder: Option<Value>,
    previews: Vec<Value>,
    preview_unavailable_reason: Option<String>,
}

impl DedupHit {
    fn from_raw(hit: &Map<String, Value>, item_id: String) -> Self {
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
            .trim()
            .to_owned();
        let category = non_empty_string(hit.get("category"));
        let tags = string_list(hit.get("tags"));
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let score = rounded_score(hit.get("score"));
        let fts_rank = hit.get("fts_rank").and_then(Value::as_u64);
        let vector_rank = hit.get("vector_rank").and_then(Value::as_u64);
        let vector_similarity = rounded_f64(hit.get("vector_similarity"));
        let folder = hit.get("folder").filter(|v| v.is_object()).cloned();
        let previews = hit
            .get("previews")
            .and_then(Value::as_array)
            .map(|items| compact_previews_array(items))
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
            source: None,
            fts_rank,
            vector_rank,
            vector_similarity,
            folder,
            previews,
            preview_unavailable_reason,
        }
    }

    fn merge_raw(&mut self, other: &Map<String, Value>) {
        if let Some(score) = rounded_score(other.get("score")) {
            let replace = match self.score {
                Some(prev) => score > prev,
                None => true,
            };
            if replace {
                self.score = Some(score);
            }
        }
        if let Some(rank) = other.get("fts_rank").and_then(Value::as_u64) {
            self.fts_rank = Some(self.fts_rank.map_or(rank, |prev| prev.min(rank)));
        }
        if let Some(rank) = other.get("vector_rank").and_then(Value::as_u64) {
            self.vector_rank = Some(self.vector_rank.map_or(rank, |prev| prev.min(rank)));
        }
        if let Some(sim) = rounded_f64(other.get("vector_similarity")) {
            let replace = match self.vector_similarity {
                Some(prev) => sim > prev,
                None => true,
            };
            if replace {
                self.vector_similarity = Some(sim);
            }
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

    fn apply_enrichment(&mut self, extra: &Map<String, Value>) {
        if let Some(kind) = non_empty_string(extra.get("kind")) {
            self.kind = kind;
        }
        if let Some(source) = non_empty_string(extra.get("source")) {
            self.source = Some(source);
        }
        if let Some(folder) = extra.get("folder").filter(|v| v.is_object()) {
            self.folder = Some(compact_folder_summary(folder));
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
        let mut map = Map::new();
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
        let combined = match self.extra_snippet {
            Some(extra) if !self.snippet.is_empty() => format!("{}\n...\n{}", self.snippet, extra),
            Some(extra) => extra,
            None => self.snippet,
        };
        if !combined.is_empty() {
            let total = combined.chars().count();
            if total > snippet_cap {
                let clipped: String = combined.chars().take(snippet_cap).collect();
                map.insert("snippet".to_owned(), Value::String(format!("{clipped}…")));
                map.insert("snippet_truncated".to_owned(), Value::Bool(true));
            } else {
                map.insert("snippet".to_owned(), Value::String(combined));
            }
        }
        if let Some(score) = self.score {
            map.insert("score".to_owned(), Value::from(score));
        }
        if let Some(source) = self.source {
            map.insert("source".to_owned(), Value::String(source));
        }
        let mut signals = Map::new();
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

fn snippet_cap_for_count(count: usize) -> usize {
    match count {
        0..=3 => 360,
        4..=7 => 220,
        _ => 140,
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

fn rounded_score(value: Option<&Value>) -> Option<f64> {
    let number = value.and_then(Value::as_f64)?;
    if number.is_finite() {
        Some((number * 10_000.0).round() / 10_000.0)
    } else {
        None
    }
}

fn compact_previews_array(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let mut preview = Map::new();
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
    let mut entry = Map::new();
    for key in ["entry_id", "path", "name", "kind", "extension"] {
        if let Some(text) = non_empty_string(obj.get(key)) {
            entry.insert(key.to_owned(), Value::String(text));
        }
    }
    if let Some(size) = obj.get("size_bytes").and_then(Value::as_u64) {
        entry.insert("size_bytes".to_owned(), Value::from(size));
    }
    if let Some(excerpt) = non_empty_string(obj.get("excerpt")) {
        let clipped: String = excerpt.chars().take(MAX_FOLDER_EXCERPT_CHARS).collect();
        entry.insert("excerpt".to_owned(), Value::String(clipped));
    }
    if obj.get("has_preview").and_then(Value::as_bool) == Some(true) {
        entry.insert("has_preview".to_owned(), Value::Bool(true));
    }
    if entry.is_empty() {
        None
    } else {
        Some(Value::Object(entry))
    }
}

fn compact_folder_summary(folder: &Value) -> Value {
    let Some(obj) = folder.as_object() else {
        return Value::Null;
    };
    let mut summary = Map::new();
    if let Some(kind) = non_empty_string(obj.get("folder_kind")) {
        summary.insert("folder_kind".to_owned(), Value::String(kind));
    }
    for key in ["total_files", "total_dirs", "total_bytes"] {
        if let Some(num) = obj.get(key).and_then(Value::as_u64) {
            summary.insert(key.to_owned(), Value::from(num));
        }
    }
    let sample_paths = string_list(obj.get("sample_paths"));
    if !sample_paths.is_empty() {
        summary.insert(
            "sample_paths".to_owned(),
            Value::Array(
                sample_paths
                    .into_iter()
                    .take(4)
                    .map(Value::String)
                    .collect(),
            ),
        );
    }
    if let Some(children) = obj.get("matched_children").and_then(Value::as_array) {
        let compact: Vec<Value> = children
            .iter()
            .filter_map(compact_folder_entry)
            .take(3)
            .collect();
        if !compact.is_empty() {
            summary.insert("matched_children".to_owned(), Value::Array(compact));
        }
    }
    Value::Object(summary)
}

/// Round one entity similarity to three decimal places for the wire.
///
/// A missing or non-finite score becomes `0.0` so the envelope stays valid JSON.
fn round_entity_score(raw: Option<&Value>) -> f64 {
    let score = raw.and_then(Value::as_f64).unwrap_or_default();
    if !score.is_finite() {
        return 0.0;
    }
    (score * 1000.0).round() / 1000.0
}
