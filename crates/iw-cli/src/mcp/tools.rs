use super::budget::fit;
use super::inputs::{
    InfoAskInput, InfoCaptureInput, InfoEntitySearchInput, InfoGetInput, InfoItemInput,
    InfoJobDetailsInput, InfoJobStatusInput, InfoNarrativesListInput,
    InfoPipelineSettingsUpdateInput, InfoSearchInput, InfoUpdateInput, MemoryFindInput,
    MemoryOverviewInput, MemoryReadInput,
};
use super::policy::{
    McpPolicy, DEFAULT_ENTITY_SEARCH_LIMIT, DEFAULT_MAX_SEARCH_LIMIT, ENTITY_SEARCH_KINDS,
    MAX_CITATIONS, MAX_ENTITY_SEARCH_LIMIT, MAX_MEMORY_FIND_LIMIT, MAX_MEMORY_READ_LIMIT,
    MAX_MEMORY_READ_OFFSET, MAX_NARRATIVES_LIMIT, MAX_NARRATIVES_OFFSET, MAX_SNIPPET_CHARS,
    MEMORY_ENTRY_KEYS, MEMORY_READ_ENTRY_KEYS,
};
use super::wire::{
    build_filters, denied, denied_memory, document_payload, insert_optional_text, item_fields,
    item_sources, item_subset, pick_fields, strip_job_error_messages, success, vector_summary,
};

use crate::contracts::failure_envelope;
use iw_core::dto::{CaptureTextInput, CaptureUrlInput, PipelineSettings};
use iw_core::{AnswerMode, CloudPolicy, IwCore, IwError, SearchFilters, SearchMode, SecurityLevel};
use serde_json::{json, Map, Value};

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

    /// Hybrid search returning compact, citation-ready hits.
    #[must_use]
    pub fn info_search(&self, input: InfoSearchInput) -> Value {
        match self.try_info_search(input) {
            Ok(payload) => self.finish(payload),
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

        let mut results: Vec<Value> = Vec::new();
        if let Some(hits) = data.get("hits").and_then(Value::as_array) {
            for hit in hits {
                results.push(self.compact_hit(hit));
            }
        }
        let mut fields = Map::new();
        fields.insert(
            "query".to_owned(),
            data.get("query").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "mode".to_owned(),
            data.get("mode").cloned().unwrap_or(Value::Null),
        );
        fields.insert("count".to_owned(), json!(results.len()));
        fields.insert("results".to_owned(), Value::Array(results));
        fields.insert(
            "degraded".to_owned(),
            data.get("degraded").cloned().unwrap_or(Value::Bool(false)),
        );
        fields.insert(
            "degraded_reason".to_owned(),
            data.get("degraded_reason").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "channels".to_owned(),
            data.get("channels").cloned().unwrap_or_else(|| json!({})),
        );
        if data.get("degraded").and_then(Value::as_bool) == Some(true) {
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
        let document = document_payload(&item, include_text, text_limit);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id.clone()));
        fields.insert("item".to_owned(), item_fields(&item));
        fields.insert("sources".to_owned(), item_sources(&item));
        fields.insert("assets".to_owned(), json!([]));
        fields.insert("document".to_owned(), document);
        fields.insert("revision".to_owned(), json!(item.revision));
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
        if payload.get("ok").and_then(Value::as_bool) != Some(true) {
            return payload;
        }
        fit(payload, self.policy.max_output_chars)
    }

    // ------------------------------------------------------------------
    // info_search helpers
    // ------------------------------------------------------------------

    fn compact_hit(&self, hit: &Value) -> Value {
        let snippet_text = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let snippet_chars = snippet_text.chars().count();
        let snippet = if snippet_chars > MAX_SNIPPET_CHARS {
            let truncated: String = snippet_text.chars().take(MAX_SNIPPET_CHARS).collect();
            format!("{truncated}…")
        } else {
            snippet_text.to_owned()
        };
        let mut entry = Map::new();
        for key in [
            "item_id",
            "document_id",
            "chunk_id",
            "title",
            "primary_type",
            "category",
            "score",
            "source_locator",
            "fts_rank",
            "vector_rank",
            "vector_similarity",
        ] {
            entry.insert(key.to_owned(), hit.get(key).cloned().unwrap_or(Value::Null));
        }
        entry.insert(
            "tags".to_owned(),
            hit.get("tags").cloned().unwrap_or(json!([])),
        );
        entry.insert("snippet".to_owned(), Value::String(snippet));
        if snippet_chars > MAX_SNIPPET_CHARS {
            entry.insert("snippet_truncated".to_owned(), Value::Bool(true));
        }
        let mut sources: Vec<Value> = Vec::new();
        let lacks_locator = hit
            .get("source_locator")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if lacks_locator {
            if let Some(item_id) = hit.get("item_id").and_then(Value::as_str) {
                if let Ok(Some(item)) = self.core.get_item(item_id) {
                    if let Some(list) = item_sources(&item).as_array() {
                        sources.extend(list.iter().cloned());
                    }
                    entry.insert(
                        "source_locator".to_owned(),
                        item.source
                            .location
                            .clone()
                            .map_or(Value::Null, Value::String),
                    );
                }
            }
        }
        entry.insert("sources".to_owned(), Value::Array(sources));
        Value::Object(entry)
    }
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
