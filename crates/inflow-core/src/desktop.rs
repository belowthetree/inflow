//! M7 desktop command wire layer.
//!
//! The Tauri shell keeps its pre-M7 command names and argument shapes. Every
//! data command calls one of the typed facades below on `spawn_blocking` and
//! returns an [`crate::dto`] value; those Rust definitions are the ts-rs source
//! for `desktop/src/bridge/generated`, so the desktop crate never maps
//! snake_case JSON itself.
//!
//! The facades are deliberately thin compositions of the existing use cases:
//! jobs use the durable queue, Agent/model/parsing/history calls delegate to the
//! M5/M4/Python-shaped typed wire facades and map that wire into the camelCase
//! DTO without a second JSON decode. No new business rule and no write outside
//! the existing use cases is added here.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use inflow_agent::DEFAULT_AGENT_LIMIT;
use inflow_domain::enums::JobStatus;
use inflow_domain::ids::{ItemId, JobId, MemoryEntryId};
use inflow_domain::models::JsonMap;
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::queue::JobQueue;
use inflow_memory::{encode_ref, MemoryRef, ENTRY_ALGORITHM_VERSION};
use inflow_parsing::{
    build_parsing_status, load_settings, merge_settings, save_settings, ParsingEngineStatusPayload,
    ParsingSettings as DomainParsingSettings,
};
use inflow_pipeline::store as pipeline_store;
use inflow_pipeline::ItemRelation;
use inflow_storage::paths::{read_bootstrap_data_dir, update_bootstrap_data_dir, DataDirSource};
use inflow_storage::search_history::{
    self, RecordInstantClickParams, SearchHistoryFilters as StorageHistoryFilters,
    SearchHistoryKind as StorageHistoryKind, SearchHistoryRecord, DEFAULT_SEARCH_HISTORY_LIMIT,
};
use inflow_storage::{repositories, vault};

use crate::asset_preview::{
    best_asset_preview_for_item, model_summary_from_snapshot, snapshot_preview_from_row,
};
use crate::core::IwCore;
use crate::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentStartInput, BackgroundJob, CaptureSecretInput,
    CaptureSecretResult, ClearJobsResult, ClearSearchHistoryInput, ClearSearchHistoryResult,
    DeleteJobResult, DeleteSearchHistoryResult, EntitySearchHit, EntitySearchInput,
    EntitySearchResult, HybridSearchHit, HybridSearchInput, HybridSearchResult,
    ItemRelationSummary, JobCounts, LibraryItem, MemoryClearBehaviorHistoryInput,
    MemoryClearBehaviorHistoryResult, MemoryConfirmationInput, MemoryConfirmationResult,
    MemoryEntryDetail, MemoryEntryPage, MemoryEntrySummary, MemoryFeedbackInput,
    MemorySettingsInput, MemorySettingsView, ModelList, ModelListInput, ModelProbe,
    ModelProbeInput, ModelProviderInput, ModelProviderKeyInput, ModelProvidersPatch, ModelSettings,
    ParsingEngineStatus, ParsingSettings, ParsingStatus, PinSearchHistoryInput,
    RecordSearchHistoryInput, RevealSecretResult, SearchHistoryEntry, SearchHistoryFilters,
    SearchHistoryKind, SearchHistoryPage, StorageSettings, StorageSource, TestWebToolsInput,
    TestWebToolsResult, UpdateItemInput, UpdateSecretInput, UpdateWebToolsSettingsInput,
    WebToolsSettings,
};
use crate::SearchMode;

impl IwCore {
    /// The desktop task-center page: newest jobs with optional status filter.
    ///
    /// `limit` is validated by the queue (1–500); the desktop command clamps it
    /// to its historical 1–200 page before calling this facade.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_jobs`].
    pub fn desktop_list_jobs(
        &self,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<BackgroundJob>> {
        let page = self.list_jobs(status, None, limit, 0)?;
        let jobs = page
            .get("jobs")
            .and_then(Value::as_array)
            .ok_or_else(|| IwError::internal("job list payload does not contain jobs"))?;
        jobs.iter().map(background_job_from_payload).collect()
    }

    /// Exact per-status counts for the desktop header badge.
    ///
    /// # Errors
    ///
    /// Storage failures from the six-state aggregate query.
    pub fn desktop_job_counts(&self) -> Result<JobCounts> {
        let counts = JobQueue::new(self.db_handle()).count_by_status()?;
        Ok(JobCounts {
            queued: counts.queued,
            running: counts.running,
            retry_wait: counts.retry_wait,
            succeeded: counts.succeeded,
            failed: counts.failed,
            cancelled: counts.cancelled,
        })
    }

    /// Cancel one durable job and return the updated task-center row.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::cancel_job`].
    pub fn desktop_cancel_job(&self, job_id: &str) -> Result<BackgroundJob> {
        background_job_from_payload(&self.cancel_job(job_id)?)
    }

    /// Retry one durable job and return the updated task-center row.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::retry_job`].
    pub fn desktop_retry_job(&self, job_id: &str) -> Result<BackgroundJob> {
        background_job_from_payload(&self.retry_job(job_id)?)
    }

    /// Delete one durable job row regardless of status, cascading pipeline runs/logs.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id and `job_not_found` when the row is absent.
    pub fn desktop_delete_job(&self, job_id: &str) -> Result<DeleteJobResult> {
        let job_id = JobId::parse(job_id, "job_id")?;
        JobQueue::new(self.db_handle()).delete(job_id)?;
        Ok(DeleteJobResult {
            job_id: job_id.to_string(),
        })
    }

    /// Delete every job row across all statuses, leaving items and memory untouched.
    ///
    /// # Errors
    ///
    /// `storage_error` when the jobs table cannot be cleared.
    pub fn desktop_clear_jobs(&self) -> Result<ClearJobsResult> {
        let cleared_count = JobQueue::new(self.db_handle()).clear_all()?;
        Ok(ClearJobsResult { cleared_count })
    }

    /// One non-streaming Agent question (`auto`, limit 8).
    ///
    /// `input.confirmed_tools` is the per-call write grant. Absent or empty
    /// means read-only (the historical behaviour); every name must be one of
    /// [`DESKTOP_WRITE_TOOLS`], duplicates are collapsed and more than four
    /// entries is a `validation_error(field=confirmed_tools)`.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_ask`], plus `validation_error` for an
    /// unknown or oversized `confirmed_tools` list.
    pub fn desktop_agent_ask(&self, input: &AgentAskInput) -> Result<AgentAskResult> {
        self.note_interactive_activity();
        let confirmed_tools = confirmed_write_tools(input.confirmed_tools.as_deref())?;
        let wire = self.agent_ask_wire(
            &input.question,
            input.session_id.as_deref(),
            crate::AgentMode::Auto,
            DEFAULT_AGENT_LIMIT,
            &confirmed_tools,
        )?;
        Ok(AgentAskResult::from(wire))
    }

    /// Start one streaming Agent run and return the immediate receipt.
    ///
    /// `input.confirmed_tools` is the per-run write grant, validated with the
    /// same whitelist as [`IwCore::desktop_agent_ask`]: confirming one of the
    /// write tools builds the write-capable service for the run, an absent or
    /// empty list keeps it read-only (the historical behaviour).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_start`], plus `validation_error` for a
    /// supplied unknown `mode` or an unknown/oversized `confirmed_tools` list.
    pub fn desktop_agent_start(&self, input: &AgentStartInput) -> Result<AgentRunStarted> {
        self.note_interactive_activity();
        let mode = match input.mode.as_deref() {
            Some(raw) => crate::AgentMode::parse(raw)?,
            None => crate::AgentMode::Auto,
        };
        let limit = input.limit.unwrap_or(DEFAULT_AGENT_LIMIT);
        let confirmed_tools = confirmed_write_tools(input.confirmed_tools.as_deref())?;
        let wire = self.agent_start_desktop_wire(
            &input.question,
            input.session_id.as_deref(),
            mode,
            limit,
            &confirmed_tools,
            input.search_context.as_ref(),
        )?;
        Ok(AgentRunStarted::from(wire))
    }

    /// Read the incremental events after `cursor` and the terminal result.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_events`].
    pub fn desktop_agent_events(&self, run_id: &str, cursor: u64) -> Result<AgentRunPage> {
        Ok(AgentRunPage::from(self.agent_events_wire(run_id, cursor)?))
    }

    /// Ask a streaming run to stop.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_cancel`].
    pub fn desktop_agent_cancel(&self, run_id: &str) -> Result<AgentCancelResult> {
        Ok(AgentCancelResult::from(self.agent_cancel_wire(run_id)?))
    }

    /// One page of persisted Agent sessions, newest first.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_agent_sessions`].
    pub fn desktop_list_agent_sessions(&self, limit: u32, offset: u32) -> Result<AgentSessionList> {
        Ok(AgentSessionList::from(
            self.list_agent_sessions_wire(limit, offset)?,
        ))
    }

    /// One persisted Agent session with its messages in sequence order.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::get_agent_session`].
    pub fn desktop_get_agent_session(&self, session_id: &str) -> Result<AgentSessionDetail> {
        Ok(AgentSessionDetail::from(
            self.get_agent_session_wire(session_id)?,
        ))
    }

    /// Safe multi-provider model settings (never a credential).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::model_settings`].
    pub fn desktop_model_settings(&self) -> Result<ModelSettings> {
        Ok(ModelSettings::from(self.model_settings_wire()?))
    }

    /// Replace the provider list/active provider and return the new settings.
    ///
    /// The typed patch is converted into the snake_case request the existing
    /// use case already validates; the key is never part of this DTO.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::save_model_providers`].
    pub fn desktop_save_model_providers(
        &self,
        patch: &ModelProvidersPatch,
    ) -> Result<ModelSettings> {
        let providers: Vec<Value> = patch.providers.iter().map(model_provider_value).collect();
        let request = json!({
            "providers": providers,
            "active_provider": patch.active_provider,
        });
        Ok(ModelSettings::from(
            self.save_model_providers_wire(&request)?,
        ))
    }

    /// Write or clear one provider's write-only credential and return settings.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::update_model_provider_key`].
    pub fn desktop_update_model_provider_key(
        &self,
        input: &ModelProviderKeyInput,
    ) -> Result<ModelSettings> {
        let request = model_key_patch_value(input);
        Ok(ModelSettings::from(
            self.update_model_provider_key_wire(&request)?,
        ))
    }

    /// Discover a provider's models from the settings draft (read-only).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_models`].
    pub fn desktop_list_models(&self, input: &ModelListInput) -> Result<ModelList> {
        let options = model_list_options(input);
        Ok(ModelList::from(self.list_models_wire(Some(&options))?))
    }

    /// Send one tiny chat request with the settings draft (read-only).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::test_model`].
    pub fn desktop_test_model(&self, input: &ModelProbeInput) -> Result<ModelProbe> {
        let options = model_probe_options(input);
        Ok(ModelProbe::from(self.test_model_wire(Some(&options))?))
    }

    /// The running data directory plus a pending locator change.
    ///
    /// The running directory never moves: `configured_data_dir` is re-read from
    /// `bootstrap.json` on every call, exactly like the legacy facade, and
    /// `restart_required` reports a pending move.
    ///
    /// # Errors
    ///
    /// `data_directory_error` when the locator cannot be read.
    pub fn desktop_storage_settings(&self) -> Result<StorageSettings> {
        let resolution = self.storage_resolution();
        let data_dir = self.data_dir();
        let default_data_dir = resolution.default_data_dir();
        let configured = read_bootstrap_data_dir(default_data_dir)?
            .unwrap_or_else(|| default_data_dir.to_path_buf());
        let can_update = resolution.can_update();
        Ok(StorageSettings {
            data_dir: path_text(data_dir),
            default_data_dir: path_text(default_data_dir),
            configured_data_dir: path_text(&configured),
            source: storage_source(resolution.source()),
            can_update,
            restart_required: can_update && configured != data_dir,
        })
    }

    /// Write only the bootstrap locator; the running core stays put.
    ///
    /// # Errors
    ///
    /// `storage_update_forbidden` when the startup source outranks the locator
    /// (explicit input or environment), `validation_error` for an invalid path,
    /// plus locator filesystem errors.
    pub fn desktop_update_storage_settings(&self, data_dir: &str) -> Result<StorageSettings> {
        if !self.storage_resolution().can_update() {
            return Err(IwError::new(
                ErrorCode::StorageUpdateForbidden,
                "data directory is overridden by the startup source",
            )
            .with_detail("source", self.storage_resolution().source().as_str()));
        }
        if data_dir.trim().is_empty() {
            return Err(IwError::validation(
                "data_dir",
                "data_dir must not be empty",
            ));
        }
        update_bootstrap_data_dir(Path::new(data_dir))?;
        self.desktop_storage_settings()
    }

    /// Persisted OCR/ASR settings (no engine probing, no command execution).
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row cannot be read at all.
    pub fn desktop_parsing_settings(&self) -> Result<ParsingSettings> {
        let settings = load_settings(self.db())?;
        Ok(parsing_settings_dto(&settings))
    }

    /// Persist the full nine-field OCR/ASR settings and return the new values.
    ///
    /// Engine modes are validated by `inflow-parsing` (the retired Python ASR modes
    /// are rejected with `validation_error`); a failed validation writes
    /// nothing. The desktop pool reloads settings per job, so the change applies
    /// to the next job without restarting the app.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid field, plus storage failures.
    pub fn desktop_update_parsing_settings(
        &self,
        settings: &ParsingSettings,
    ) -> Result<ParsingSettings> {
        let current = load_settings(self.db())?;
        let patch = parsing_settings_patch(settings);
        let merged = merge_settings(&current, &patch)?;
        save_settings(self.db(), &merged)?;
        Ok(parsing_settings_dto(&merged))
    }

    /// Persisted settings plus OCR/ASR availability for the settings page.
    ///
    /// # Errors
    ///
    /// Settings/read errors and engine construction failures from
    /// [`build_parsing_status`].
    pub fn desktop_parsing_status(&self) -> Result<ParsingStatus> {
        let settings = load_settings(self.db())?;
        let payload = build_parsing_status(&settings)?;
        Ok(ParsingStatus {
            settings: parsing_settings_dto(&payload.settings),
            ocr: parsing_engine_status_dto(payload.ocr),
            asr: parsing_engine_status_dto(payload.asr),
            model3d: parsing_engine_status_dto(payload.model3d),
        })
    }

    /// Persisted DeepSeek Web Tools (`fetch`) settings without echoing the API key.
    pub fn desktop_web_tools_settings(&self) -> Result<WebToolsSettings> {
        crate::webpage::load_web_tools_settings(self.db(), self.secrets())
    }

    /// Update DeepSeek Web Tools (`fetch`) settings and/or its encrypted API key.
    pub fn desktop_update_web_tools_settings(
        &self,
        input: &UpdateWebToolsSettingsInput,
    ) -> Result<WebToolsSettings> {
        crate::webpage::update_web_tools_settings(
            self.db(),
            self.secrets(),
            input,
            self.webpage_transport().allows_private_ips(),
        )
    }

    /// Test DeepSeek `POST /v1/tools/fetch` connectivity with draft or stored credentials.
    pub fn desktop_test_web_tools(&self, input: &TestWebToolsInput) -> Result<TestWebToolsResult> {
        crate::webpage::test_web_tools_connection(
            self.db(),
            self.secrets(),
            self.webpage_transport(),
            input,
        )
    }

    /// Read the library-scoped AI/LLM output language preference from `app_metadata`.
    pub fn desktop_language_settings(&self) -> Result<crate::AiOutputLanguage> {
        crate::locale::load_ai_output_language(self.db())
    }

    /// Persist an optional `ai_output_language` update and coordinate with a
    /// shell persistence callback, rolling back `app_metadata` if the callback fails.
    pub fn desktop_apply_language_settings<F>(
        &self,
        ai_output_language: Option<crate::AiOutputLanguage>,
        persist_shell: F,
    ) -> Result<crate::AiOutputLanguage>
    where
        F: FnOnce() -> Result<()>,
    {
        crate::locale::apply_language_settings(self.db(), ai_output_language, persist_shell)
    }

    /// One hybrid (full-text + vector) retrieval page in the desktop shapes.
    ///
    /// `limit` defaults to 20 and is validated here (1–100,
    /// `validation_error(field=limit)`) because the retrieval layer only rejects
    /// zero; `mode` defaults to `hybrid` and keeps `SearchMode::parse`'s own
    /// error for an unknown value. The filters go through
    /// [`SearchFilters::builder`], so a malformed RFC 3339 stamp is a
    /// `validation_error` named after the offending key and an inverted window
    /// keeps the builder's `updated_before` error.
    ///
    /// The retrieval itself is [`IwCore::search_hybrid`], so the behaviour event
    /// is recorded exactly as for the CLI/MCP/agent paths; the payload is then
    /// projected field by field (no re-implementation of fusion or ordering).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::search_hybrid`] plus the `limit` and filter
    /// validation above.
    pub fn desktop_search_hybrid(&self, input: &HybridSearchInput) -> Result<HybridSearchResult> {
        let limit = input.limit.unwrap_or(DEFAULT_HYBRID_LIMIT);
        validate_page_limit(limit, MAX_HYBRID_LIMIT)?;
        let mode = match input.mode.as_deref() {
            Some(raw) => SearchMode::parse(raw)?,
            None => SearchMode::Hybrid,
        };
        let filters = hybrid_filters(input)?;
        let payload = self.search_hybrid(&input.query, limit, mode, &filters)?;
        let mut result = hybrid_result_dto(&input.query, mode, &payload);
        self.enrich_hybrid_hits(&mut result.hits);
        Ok(result)
    }

    /// Enrich hybrid hits in one batched read snapshot with `format`, `sourceKind`,
    /// `sourceUrl`, `hasSecret` (never plaintext) and `assetPreview`.
    fn enrich_hybrid_hits(&self, hits: &mut [HybridSearchHit]) {
        if hits.is_empty() {
            return;
        }
        let mut ids = Vec::with_capacity(hits.len());
        let mut seen = BTreeSet::new();
        for hit in hits.iter() {
            if let Ok(id) = ItemId::parse(&hit.item_id, "item_id") {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
        if ids.is_empty() {
            return;
        }
        let Ok((
            items,
            sources_map,
            assets_map,
            secret_ids,
            folder_snaps,
            item_snaps,
            mut linked_webpages_map,
        )) = self.db_handle().snapshot(|conn| {
            let items = repositories::items_by_ids(conn, &ids, false)?;
            let active_ids: Vec<ItemId> = items.iter().map(|item| item.id()).collect();
            let sources_map = repositories::sources_for_items(conn, &active_ids)?;
            let assets_map = repositories::assets_for_items(conn, &active_ids)?;
            let secret_ids = vault::items_with_secret(conn, &active_ids)?;
            let folder_ids: Vec<ItemId> = items
                .iter()
                .filter(|item| item.primary_type() == inflow_domain::enums::ItemType::Folder)
                .map(|item| item.id())
                .collect();
            let folder_snaps =
                inflow_storage::folders::latest_snapshots_for_items(conn, &folder_ids)?;
            let item_snaps =
                inflow_storage::snapshots::latest_primary_snapshots_for_items(conn, &active_ids)?;
            let non_secret_ids: Vec<ItemId> = items
                .iter()
                .filter(|item| {
                    item.security_level() != inflow_domain::enums::SecurityLevel::Secret
                        && !secret_ids.contains(&item.id())
                })
                .map(|item| item.id())
                .collect();
            let linked_webpages_map =
                crate::webpage::hydrate_linked_webpages_map(conn, &non_secret_ids)?;
            Ok((
                items,
                sources_map,
                assets_map,
                secret_ids,
                folder_snaps,
                item_snaps,
                linked_webpages_map,
            ))
        })
        else {
            return;
        };
        let item_map: HashMap<String, inflow_domain::models::Item> = items
            .into_iter()
            .map(|item| (item.id().to_string(), item))
            .collect();
        for hit in hits.iter_mut() {
            if let Some(item) = item_map.get(&hit.item_id) {
                let id = item.id();
                hit.format = item.format();
                hit.summary = item.summary().map(str::to_owned);
                hit.has_secret = secret_ids.contains(&id);
                if let Some(source) = sources_map.get(&id).and_then(|list| list.first()) {
                    hit.source_kind = Some(source.kind());
                    if source.kind() == inflow_domain::enums::SourceKind::Url {
                        hit.source_url = Some(source.uri().to_owned());
                    } else if source.kind() == inflow_domain::enums::SourceKind::Folder {
                        hit.source_location = Some(source.uri().to_owned());
                    }
                }
                if let Some(assets) = assets_map.get(&id) {
                    hit.asset_preview = best_asset_preview_for_item(item.primary_type(), assets);
                }
                if let Some(snap) = item_snaps.get(&id) {
                    hit.snapshot_preview = Some(snapshot_preview_from_row(snap));
                    hit.model_summary = model_summary_from_snapshot(snap);
                }
                if let Some(snap) = folder_snaps.get(&id) {
                    hit.folder_summary = Some(crate::folder::folder_card_summary_from_snapshot(
                        snap,
                        item.summary(),
                    ));
                }
                if !hit.has_secret
                    && item.security_level() != inflow_domain::enums::SecurityLevel::Secret
                {
                    hit.linked_webpages = linked_webpages_map
                        .remove(&id)
                        .filter(|list| !list.is_empty());
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Search-First left-drawer search history facades
    // -----------------------------------------------------------------------

    /// List persisted Search-First drawer history entries (pinned first, newest first).
    pub fn desktop_list_search_history(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
        offset: Option<u32>,
    ) -> Result<SearchHistoryPage> {
        let limit = limit.unwrap_or(DEFAULT_SEARCH_HISTORY_LIMIT);
        let offset = offset.unwrap_or(0);
        let page = self
            .db_handle()
            .read(|conn| search_history::list_page(conn, query, limit, offset))?;
        Ok(SearchHistoryPage {
            entries: page
                .entries
                .into_iter()
                .map(search_history_entry_dto)
                .collect(),
            total: page.total,
        })
    }

    /// Record an `instant_click` search history entry (merges duplicates within 10 minutes).
    pub fn desktop_record_search_history(
        &self,
        input: &RecordSearchHistoryInput,
    ) -> Result<SearchHistoryEntry> {
        let mode = input.search_mode.as_deref().unwrap_or("hybrid");
        let filters = input
            .filters
            .as_ref()
            .map(storage_history_filters)
            .unwrap_or_default();
        let record = self.db_handle().write(|tx| {
            search_history::record_instant_click(
                tx,
                &RecordInstantClickParams {
                    query: &input.query,
                    search_mode: mode,
                    filters: &filters,
                    clicked_item_id: input.clicked_item_id.as_deref(),
                    result_count: input.result_count.unwrap_or(0),
                },
                inflow_domain::validate::utc_now(),
            )
        })?;
        Ok(search_history_entry_dto(record))
    }

    /// Pin or unpin one search history entry.
    pub fn desktop_pin_search_history(
        &self,
        input: &PinSearchHistoryInput,
    ) -> Result<SearchHistoryEntry> {
        let record = self
            .db_handle()
            .write(|tx| search_history::set_pinned(tx, &input.id, input.pinned))?;
        Ok(search_history_entry_dto(record))
    }

    /// Delete one search history entry and its exclusively-owned Agent session.
    pub fn desktop_delete_search_history(&self, id: &str) -> Result<DeleteSearchHistoryResult> {
        let deleted_id = self
            .db_handle()
            .write(|tx| search_history::delete_entry(tx, id))?;
        Ok(DeleteSearchHistoryResult { deleted_id })
    }

    /// Clear search history entries (and their orphaned Agent sessions).
    pub fn desktop_clear_search_history(
        &self,
        input: &ClearSearchHistoryInput,
    ) -> Result<ClearSearchHistoryResult> {
        let cleared_count = self
            .db_handle()
            .write(|tx| search_history::clear_entries(tx, input.include_pinned))?;
        Ok(ClearSearchHistoryResult { cleared_count })
    }

    /// Semantic near-neighbour search over pipeline entities.
    ///
    /// `limit` defaults to 10 and is validated here (1–100,
    /// `validation_error(field=limit)`); `kind` (`category`, `tag`, `narrative`)
    /// stays with the core, which also decides `embedding_unavailable` and the
    /// stale-entity policy. The payload is projected without re-scoring.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::semantic_entity_search`] plus the `limit`
    /// validation above.
    pub fn desktop_semantic_entity_search(
        &self,
        input: &EntitySearchInput,
    ) -> Result<EntitySearchResult> {
        let limit = input.limit.unwrap_or(DEFAULT_ENTITY_LIMIT);
        validate_page_limit(limit, MAX_ENTITY_LIMIT)?;
        let payload = self.semantic_entity_search(&input.query, &input.kind, limit)?;
        Ok(entity_search_dto(&input.query, &input.kind, &payload))
    }

    /// Correct the whitelisted metadata of one item and return the new read.
    ///
    /// Only the fields the caller actually supplied become a patch key, so an
    /// absent field is never overwritten with `null`. The write is
    /// [`IwCore::update_item`] with the caller's `expected_revision`
    /// (`revision_conflict` before any write when it is stale), and the returned
    /// item is the [`IwCore::get_item`] read-back, exactly the shape the detail
    /// page already renders.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id/patch or an empty patch,
    /// `revision_conflict` for a stale revision, `item_not_found` for a missing
    /// item, plus storage errors.
    pub fn desktop_update_item(&self, input: &UpdateItemInput) -> Result<LibraryItem> {
        let patch = update_item_patch(input);
        self.update_item(&input.item_id, input.expected_revision, &patch)?;
        self.get_item(&input.item_id)?
            .ok_or_else(|| IwError::internal("the updated item could not be read back"))
    }

    /// Capture one password: a searchable description plus a sealed secret.
    ///
    /// The request is forwarded unchanged to [`IwCore::capture_secret`], which
    /// validates the pair and writes the description item and the vault row in
    /// one transaction. The returned DTO carries only the description item and
    /// its embed job; the plaintext never leaves the vault on this path.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::capture_secret`]: `validation_error` for a
    /// blank/oversized description or secret and for `private` +
    /// `cloud_allowed` (`details.reason = "private_requires_local_only"`),
    /// `secret_not_supported` for the `secret` security level, plus storage and
    /// vault failures.
    pub fn desktop_capture_secret(
        &self,
        input: &CaptureSecretInput,
    ) -> Result<CaptureSecretResult> {
        self.capture_secret(input.clone())
    }

    /// Replace the description and/or the secret of one existing item.
    ///
    /// Only the fields the caller actually supplied are forwarded, so an absent
    /// field keeps its stored value; a description-only request takes the normal
    /// text-update path (new document revision, re-index, pipeline) while a
    /// secret-only request leaves the revision alone. The returned item is the
    /// [`IwCore::get_item`] read-back with the batched `has_secret` flag, exactly
    /// the shape the detail page renders.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id or an empty patch,
    /// `revision_conflict` for a stale `expected_revision` before any write,
    /// `item_not_found` for a missing or soft-deleted item, plus storage and
    /// vault failures.
    pub fn desktop_update_secret(&self, input: &UpdateSecretInput) -> Result<LibraryItem> {
        self.update_secret(
            &input.item_id,
            input.expected_revision,
            input.description.as_deref(),
            input.secret.as_deref(),
        )?;
        self.get_item(&input.item_id)?
            .ok_or_else(|| IwError::internal("the updated item could not be read back"))
    }

    /// Decrypt one stored secret for local display.
    ///
    /// This is a pure local read: [`IwCore::reveal_secret`] neither writes the
    /// database nor records a behaviour event nor calls a model, and no other
    /// command, tool or facade ever returns plaintext. The `Debug`
    /// implementation of [`RevealSecretResult`] redacts the value.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `item_not_found` for a missing or
    /// soft-deleted item, `secret_store_error` with
    /// `details.reason = "no_secret"` when no secret row exists, and the vault's
    /// own `secret_store_error` (`decrypt_failed` / `key_unavailable`).
    pub fn desktop_reveal_secret(&self, item_id: &str) -> Result<RevealSecretResult> {
        Ok(RevealSecretResult {
            secret: self.reveal_secret(item_id)?,
        })
    }

    /// Every relation that has `item_id` on either end, projected for the detail
    /// page.
    ///
    /// One [`inflow_storage::Db::snapshot`] reads both the relations and the
    /// counterpart titles, so a title can never come from a different state than
    /// the edge itself. A missing or soft-deleted counterpart keeps its edge and
    /// reports `other_title = None`; a well-formed but unknown item id is a normal
    /// empty list. The page is ordered `score DESC, other_item_id ASC`.
    ///
    /// The read never writes, never triggers a pipeline and never calls a model:
    /// relations are the pipeline's derived output, not something the detail page
    /// recomputes.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "item_id"`) for a malformed id,
    /// plus storage failures.
    pub fn desktop_relations_for_item(&self, item_id: &str) -> Result<Vec<ItemRelationSummary>> {
        let item_id = ItemId::parse(item_id, "item_id")?;
        let target = item_id.to_string();
        self.db().snapshot(|connection| {
            let relations = pipeline_store::relations_for_item(connection, item_id)?;
            if relations.is_empty() {
                return Ok(Vec::new());
            }
            // Titles are looked up in one batched read; missing and soft-deleted
            // ids are simply absent from the map and stay `None` in the summary.
            let others: Vec<ItemId> = relations
                .iter()
                .filter_map(|relation| other_end(relation, &target))
                .filter_map(|raw| ItemId::parse(raw, "item_id").ok())
                .collect();
            let titles: HashMap<ItemId, String> =
                repositories::items_by_ids(connection, &others, false)?
                    .into_iter()
                    .map(|item| (item.id(), item.title().to_owned()))
                    .collect();
            let mut summaries: Vec<ItemRelationSummary> = relations
                .iter()
                .map(|relation| relation_summary(relation, &target, &titles))
                .collect();
            summaries.sort_by(|left, right| {
                right
                    .score
                    .partial_cmp(&left.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.other_item_id.cmp(&right.other_item_id))
            });
            Ok(summaries)
        })
    }

    /// The non-sensitive memory settings plus the `defaults` marker.
    ///
    /// Only the five fields the settings page edits are projected; retention,
    /// half-life, snapshot policy, the settings hash and the permission epoch
    /// stay in the core. Reading never writes and never records a behaviour
    /// event.
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row or permission epoch cannot be read.
    pub fn desktop_memory_settings(&self) -> Result<MemorySettingsView> {
        memory_settings_view(&self.memory_settings()?)
    }

    /// Atomically merge one partial memory settings update.
    ///
    /// Every absent field keeps its stored value; an update that names no field
    /// at all is a `validation_error(field=settings)` instead of a no-op. The
    /// returned view is the settings read back after the write (the memory layer
    /// re-reads inside the same call, so the revision is the saved one).
    ///
    /// # Errors
    ///
    /// `validation_error(field=settings)` for an empty patch,
    /// `validation_error` for an unknown or invalid value, plus storage errors.
    pub fn desktop_update_memory_settings(
        &self,
        input: &MemorySettingsInput,
    ) -> Result<MemorySettingsView> {
        let patch = memory_settings_patch(input);
        if patch.is_empty() {
            return Err(IwError::validation(
                "settings",
                "at least one memory setting must be supplied",
            ));
        }
        memory_settings_view(&self.update_memory_settings(&Value::Object(patch))?)
    }

    /// Issue one target-bound one-time confirmation token.
    ///
    /// The audience is always `local` and `operation` must be one of the memory
    /// layer's existing confirmation operations; an unknown name is the memory
    /// layer's `validation_error(field=operation)`. The returned token is the
    /// only unhashed token on the desktop wire: it is never logged, never part
    /// of an error detail and the result's `Debug` redacts it.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown operation or a missing target,
    /// `memory_not_found` for an unknown entry/suppression, plus storage errors.
    pub fn desktop_memory_request_confirmation(
        &self,
        input: &MemoryConfirmationInput,
    ) -> Result<MemoryConfirmationResult> {
        let payload = self.memory_request_confirmation(
            &input.operation,
            input.target_id.as_deref(),
            input.expected_revision,
            "local",
        )?;
        Ok(MemoryConfirmationResult {
            token: memory_required_text(&payload, "confirmation_token")?,
            operation: memory_required_text(&payload, "operation")?,
        })
    }

    /// Delete the retained behaviour history after consuming a one-time token.
    ///
    /// One memory transaction: the token is consumed first, every event and
    /// every derived demand is hard-deleted, user-authored entries are kept and
    /// no suppression is written. The token is never echoed into the result,
    /// an error detail or a log line.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty token, `memory_confirmation_required` for
    /// an unknown, expired or already-used token, plus storage errors.
    pub fn desktop_memory_clear_behavior_history(
        &self,
        input: &MemoryClearBehaviorHistoryInput,
    ) -> Result<MemoryClearBehaviorHistoryResult> {
        let payload = self.memory_clear_behavior_history(&input.confirmation_token)?;
        let cleared = payload.get("cleared").unwrap_or(&Value::Null);
        Ok(MemoryClearBehaviorHistoryResult {
            cleared_events: required_count(cleared, "events")?,
            cleared_derived_demands: required_count(cleared, "derived_demands")?,
            kept_entries: required_count(&payload, "kept_entries")?,
            occurred_at: memory_required_text(&payload, "occurred_at")?,
        })
    }

    /// One keyset-paged memory entry list for the local audience.
    ///
    /// `limit` defaults to 20 and is validated against 1–100 before any read;
    /// `cursor` is the opaque cursor a previous page returned. Only the display
    /// fields of [`MemoryEntrySummary`] are projected, so the entry body, its
    /// subject filter, the hashes and every path stay in the core.
    ///
    /// # Errors
    ///
    /// `validation_error(field=limit)` for an out-of-range page size,
    /// `memory_cursor_expired` / `memory_scope_changed` for a stale cursor, plus
    /// storage errors.
    pub fn desktop_memory_find(
        &self,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<MemoryEntryPage> {
        let limit = limit.unwrap_or(MEMORY_FIND_LIMIT);
        validate_page_limit(limit, MEMORY_FIND_LIMIT_MAX)?;
        let mut params = Map::new();
        params.insert("limit".to_owned(), json!(limit));
        params.insert("audience".to_owned(), json!("local"));
        if let Some(cursor) = cursor {
            params.insert("cursor".to_owned(), json!(cursor));
        }
        let payload = self.memory_find(&Value::Object(params))?;
        let entries = payload
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| IwError::internal("memory find payload does not contain entries"))?;
        let entries = entries
            .iter()
            .map(memory_entry_summary)
            .collect::<Result<Vec<_>>>()?;
        Ok(MemoryEntryPage {
            count: required_count(&payload, "count")?,
            limit: required_count(&payload, "limit")?,
            cursor: optional_text(&payload, "cursor"),
            entries,
        })
    }

    /// Read the current (or retained) revision behind one `iwmem1.` reference.
    ///
    /// The response carries the entry summary, one content page starting at
    /// `offset` (default 0) and whether the reference still points at the current
    /// revision. `next_offset` is `null` once the body ends, so a long entry is
    /// read page by page instead of being silently truncated. Reading never
    /// writes.
    ///
    /// # Errors
    ///
    /// `memory_invalid_ref` for a malformed or stale reference,
    /// `memory_source_changed` when the stored revision no longer matches,
    /// `memory_not_found` for a forgotten entry, plus storage errors.
    pub fn desktop_memory_read(
        &self,
        reference: &str,
        offset: Option<u32>,
    ) -> Result<MemoryEntryDetail> {
        let payload =
            self.memory_read(reference, offset.unwrap_or(0), MEMORY_READ_LIMIT, "local")?;
        let entry = payload
            .get("entry")
            .ok_or_else(|| IwError::internal("memory read payload does not contain entry"))?;
        Ok(MemoryEntryDetail {
            entry: memory_entry_summary(entry)?,
            content: memory_required_text(&payload, "content")?,
            current: required_bool(&payload, "current")?,
            next_offset: optional_count(&payload, "next_offset")?,
        })
    }

    /// Apply one trusted `confirm` / `reject` / `pin` / `unpin` action.
    ///
    /// `expected_revision` must be the revision the caller read; a stale value
    /// is reported before any write. The returned summary is the updated entry.
    ///
    /// # Errors
    ///
    /// `memory_revision_conflict` for a stale revision, `memory_not_found` for an
    /// unknown entry, `validation_error` for an unknown action,
    /// `memory_suppressed` after a forget, plus storage errors.
    pub fn desktop_memory_feedback(
        &self,
        input: &MemoryFeedbackInput,
    ) -> Result<MemoryEntrySummary> {
        let payload =
            self.memory_feedback(&input.entry_id, &input.action, input.expected_revision)?;
        memory_entry_summary(&payload)
    }
}

/// Hybrid retrieval page size when the caller omits `limit`.
const DEFAULT_HYBRID_LIMIT: u32 = 20;

/// Largest accepted hybrid retrieval page.
const MAX_HYBRID_LIMIT: u32 = 100;

/// Entity search page size when the caller omits `limit`.
const DEFAULT_ENTITY_LIMIT: u32 = 10;

/// Largest accepted entity search page.
const MAX_ENTITY_LIMIT: u32 = 100;

/// Memory entry page size when the caller omits `limit`.
const MEMORY_FIND_LIMIT: u32 = inflow_memory::contracts::DEFAULT_FIND_LIMIT;

/// Largest accepted memory entry page (the memory layer's own maximum).
const MEMORY_FIND_LIMIT_MAX: u32 = inflow_memory::contracts::MAX_FIND_LIMIT;

/// Content page size of one `memoryRead` call (the memory layer's default).
///
/// The detail DTO exposes a single page, so the facade asks for the layer's
/// default read page instead of inventing a second offset protocol.
const MEMORY_READ_LIMIT: u32 = inflow_memory::contracts::DEFAULT_READ_LIMIT;

/// Tool names that may grant write mode for one desktop agent call.
///
/// This is exactly the agent library's write-tool set; a read-only tool name is
/// never a valid confirmation and a list longer than this set is rejected.
const DESKTOP_WRITE_TOOLS: [&str; 4] = [
    "info_capture",
    "info_update",
    "memory_upsert",
    "memory_feedback",
];

/// Validate the optional per-call write grant of an agent request.
///
/// An absent or empty list keeps the run read-only (the historical behaviour).
/// Names are trimmed so `" info_capture "` confirms the tool; a name outside
/// [`DESKTOP_WRITE_TOOLS`], or a raw list longer than the whitelist, is the same
/// `validation_error(field=confirmed_tools)`.
fn confirmed_write_tools(raw: Option<&[String]>) -> Result<BTreeSet<String>> {
    let Some(names) = raw else {
        return Ok(BTreeSet::new());
    };
    if names.len() > DESKTOP_WRITE_TOOLS.len() {
        return Err(IwError::validation(
            "confirmed_tools",
            format!(
                "at most {} agent write tools may be confirmed",
                DESKTOP_WRITE_TOOLS.len()
            ),
        ));
    }
    let mut tools = BTreeSet::new();
    for name in names {
        let cleaned = name.trim();
        if !DESKTOP_WRITE_TOOLS.contains(&cleaned) {
            return Err(IwError::validation(
                "confirmed_tools",
                "a confirmed tool must be one of the agent write tools",
            ));
        }
        tools.insert(cleaned.to_owned());
    }
    Ok(tools)
}

/// The snake_case memory settings patch; only the fields the caller supplied.
fn memory_settings_patch(input: &MemorySettingsInput) -> JsonMap {
    let mut patch = Map::new();
    if let Some(value) = input.demand_collection_enabled {
        patch.insert("demand_collection_enabled".to_owned(), json!(value));
    }
    if let Some(value) = input.store_query_text {
        patch.insert("store_query_text".to_owned(), json!(value));
    }
    if let Some(value) = input.session_preference_candidates {
        patch.insert("session_preference_candidates".to_owned(), json!(value));
    }
    patch
}

/// Project the memory settings payload into the five editable fields.
fn memory_settings_view(payload: &Value) -> Result<MemorySettingsView> {
    Ok(MemorySettingsView {
        demand_collection_enabled: required_bool(payload, "demand_collection_enabled")?,
        store_query_text: required_bool(payload, "store_query_text")?,
        session_preference_candidates: required_bool(payload, "session_preference_candidates")?,
        settings_revision: required_count(payload, "settings_revision")?,
        defaults: required_bool(payload, "defaults")?,
    })
}

/// Project one memory entry payload into the display summary.
///
/// The body, subject filter, content/algorithm hashes and every path are
/// deliberately not copied: the entry list must stay a display projection.
fn memory_entry_summary(payload: &Value) -> Result<MemoryEntrySummary> {
    Ok(MemoryEntrySummary {
        entry_id: memory_required_text(payload, "entry_id")?,
        kind: memory_required_text(payload, "kind")?,
        status: memory_required_text(payload, "status")?,
        origin: memory_required_text(payload, "origin")?,
        is_derived: required_bool(payload, "is_derived")?,
        pinned: required_bool(payload, "pinned")?,
        user_confirmed: confirmation_is_current(payload),
        intent: optional_text(payload, "intent"),
        evidence_state: memory_required_text(payload, "evidence_state")?,
        revision: required_count(payload, "revision")?,
        updated_at: memory_required_text(payload, "updated_at")?,
        entry_ref: memory_entry_ref(payload)?,
    })
}

/// Whether a stored user confirmation still binds the current entry state.
///
/// The wire payload never exposes `confirmed_content_hash`, so the check covers
/// the two identity fields it does expose (revision and evidence epoch): a
/// confirmation that no longer matches either reads as not confirmed.
fn confirmation_is_current(payload: &Value) -> bool {
    let present = payload
        .get("user_confirmed_at")
        .is_some_and(|value| !value.is_null());
    let revision_bound = payload.get("confirmed_revision").and_then(Value::as_u64)
        == payload.get("revision").and_then(Value::as_u64);
    let epoch_bound = payload
        .get("confirmed_evidence_epoch")
        .and_then(Value::as_i64)
        == payload.get("evidence_epoch").and_then(Value::as_i64);
    present && revision_bound && epoch_bound
}

/// The revision-bound `iwmem1.` reference of one entry payload.
///
/// `memory_find` and `memory_read` already carry the exact reference of the
/// revision they returned. `memory_feedback` does not, so it is rebuilt from the
/// same public fields the memory layer encodes (id, revision, content hash and
/// algorithm version); nothing is invented when a field is missing.
fn memory_entry_ref(payload: &Value) -> Result<String> {
    if let Some(existing) = payload.get("ref").and_then(Value::as_str) {
        return Ok(existing.to_owned());
    }
    let entry_id = MemoryEntryId::parse(&memory_required_text(payload, "entry_id")?, "entry_id")?;
    let revision = required_count(payload, "revision")?;
    let content_hash = memory_required_text(payload, "content_hash")?;
    let algorithm_version = optional_text(payload, "algorithm_version")
        .unwrap_or_else(|| ENTRY_ALGORITHM_VERSION.to_owned());
    encode_ref(&MemoryRef {
        entry_id,
        revision,
        content_hash,
        algorithm_version,
    })
}

/// Reject one out-of-range page size with the stable `limit` field detail.
fn validate_page_limit(limit: u32, max: u32) -> Result<()> {
    if !(1..=max).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {max}"),
        ));
    }
    Ok(())
}

/// Parse one RFC 3339 instant; the error names the request key, never the value.
fn rfc3339_instant(raw: &str, field: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|instant| instant.with_timezone(&Utc))
        .map_err(|_| IwError::validation(field, format!("{field} must be an RFC 3339 timestamp")))
}

/// Build the retrieval filters from the request; absent fields stay unset.
fn hybrid_filters(input: &HybridSearchInput) -> Result<SearchFilters> {
    let mut builder = SearchFilters::builder();
    if let Some(category) = input.category.as_deref() {
        builder = builder.category(Some(category))?;
    }
    if let Some(tags) = input.tags.as_deref() {
        builder = builder.tags(tags)?;
    }
    if let Some(raw) = input.updated_after.as_deref() {
        builder = builder.updated_after(rfc3339_instant(raw, "updated_after")?);
    }
    if let Some(raw) = input.updated_before.as_deref() {
        builder = builder.updated_before(rfc3339_instant(raw, "updated_before")?);
    }
    builder.build()
}

/// Project the core's `HybridSearchResult.to_dict()` payload into the DTO.
///
/// Missing keys fall back to the request/empty values instead of panicking: the
/// facade is a projection, not a second retrieval implementation.
fn hybrid_result_dto(requested: &str, mode: SearchMode, payload: &Value) -> HybridSearchResult {
    let hits: Vec<HybridSearchHit> = payload
        .get("hits")
        .and_then(Value::as_array)
        .map(|hits| hits.iter().map(hybrid_hit_dto).collect())
        .unwrap_or_default();
    let count = payload
        .get("count")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or_else(|| u32::try_from(hits.len()).unwrap_or(u32::MAX));
    HybridSearchResult {
        query: optional_text(payload, "query").unwrap_or_else(|| requested.to_owned()),
        mode: optional_text(payload, "mode").unwrap_or_else(|| mode.as_str().to_owned()),
        count,
        degraded: payload
            .get("degraded")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        degraded_reason: optional_text(payload, "degraded_reason"),
        hits,
    }
}

/// Project one fused hit; the union type and policy stay their wire strings.
fn hybrid_hit_dto(hit: &Value) -> HybridSearchHit {
    HybridSearchHit {
        item_id: optional_text(hit, "item_id").unwrap_or_default(),
        document_id: optional_text(hit, "document_id").unwrap_or_default(),
        chunk_id: optional_text(hit, "chunk_id").unwrap_or_default(),
        title: optional_text(hit, "title").unwrap_or_default(),
        primary_type: optional_text(hit, "primary_type").unwrap_or_default(),
        category: optional_text(hit, "category"),
        tags: string_list(hit, "tags"),
        snippet: optional_text(hit, "snippet").unwrap_or_default(),
        summary: None,
        score: numeric(hit, "score").unwrap_or(0.0),
        updated_at: optional_text(hit, "updated_at").unwrap_or_default(),
        source_locator: optional_text(hit, "source_locator"),
        cloud_policy: optional_text(hit, "cloud_policy").unwrap_or_default(),
        security_level: optional_text(hit, "security_level").unwrap_or_default(),
        format: None,
        source_kind: None,
        source_url: None,
        has_secret: false,
        fts_rank: hit
            .get("fts_rank")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        vector_rank: hit
            .get("vector_rank")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        vector_similarity: numeric(hit, "vector_similarity"),
        asset_preview: None,
        snapshot_preview: None,
        model_summary: None,
        folder_summary: None,
        source_location: None,
        linked_webpages: None,
    }
}

fn storage_history_filters(filters: &SearchHistoryFilters) -> StorageHistoryFilters {
    StorageHistoryFilters {
        category: filters.category.clone(),
        tags: filters.tags.clone(),
        format: filters.format.clone(),
        updated_after: filters.updated_after.clone(),
        updated_before: filters.updated_before.clone(),
    }
}

fn search_history_entry_dto(record: SearchHistoryRecord) -> SearchHistoryEntry {
    SearchHistoryEntry {
        id: record.id,
        query: record.query,
        kind: match record.kind {
            StorageHistoryKind::Agent => SearchHistoryKind::Agent,
            StorageHistoryKind::InstantClick => SearchHistoryKind::InstantClick,
        },
        search_mode: record.search_mode,
        filters: SearchHistoryFilters {
            category: record.filters.category,
            tags: record.filters.tags,
            format: record.filters.format,
            updated_after: record.filters.updated_after,
            updated_before: record.filters.updated_before,
        },
        session_id: record.session_id,
        clicked_item_id: record.clicked_item_id,
        result_count: record.result_count,
        pinned: record.pinned,
        created_at: inflow_agent::format_timestamp(record.created_at),
        updated_at: inflow_agent::format_timestamp(record.updated_at),
    }
}

/// Project the core's entity-search payload into the DTO.
fn entity_search_dto(
    requested_query: &str,
    requested_kind: &str,
    payload: &Value,
) -> EntitySearchResult {
    let hits: Vec<EntitySearchHit> = payload
        .get("hits")
        .and_then(Value::as_array)
        .map(|hits| hits.iter().map(entity_hit_dto).collect())
        .unwrap_or_default();
    EntitySearchResult {
        query: optional_text(payload, "query").unwrap_or_else(|| requested_query.to_owned()),
        kind: optional_text(payload, "kind").unwrap_or_else(|| requested_kind.to_owned()),
        provider_id: optional_text(payload, "provider_id").unwrap_or_default(),
        model: optional_text(payload, "model").unwrap_or_default(),
        dimensions: payload
            .get("dimensions")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0),
        total: payload.get("total").and_then(Value::as_u64).unwrap_or(0),
        hits,
    }
}

/// Project one entity hit; `title`/`summary` are absent for categories and tags.
fn entity_hit_dto(hit: &Value) -> EntitySearchHit {
    EntitySearchHit {
        kind: optional_text(hit, "kind").unwrap_or_default(),
        key: optional_text(hit, "key").unwrap_or_default(),
        score: numeric(hit, "score").unwrap_or(0.0),
        title: optional_text(hit, "title"),
        summary: optional_text(hit, "summary"),
        item_count: hit.get("item_count").and_then(Value::as_u64).unwrap_or(0),
    }
}

/// The snake_case metadata patch of an item correction; present fields only.
///
/// A field the caller omitted is not inserted at all, so the storage update keeps
/// the stored value instead of clearing it.
fn update_item_patch(input: &UpdateItemInput) -> JsonMap {
    let mut patch = Map::new();
    for (key, value) in [
        ("title", &input.title),
        ("summary", &input.summary),
        ("category", &input.category),
        ("cloud_policy", &input.cloud_policy),
    ] {
        if let Some(value) = value {
            patch.insert(key.to_owned(), Value::String(value.clone()));
        }
    }
    if let Some(tags) = &input.tags {
        patch.insert(
            "tags".to_owned(),
            Value::Array(tags.iter().cloned().map(Value::String).collect()),
        );
    }
    patch
}

/// The opposite endpoint of `relation` relative to `item_id`.
///
/// Stored relations name both endpoints, so at most one side matches. A row that
/// does not mention the requested item (impossible for the scoped read) yields
/// `None` and can never contribute a bogus "other" item.
fn other_end<'a>(relation: &'a ItemRelation, item_id: &str) -> Option<&'a str> {
    let (from, to) = (relation.from_item_id.as_str(), relation.to_item_id.as_str());
    if from == item_id {
        Some(to)
    } else if to == item_id {
        Some(from)
    } else {
        None
    }
}

/// Project one stored relation into the detail-page wire DTO.
///
/// Only stored values are copied: the shared fields come from the relation's own
/// `evidence` object, so a relation built without the semantic channel reports
/// `semantic_similarity = null` instead of an invented score. A counterpart that
/// is missing from `titles` (deleted or gone) keeps the edge with `other_title =
/// null`.
fn relation_summary(
    relation: &ItemRelation,
    item_id: &str,
    titles: &HashMap<ItemId, String>,
) -> ItemRelationSummary {
    let other = other_end(relation, item_id);
    ItemRelationSummary {
        relation_id: relation.id.clone(),
        other_item_id: other.unwrap_or_default().to_owned(),
        other_title: other
            .and_then(|raw| ItemId::parse(raw, "item_id").ok())
            .and_then(|id| titles.get(&id).cloned()),
        kind: relation.kind.clone(),
        score: relation.score,
        shared_category: relation
            .evidence
            .get("shared_category")
            .and_then(Value::as_str)
            .map(str::to_owned),
        shared_tags: relation
            .evidence
            .get("shared_tags")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        semantic_similarity: relation
            .evidence
            .get("semantic_similarity")
            .and_then(Value::as_f64),
    }
}

fn string_list(payload: &Value, key: &str) -> Vec<String> {
    payload
        .get(key)
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn numeric(payload: &Value, key: &str) -> Option<f64> {
    payload.get(key).and_then(Value::as_f64)
}

/// Convert one typed engine status into the desktop DTO.
fn parsing_engine_status_dto(status: ParsingEngineStatusPayload) -> ParsingEngineStatus {
    ParsingEngineStatus {
        mode: status.mode,
        engine: status.engine,
        available: status.available,
        detail: status.detail,
    }
}

/// Build the task-center row from one `Job.to_dict()` payload.
///
/// `item_id` is `""` for the four `memory_*` maintenance jobs (the payload's
/// nullable item id); the desktop DTO historically required a string, so the
/// empty sentinel keeps that wire shape without inventing an item.
pub(crate) fn background_job_from_payload(payload: &Value) -> Result<BackgroundJob> {
    let status_text = required_text(payload, "status")?;
    let status = JobStatus::parse(&status_text, "status")
        .map_err(|_| IwError::internal("job payload contains an unknown status"))?;
    Ok(BackgroundJob {
        id: required_text(payload, "id")?,
        item_id: payload
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        item_title: optional_text(payload, "item_title"),
        job_type: required_text(payload, "type")?,
        status,
        progress: u8::try_from(
            payload
                .get("progress")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(100),
        )
        .unwrap_or(100),
        attempts: u32::try_from(payload.get("attempts").and_then(Value::as_u64).unwrap_or(0))
            .unwrap_or(u32::MAX),
        max_attempts: u32::try_from(
            payload
                .get("max_attempts")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(u32::MAX),
        error_code: optional_text(payload, "error_code"),
        error_message: optional_text(payload, "error_message"),
        created_at: required_text(payload, "created_at")?,
        updated_at: required_text(payload, "updated_at")?,
        started_at: optional_text(payload, "started_at"),
        finished_at: optional_text(payload, "finished_at"),
        next_attempt_at: optional_text(payload, "next_attempt_at"),
    })
}

fn required_text(payload: &Value, key: &str) -> Result<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| IwError::internal(format!("job payload is missing {key}")))
}

fn optional_text(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// One required string field of a memory payload.
///
/// The message names the key only: no entry body, subject or token ever becomes
/// part of an error message.
fn memory_required_text(payload: &Value, key: &str) -> Result<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| IwError::internal(format!("memory payload is missing {key}")))
}

/// One required boolean field of a core payload.
fn required_bool(payload: &Value, key: &str) -> Result<bool> {
    payload
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| IwError::internal(format!("payload is missing {key}")))
}

/// One required non-negative counter of a core payload.
fn required_count(payload: &Value, key: &str) -> Result<u32> {
    let raw = payload
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| IwError::internal(format!("payload is missing {key}")))?;
    u32::try_from(raw).map_err(|_| IwError::internal(format!("payload {key} is out of range")))
}

/// One optional non-negative counter (`null` and absent both mean `None`).
fn optional_count(payload: &Value, key: &str) -> Result<Option<u32>> {
    match payload.get(key).and_then(Value::as_u64) {
        Some(raw) => u32::try_from(raw)
            .map(Some)
            .map_err(|_| IwError::internal(format!("payload {key} is out of range"))),
        None => Ok(None),
    }
}

/// The snake_case provider object accepted by `save_model_providers`.
///
/// `reasoning_effort` is only forwarded when the caller supplied it: an older
/// desktop omits the field and must inherit the saved provider's level instead
/// of resetting it to `auto`.
fn model_provider_value(provider: &ModelProviderInput) -> Value {
    let mut fields = Map::new();
    fields.insert("id".to_owned(), Value::String(provider.id.clone()));
    fields.insert("label".to_owned(), Value::String(provider.label.clone()));
    fields.insert(
        "kind".to_owned(),
        Value::String(provider.kind.as_str().to_owned()),
    );
    fields.insert("model".to_owned(), Value::String(provider.model.clone()));
    fields.insert(
        "enabled_models".to_owned(),
        Value::Array(
            provider
                .enabled_models
                .iter()
                .map(|model| Value::String(model.clone()))
                .collect(),
        ),
    );
    fields.insert(
        "base_url".to_owned(),
        Value::String(provider.base_url.clone()),
    );
    fields.insert(
        "api_key_env".to_owned(),
        Value::String(provider.api_key_env.clone()),
    );
    insert_optional(&mut fields, "reasoning_effort", &provider.reasoning_effort);
    if let Some(vision_enabled) = provider.vision_enabled {
        fields.insert("vision_enabled".to_owned(), Value::Bool(vision_enabled));
    }
    Value::Object(fields)
}

/// The write-only key patch; `api_key` never leaves this request object.
fn model_key_patch_value(input: &ModelProviderKeyInput) -> Value {
    let mut fields = Map::new();
    fields.insert(
        "provider_id".to_owned(),
        Value::String(input.provider_id.clone()),
    );
    if let Some(api_key) = &input.api_key {
        fields.insert("api_key".to_owned(), Value::String(api_key.clone()));
    }
    if let Some(clear) = input.clear_api_key {
        fields.insert("clear_api_key".to_owned(), Value::Bool(clear));
    }
    Value::Object(fields)
}

/// The read-only model discovery options; present fields only.
fn model_list_options(input: &ModelListInput) -> Value {
    let mut fields = Map::new();
    insert_optional(&mut fields, "provider_id", &input.provider_id);
    insert_optional(&mut fields, "provider", &input.provider);
    insert_optional(&mut fields, "base_url", &input.base_url);
    insert_optional(&mut fields, "api_key_env", &input.api_key_env);
    insert_optional(&mut fields, "api_key", &input.api_key);
    Value::Object(fields)
}

/// The read-only connection-test options; present fields only.
fn model_probe_options(input: &ModelProbeInput) -> Value {
    let mut fields = Map::new();
    insert_optional(&mut fields, "provider_id", &input.provider_id);
    insert_optional(&mut fields, "provider", &input.provider);
    insert_optional(&mut fields, "model", &input.model);
    insert_optional(&mut fields, "base_url", &input.base_url);
    insert_optional(&mut fields, "api_key_env", &input.api_key_env);
    insert_optional(&mut fields, "reasoning_effort", &input.reasoning_effort);
    insert_optional(&mut fields, "api_key", &input.api_key);
    Value::Object(fields)
}

fn insert_optional(fields: &mut Map<String, Value>, key: &str, value: &Option<String>) {
    if let Some(value) = value {
        fields.insert(key.to_owned(), Value::String(value.clone()));
    }
}

/// Convert the frozen domain settings into the desktop DTO.
fn parsing_settings_dto(settings: &DomainParsingSettings) -> ParsingSettings {
    ParsingSettings {
        ocr_engine: settings.ocr_engine().to_owned(),
        tesseract_path: settings.tesseract_path().to_owned(),
        ocr_languages: settings.ocr_languages().to_owned(),
        windows_ocr_language: settings.windows_ocr_language().to_owned(),
        asr_engine: settings.asr_engine().to_owned(),
        asr_command: settings.asr_command().to_owned(),
        asr_model: settings.asr_model().to_owned(),
        asr_language: settings.asr_language().to_owned(),
        faster_whisper_model: settings.faster_whisper_model().to_owned(),
        model_renderer: settings.model_renderer().to_owned(),
        model_snapshot_size: settings.model_snapshot_size().to_owned(),
        model_snapshot_views: settings.model_snapshot_views().to_owned(),
    }
}

/// Convert the desktop DTO into the snake_case settings patch.
fn parsing_settings_patch(settings: &ParsingSettings) -> JsonMap {
    let mut patch = Map::new();
    for (key, value) in [
        ("ocr_engine", &settings.ocr_engine),
        ("tesseract_path", &settings.tesseract_path),
        ("ocr_languages", &settings.ocr_languages),
        ("windows_ocr_language", &settings.windows_ocr_language),
        ("asr_engine", &settings.asr_engine),
        ("asr_command", &settings.asr_command),
        ("asr_model", &settings.asr_model),
        ("asr_language", &settings.asr_language),
        ("faster_whisper_model", &settings.faster_whisper_model),
        ("model_renderer", &settings.model_renderer),
        ("model_snapshot_size", &settings.model_snapshot_size),
        ("model_snapshot_views", &settings.model_snapshot_views),
    ] {
        patch.insert(key.to_owned(), Value::String(value.clone()));
    }
    patch
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn storage_source(source: DataDirSource) -> StorageSource {
    match source {
        DataDirSource::Explicit => StorageSource::Explicit,
        DataDirSource::Environment => StorageSource::Environment,
        DataDirSource::Settings => StorageSource::Settings,
        DataDirSource::Default => StorageSource::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::{model_probe_options, model_provider_value};
    use crate::dto::{
        ApiKeySource, ModelProbeInput, ModelProviderInput, ModelProviderKind, ModelProviderSettings,
    };
    use serde_json::json;

    fn provider_input(reasoning_effort: Option<&str>) -> ModelProviderInput {
        ModelProviderInput {
            id: "alpha".to_owned(),
            label: "Alpha".to_owned(),
            kind: ModelProviderKind::OpenAiCompatible,
            model: "model-a".to_owned(),
            enabled_models: vec!["model-a".to_owned()],
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key_env: String::new(),
            reasoning_effort: reasoning_effort.map(str::to_owned),
            vision_enabled: None,
        }
    }

    #[test]
    fn an_old_client_input_decodes_without_the_reasoning_effort() {
        let decoded: ModelProviderInput = serde_json::from_value(json!({
            "id": "alpha",
            "label": "Alpha",
            "kind": "openai_compatible",
            "model": "model-a",
            "enabledModels": ["model-a"],
            "baseUrl": "http://127.0.0.1:9/v1",
            "apiKeyEnv": "",
        }))
        .expect("an older payload without the field decodes");
        assert_eq!(decoded.reasoning_effort, None);

        // The same field is accepted when present, and the read DTO serializes
        // the camelCase string the frontend consumes.
        let decoded: ModelProviderInput = serde_json::from_value(json!({
            "id": "alpha",
            "label": "Alpha",
            "kind": "openai_compatible",
            "model": "model-a",
            "baseUrl": "http://127.0.0.1:9/v1",
            "reasoningEffort": "high",
        }))
        .expect("an explicit level decodes");
        assert_eq!(decoded.reasoning_effort.as_deref(), Some("high"));

        let settings = ModelProviderSettings {
            id: "alpha".to_owned(),
            label: "Alpha".to_owned(),
            kind: ModelProviderKind::OpenAiCompatible,
            model: "model-a".to_owned(),
            enabled_models: vec!["model-a".to_owned()],
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key_env: String::new(),
            reasoning_effort: "auto".to_owned(),
            vision_enabled: true,
            api_key_configured: false,
            api_key_source: ApiKeySource::None,
            available: true,
        };
        let wire = serde_json::to_value(&settings).expect("serialize the read DTO");
        assert_eq!(wire["reasoningEffort"], json!("auto"));
        assert_eq!(wire["visionEnabled"], json!(true));
    }

    #[test]
    fn the_provider_payload_forwards_the_reasoning_effort_only_when_present() {
        let omitted = model_provider_value(&provider_input(None));
        assert!(
            omitted.get("reasoning_effort").is_none(),
            "an older client must not reset the saved level: {omitted}"
        );
        assert_eq!(omitted["enabled_models"], json!(["model-a"]));
        assert_eq!(omitted["kind"], json!("openai_compatible"));

        let explicit = model_provider_value(&provider_input(Some("high")));
        assert_eq!(explicit["reasoning_effort"], json!("high"));
    }

    #[test]
    fn the_probe_options_forward_the_draft_reasoning_effort() {
        let input = ModelProbeInput {
            provider_id: None,
            provider: Some("openai_compatible".to_owned()),
            model: Some("model-a".to_owned()),
            base_url: Some("http://127.0.0.1:9/v1".to_owned()),
            api_key_env: Some(String::new()),
            reasoning_effort: Some("low".to_owned()),
            api_key: None,
        };
        let options = model_probe_options(&input);
        assert_eq!(options["reasoning_effort"], json!("low"));
        assert_eq!(options["model"], json!("model-a"));

        let automatic = model_probe_options(&ModelProbeInput {
            reasoning_effort: None,
            ..input
        });
        assert!(
            automatic.get("reasoning_effort").is_none(),
            "an absent draft level stays absent so the provider's own level wins"
        );
    }
}
