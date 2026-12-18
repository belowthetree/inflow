//! RAG, answer, vector-index and model-provider use cases.
//!
//! This module is the `inflow-core` side of `inflow-rag`: it owns the composition
//! (persisted settings + private database + credential file) while every
//! algorithm and transport stays in `inflow-rag`. The methods are the explicit
//! M4 use cases for the later Tauri/CLI/MCP layer; they return stable,
//! JSON-safe maps whose field names and semantics follow the Python service
//! payloads, so the wire contract is one shape, not two.
//!
//! ## Credentials
//!
//! Saved settings only ever contain `api_key_env`; the real keys live in the
//! per-provider `SecretFile` slots (`llm_api_key:<provider_id>`) and are handed
//! to a chat provider in memory for exactly one operation. No method in this
//! module returns, formats, logs or stores a key: the status DTOs carry only
//! `api_key_configured` / `api_key_source`. Draft discovery and probing
//! (`list_models` / `test_model`) never persist anything, and their input type
//! deliberately has no `Debug`/`Serialize` implementation.
//!
//! ## Retrieval and answers
//!
//! Retrieval always re-reads `rag_settings`, builds the configured embedding
//! provider and runs [`HybridSearcher`]; degradation (no provider, generation
//! mismatch, incomplete index) is reported in the payload instead of turning
//! into an empty result. `ask` builds the active chat provider from its own
//! credential slot; an explicit `llm` request without an available provider is
//! `llm_unavailable`, while `auto` honestly falls back to extractive answers.
//!
//! ## Memory demand boost
//!
//! `search_hybrid` optionally re-ranks the fused hits by the user's active
//! memory demands ([`apply_memory_demand_boost`]); the weight and the read
//! budget come from `rag_settings.memory_demand_boost` / `memory_demand_limit`.
//! The default weight is `0`, which skips the memory read entirely and leaves
//! the result bit-for-bit unchanged, and a failed read only drops the boost —
//! retrieval never fails because memory is unavailable. `ask` / `ask_value`
//! deliberately do **not** boost in this version: answers keep consuming the
//! plain retrieval result so the `inflow-rag` searcher and `AnswerService` stay
//! untouched.
//!
//! ## Vector-index administration
//!
//! `vector_index_status` reports the same complete status shape Python's
//! `EmbeddingIndexStatus.to_dict()` exposes (generation identity, coverage
//! counters, `usable`, `provider_available`, `last_error`). `rebuild_vector_index`
//! embeds every active chunk into a new generation and propagates genuine
//! provider failures. Startup brings the generation current but never blocks the
//! core on a temporarily unavailable remote embedder.

use std::path::Path;
use std::sync::Arc;

use chrono::SecondsFormat;
use inflow_agent::MemoryReadPort;
use inflow_domain::limits;
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{redact_sensitive, ErrorCode, IwError, Locale, Result};
use inflow_rag::answer::AnswerService;
use inflow_rag::builtin::catalog;
use inflow_rag::chat::{build_chat_provider, discover_models, probe_chat};
use inflow_rag::contracts::{
    AnswerCitation, AnswerMode, ChatProvider, EmbeddingProvider, HybridHit, HybridSearchResult,
    RagAnswer, SearchMode,
};
use inflow_rag::hybrid::{HybridSearcher, RerankConfig};
use inflow_rag::settings::{
    load_rag_settings, merge_rag_settings_value, parse_reasoning_effort,
    provider_auth_status_from_env, provider_available_from_env, rag_settings_payload_is_legacy,
    save_rag_settings, EmbeddingProviderKind, EmbeddingSettings, LlmProvider, LlmSettings,
    ProviderKind, RagSettings, ReasoningEffort,
};
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::schema::GenerationStatus;
use inflow_storage::secrets::{validate_api_key, SecretFile};
use inflow_storage::vectors;
use serde_json::{json, Map, Value};

use crate::core::IwCore;
use crate::dto::{
    ApiKeySource, EmbeddingDownloadCancelResult, EmbeddingDownloadProgress, EmbeddingModelInfo,
    EmbeddingModelsStatus, EmbeddingPage, EmbeddingRebuildProgress, EmbeddingRuntimeStatus,
    EmbeddingSettingsInput, EmbeddingSettingsView, EmbeddingVectorStatus, ModelProviderKind,
};
use crate::memory::CoreMemoryPort;
use crate::wire::{to_value, ModelListWire, ModelProbeWire, ModelProviderWire, ModelSettingsWire};

/// Stable wire names of the vector-index status when no generation exists.
const STATUS_DISABLED: &str = "disabled";
const STATUS_EMPTY: &str = "empty";

/// Maximum provider-id length accepted by the redaction helper.
const MAX_PROVIDER_ID_CHARS: usize = 64;

impl IwCore {
    /// The RAG-owned part of startup: credential migration and vector index.
    ///
    /// A version-1 settings payload is still readable after `load_rag_settings`
    /// migrated it in memory; the legacy single credential is copied into the
    /// active provider's own slot exactly once (copy, never move). The embedding
    /// generation is then brought current. A remote embedder that cannot be
    /// constructed at that moment is not an open failure: retrieval degrades to
    /// full text and the recorded index error stays visible in `rag_status`.
    ///
    /// # Errors
    ///
    /// `storage_error` when SQLite fails, plus secret-file/ACL errors while
    /// migrating a legacy credential.
    pub(crate) fn initialise_rag_index(&self) -> Result<()> {
        let settings = self.load_rag_state()?;
        if rag_settings_payload_is_legacy(self.db())? {
            for provider in &settings.providers {
                self.secrets().migrate_legacy_api_key(&provider.id)?;
            }
        }
        if let Some(embedder) = build_optional_embedder(self.db(), &settings) {
            let embedder: &dyn inflow_storage::vectors::Embedder = embedder.as_ref();
            vectors::ensure_current(self.db(), embedder)?;
        }
        Ok(())
    }

    /// Load the persisted [`RagSettings`] (corrupt settings fall back to the
    /// offline defaults inside `inflow-rag`).
    fn load_rag_state(&self) -> Result<RagSettings> {
        load_rag_state(self.db())
    }

    /// Build the configured embedding provider, degrading to `None` when the
    /// transport itself cannot be constructed.
    ///
    /// This mirrors the Python service's `_build_embedder` (never block the
    /// core on an unusable remote provider); retrieval then reports the vector
    /// channel as disabled instead of failing the whole request.
    fn optional_embedder(&self) -> Result<(RagSettings, Option<Arc<dyn EmbeddingProvider>>)> {
        let settings = self.load_rag_state()?;
        let embedder = build_optional_embedder(self.db(), &settings);
        Ok((settings, embedder))
    }

    /// Run hybrid (FTS + vector) retrieval and return a stable JSON payload.
    ///
    /// `mode` selects `hybrid`, `fts` or `vector`; `filters` are the domain
    /// search filters (secret is not selectable). The payload is shaped like the
    /// Python `HybridSearchResult.to_dict()`: full hit fields, `count`, explicit
    /// `degraded`/`degraded_reason`, the complete vector status and channel
    /// candidate counts.
    ///
    /// # Errors
    ///
    /// `invalid_query` for an unusable query, `validation_error` for a zero
    /// limit, plus storage and settings failures.
    pub fn search_hybrid(
        &self,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        self.note_interactive_activity();
        // The real memory port is built once per search; it is only read when a
        // non-zero demand boost is configured.
        let memory = CoreMemoryPort::new(self.memory_service().clone());
        let payload = self.search_hybrid_with_port(Some(&memory), query, limit, mode, filters)?;
        self.record_search_event(query, filters);
        Ok(payload)
    }

    /// The body of [`IwCore::search_hybrid`] with the memory seam injected.
    ///
    /// Production passes the core's real [`CoreMemoryPort`]. The test seam
    /// below passes a fake so the memory-demand wiring can be asserted without
    /// a real event projection.
    fn search_hybrid_with_port(
        &self,
        memory: Option<&dyn MemoryReadPort>,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        search_hybrid_value_with_memory(&self.db_handle(), memory, query, limit, mode, filters)
    }

    /// Test seam: run exactly what [`IwCore::search_hybrid`] runs, but with an
    /// injected memory port instead of the core's real one.
    #[cfg(test)]
    pub(crate) fn search_hybrid_with_memory_for_tests(
        &self,
        memory: &dyn MemoryReadPort,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        self.search_hybrid_with_port(Some(memory), query, limit, mode, filters)
    }

    /// Semantic search over pipeline entities (categories, tags, narratives).
    ///
    /// The query is embedded with the configured embedding provider and
    /// compared against the entity vectors written by the `semantic_index`
    /// pipeline stage. `kind` is `category`, `tag` or `narrative`; hidden secret
    /// and deleted items never contributed such vectors in the first place.
    ///
    /// `total` counts the entities of that kind that are still in use under the
    /// current embedding identity. A category or tag no visible item uses any
    /// more (a renamed label, a deleted item) is left out of `hits`; a narrative
    /// that no longer exists is left out too.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown kind or limit, `invalid_query` for a
    /// blank query, `embedding_unavailable` when the configured provider is not
    /// installed, plus provider/storage failures.
    pub fn semantic_entity_search(&self, query: &str, kind: &str, limit: u32) -> Result<Value> {
        semantic_entity_search_value(
            self.db(),
            self.embedding_models().root(),
            query,
            kind,
            limit,
        )
    }

    /// Answer `question` from retrieved evidence and return a stable payload.
    ///
    /// `mode` is `auto` (LLM when available, extractive otherwise), `llm`
    /// (requires an available provider) or `extractive`. The payload matches the
    /// Python `RagAnswer.to_dict()`; "no evidence" is a normal `no_answer`, not
    /// an error.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty/oversized question or out-of-range limit,
    /// `llm_unavailable` for an explicit `llm` request without a provider, plus
    /// retrieval/chat/storage failures.
    pub fn ask(
        &self,
        question: &str,
        limit: u32,
        mode: AnswerMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        let payload = ask_value(
            &self.db_handle(),
            self.secrets(),
            question,
            limit,
            mode,
            filters,
            self.runtime_locale(),
        )?;
        self.record_ask_event(question, filters, None);
        Ok(payload)
    }

    /// The persisted RAG settings payload (never secret material).
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row cannot be read.
    pub fn rag_settings(&self) -> Result<Value> {
        Ok(self.load_rag_state()?.to_value())
    }

    /// Validate and persist a partial RAG settings update, then return status.
    ///
    /// Only the merge whitelist (embedding, legacy `llm`, retrieval budgets and
    /// the post-fusion rerank knobs) is
    /// accepted; `providers`/`active_provider` patches are deliberately rejected
    /// here and belong to [`IwCore::save_model_providers`]. A changed embedding
    /// provider is built **before** the write and its generation is rebuilt
    /// synchronously afterwards, exactly like the Python service.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid/unknown patch, embedding/chat build
    /// failures, `storage_error` and vector-index failures after the save.
    pub fn update_rag_settings(&self, patch: &Value) -> Result<Value> {
        let current = self.load_rag_state()?;
        let merged = merge_rag_settings_value(&current, patch)?;
        if merged.embedding.provider == EmbeddingProviderKind::BuiltinOnnx
            && !self.embedding_models().installed(&merged.embedding.model)?
        {
            return Err(IwError::validation(
                "embedding.model",
                "the selected built-in embedding model is not downloaded",
            )
            .with_detail("model", merged.embedding.model.clone()));
        }
        let embedding_changed = merged.embedding != current.embedding;
        let model_changed = merged.providers != current.providers
            || merged.active_provider != current.active_provider;
        let new_embedder = if embedding_changed {
            Some(self.embedder(&merged.embedding)?)
        } else {
            None
        };
        if model_changed {
            // Build (not persist) the new active provider first: a provider
            // configuration that cannot produce a client must not be saved.
            build_chat_provider(&merged.llm(), None)?;
        }
        save_rag_settings(self.db(), &merged)?;
        if embedding_changed {
            // The built-in provider cache is keyed by directory/id/width, but a
            // switch away from `builtin_onnx` must still release the loaded
            // ONNX session (bge-m3 holds hundreds of MB).
            self.clear_embedder_cache();
        }
        if let Some(embedder) = &new_embedder {
            let embedder: &dyn inflow_storage::vectors::Embedder = embedder.as_ref();
            vectors::ensure_current(self.db(), embedder)?;
        }
        self.rag_status()
    }

    /// Report provider availability, embedding configuration, vector state and
    /// the structured index state in one payload.
    ///
    /// The shape is the Python `rag_status()`: `settings`, `embedding`,
    /// `vector_index`, `chat` and `index`. Reading status never probes the
    /// network and never returns a credential.
    ///
    /// # Errors
    ///
    /// `storage_error` while reading settings/index/vector state, plus
    /// credential-file errors while observing the active provider's state.
    pub fn rag_status(&self) -> Result<Value> {
        let (settings, embedder) = self.optional_embedder()?;
        let vector = self.vector_payload(embedder.as_deref())?;
        let index_status = index::status(self.db(), limits::CHUNKER_VERSION)?;
        let chat = self.chat_status_value(&settings)?;
        Ok(json!({
            "settings": settings.to_value(),
            "embedding": embedding_payload(embedder.as_deref()),
            "vector_index": vector,
            "chat": chat,
            "index": {
                "active_generation": index_status.active_generation,
                "chunker_version": index_status.chunker_version,
                "status": index_status.status.as_str(),
                "document_count": index_status.document_count,
                "chunk_count": index_status.chunk_count,
            },
        }))
    }

    /// The complete active embedding-generation status (Python-shaped).
    ///
    /// # Errors
    ///
    /// `storage_error` while reading the generation rows/counters.
    pub fn vector_index_status(&self) -> Result<Value> {
        let (_, embedder) = self.optional_embedder()?;
        self.vector_payload(embedder.as_deref())
    }

    /// The embedding settings section in one read.
    ///
    /// # Errors
    ///
    /// `storage_error` while reading settings or the vector row, plus
    /// `filesystem_error` when a model directory cannot be inspected.
    pub fn embedding_page(&self) -> Result<EmbeddingPage> {
        let settings = self.load_rag_state()?;
        let view = embedding_settings_view(&settings);
        let mut models = Vec::with_capacity(catalog::MODEL_COUNT);
        let active = if settings.embedding.provider == EmbeddingProviderKind::BuiltinOnnx {
            Some(settings.embedding.model.clone())
        } else {
            None
        };
        for spec in catalog::models() {
            let install = self.embedding_models().status(spec.id)?;
            models.push(EmbeddingModelInfo {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                description: spec.description.to_owned(),
                dimensions: spec.dimensions,
                max_tokens: spec.max_tokens as u32,
                languages: spec.languages.to_owned(),
                license: spec.license.to_owned(),
                license_url: spec.license_url.to_owned(),
                download_bytes: spec.total_bytes(),
                installed: install.installed,
                selected: active.as_deref() == Some(spec.id),
                installed_at: install.installed_at,
            });
        }
        let vector: EmbeddingVectorStatus = serde_json::from_value(self.vector_index_status()?)
            .map_err(|_| IwError::internal("the vector status payload has an unexpected shape"))?;
        let embedder = build_optional_embedder(self.db(), &settings);
        let runtime = embedding_runtime(&settings, embedder.as_deref());
        Ok(EmbeddingPage {
            settings: view,
            models: EmbeddingModelsStatus {
                models,
                active_model: active,
                downloading: self.embedding_models().progress().active,
            },
            vector,
            runtime,
        })
    }

    /// Persist one partial `embedding` settings update, without rebuilding.
    ///
    /// The provider is built **before** the write so an unusable configuration
    /// cannot replace the previous one. A built-in model must already be
    /// installed; selecting it does not start a download. The vector generation
    /// is deliberately left untouched: the settings page asks the user to run
    /// [`IwCore::rebuild_vector_index`], which keeps this call fast.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown provider/model, a dimension mismatch
    /// or a not-downloaded built-in model; provider/`storage_error` otherwise.
    pub fn save_embedding_settings(&self, input: &EmbeddingSettingsInput) -> Result<EmbeddingPage> {
        let current = self.load_rag_state()?;
        let mut embedding = Map::new();
        embedding.insert("provider".to_owned(), Value::String(input.provider.clone()));
        if let Some(model) = &input.model {
            embedding.insert("model".to_owned(), Value::String(model.clone()));
        }
        if let Some(dimensions) = input.dimensions {
            embedding.insert("dimensions".to_owned(), json!(dimensions));
        }
        if let Some(base_url) = &input.base_url {
            embedding.insert("base_url".to_owned(), Value::String(base_url.clone()));
        }
        if let Some(api_key_env) = &input.api_key_env {
            embedding.insert("api_key_env".to_owned(), Value::String(api_key_env.clone()));
        }
        if let Some(device) = &input.device {
            embedding.insert("device".to_owned(), Value::String(device.clone()));
        }
        let patch = json!({ "embedding": Value::Object(embedding) });
        let merged = merge_rag_settings_value(&current, &patch)?;
        if merged.embedding.provider == EmbeddingProviderKind::BuiltinOnnx
            && !self.embedding_models().installed(&merged.embedding.model)?
        {
            return Err(IwError::validation(
                "embedding.model",
                "the selected built-in embedding model is not downloaded",
            )
            .with_detail("model", merged.embedding.model.clone()));
        }
        // Build (do not persist) the provider first: a configuration that
        // cannot produce a provider must not replace the previous one.
        let _ = self.embedder(&merged.embedding)?;
        save_rag_settings(self.db(), &merged)?;
        self.clear_embedder_cache();
        self.embedding_page()
    }

    /// Download one catalog model into `<data>/models/embeddings` (blocking).
    ///
    /// The settings page calls this from a blocking command and polls
    /// [`IwCore::embedding_model_download_progress`] from another command.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id, `job_state_error` when a download
    /// is already running, `model_http_error` for transport/verification
    /// failures, `llm_cancelled` when cancelled and `filesystem_error` for
    /// local writes.
    pub fn download_embedding_model(&self, model_id: &str) -> Result<EmbeddingModelsStatus> {
        self.embedding_models().download(model_id, &|| false)?;
        self.clear_embedder_cache();
        let page = self.embedding_page()?;
        Ok(page.models)
    }

    /// Ask the in-flight embedding model download to stop.
    #[must_use]
    pub fn cancel_embedding_model_download(&self) -> EmbeddingDownloadCancelResult {
        EmbeddingDownloadCancelResult {
            cancelled: self.embedding_models().cancel(),
        }
    }

    /// Progress of the in-flight embedding model download.
    #[must_use]
    pub fn embedding_model_download_progress(&self) -> EmbeddingDownloadProgress {
        let progress = self.embedding_models().progress();
        EmbeddingDownloadProgress {
            active: progress.active,
            model_id: progress.model_id.unwrap_or_default(),
            downloaded_bytes: progress.downloaded_bytes,
            total_bytes: progress.total_bytes,
            file: progress.file,
            files_done: progress.files_done,
            files_total: progress.files_total,
        }
    }

    /// Recompute every SHA-256 of an installed built-in model.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id and `filesystem_error` for local
    /// I/O; a content mismatch is reported as `Ok(false)`.
    pub fn verify_embedding_model(&self, model_id: &str) -> Result<bool> {
        self.embedding_models().verify(model_id)
    }

    /// Delete one installed model directory.
    ///
    /// The selected built-in model cannot be removed; switch the provider or
    /// select another model first.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id or the active model,
    /// `job_state_error` while downloading it and `filesystem_error` on I/O.
    pub fn delete_embedding_model(&self, model_id: &str) -> Result<EmbeddingModelsStatus> {
        let settings = self.load_rag_state()?;
        if settings.embedding.provider == EmbeddingProviderKind::BuiltinOnnx
            && settings.embedding.model == model_id
        {
            return Err(IwError::validation(
                "model_id",
                "the active built-in embedding model cannot be deleted",
            )
            .with_detail("model", model_id.to_owned()));
        }
        self.embedding_models().remove(model_id)?;
        self.clear_embedder_cache();
        let page = self.embedding_page()?;
        Ok(page.models)
    }

    /// Embed every active chunk into a fresh vector generation.
    ///
    /// Unlike startup this is an explicit administrative request: a configured
    /// but unavailable provider is an `embedding_unavailable` error, and genuine
    /// provider/storage failures are propagated (a failed attempt is recorded on
    /// the index status as well).
    ///
    /// # Errors
    ///
    /// `embedding_unavailable` when the configured provider is unusable, plus
    /// `vector_index_too_large` / provider / storage errors from the rebuild.
    pub fn rebuild_vector_index(&self) -> Result<Value> {
        let settings = self.load_rag_state()?;
        let embedder = self.embedder(&settings.embedding)?;
        if !embedder.available() {
            return Err(IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "embedding provider is not available",
            )
            .with_detail(
                "provider",
                redact_sensitive(embedder.provider_id(), MAX_PROVIDER_ID_CHARS),
            ));
        }
        let storage_embedder: &dyn inflow_storage::vectors::Embedder = embedder.as_ref();
        let progress = self.rebuild_progress_state();
        if let Ok(mut state) = progress.lock() {
            *state = EmbeddingRebuildProgress {
                active: true,
                completed_chunks: 0,
                total_chunks: 0,
            };
        }
        let mut on_progress = |done: usize, total: usize| {
            if let Ok(mut state) = progress.lock() {
                state.completed_chunks = done as u64;
                state.total_chunks = total as u64;
            }
        };
        let result = vectors::rebuild_with_progress(self.db(), storage_embedder, &mut on_progress);
        if let Ok(mut state) = progress.lock() {
            state.active = false;
            if result.is_ok() {
                state.completed_chunks = state.total_chunks;
            }
        }
        result?;
        self.vector_payload(Some(embedder.as_ref()))
    }

    /// Progress of the in-flight explicit vector rebuild.
    ///
    /// Returns the default (inactive, zero counters) after a restart or before
    /// the first rebuild; this value is never persisted.
    #[must_use]
    pub fn vector_rebuild_progress(&self) -> EmbeddingRebuildProgress {
        self.rebuild_progress_state()
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    /// Build the vector-index status payload from storage state.
    fn vector_payload(&self, embedder: Option<&dyn EmbeddingProvider>) -> Result<Value> {
        vector_status_value(self.db(), embedder)
    }

    /// The secret-free chat status block of `rag_status`.
    fn chat_status_value(&self, settings: &RagSettings) -> Result<Value> {
        let Some(provider) = settings.active_llm_provider() else {
            return Ok(json!({
                "provider": "none",
                "model": Value::Null,
                "available": false,
                "tools": false,
            }));
        };
        let has_stored = self.secrets().api_key_configured(&provider.id)?;
        Ok(json!({
            "provider": provider.kind.as_str(),
            "model": provider.model,
            "available": provider_available_from_env(provider, has_stored),
            "tools": true,
        }))
    }

    /// Return the nested, secret-free model-settings DTO.
    ///
    /// Every provider reports only credential *state* (`api_key_configured`,
    /// `api_key_source`); no key is read or decrypted for this DTO. The top-level
    /// `available` is the active provider's configuration availability, and no
    /// provider means offline (`false`).
    ///
    /// # Errors
    ///
    /// `storage_error` while reading settings, and credential-file errors while
    /// observing a provider slot's existence.
    pub fn model_settings(&self) -> Result<Value> {
        to_value("model settings", &self.model_settings_wire()?)
    }

    /// The typed payload behind [`IwCore::model_settings`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::model_settings`].
    pub(crate) fn model_settings_wire(&self) -> Result<ModelSettingsWire> {
        let settings = self.load_rag_state()?;
        let mut providers = Vec::with_capacity(settings.providers.len());
        let mut active_available = false;
        for provider in &settings.providers {
            let has_stored = self.secrets().api_key_configured(&provider.id)?;
            let auth = provider_auth_status_from_env(provider, has_stored);
            let available = provider_available_from_env(provider, has_stored);
            if provider.id == settings.active_provider {
                active_available = available;
            }
            providers.push(ModelProviderWire {
                id: provider.id.clone(),
                label: provider.label.clone(),
                kind: ModelProviderKind::from(provider.kind),
                model: provider.model.clone(),
                enabled_models: provider.enabled_models.clone(),
                base_url: provider.base_url.clone(),
                api_key_env: provider.api_key_env.clone(),
                reasoning_effort: provider.reasoning_effort.as_str().to_owned(),
                vision_enabled: provider.vision_enabled,
                api_key_configured: auth.api_key_configured,
                api_key_source: ApiKeySource::from(auth.api_key_source),
                available,
            });
        }
        Ok(ModelSettingsWire {
            active_provider: settings.active_provider.clone(),
            available: active_available,
            providers,
        })
    }

    /// Replace the whole provider list and active provider atomically.
    ///
    /// The whole list is decoded with the strict `inflow-rag` provider rules
    /// (unknown keys, duplicates, invalid ids/kinds and a missing active provider
    /// are rejected) and a changed active provider is built **before** the
    /// write. Sampling knobs that are not part of the UI payload are inherited
    /// from the saved provider with the same id, so a UI save cannot silently
    /// reset CLI tuning. Removed providers lose their independent credential
    /// afterwards; the legacy `llm_api_key` slot is never touched.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid patch/provider list, chat build errors
    /// before the write, `storage_error` when saving fails, and secret-file
    /// errors while applying the removals.
    pub fn save_model_providers(&self, patch: &Value) -> Result<Value> {
        to_value("model settings", &self.save_model_providers_wire(patch)?)
    }

    /// The typed result behind [`IwCore::save_model_providers`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::save_model_providers`].
    pub(crate) fn save_model_providers_wire(&self, patch: &Value) -> Result<ModelSettingsWire> {
        let patch = patch
            .as_object()
            .ok_or_else(|| IwError::validation("settings", "model settings must be an object"))?;
        reject_unknown_keys(patch, &["providers", "active_provider"])?;
        let raw_providers = patch
            .get("providers")
            .ok_or_else(|| IwError::validation("providers", "providers is required"))?;
        let raw_providers = raw_providers.as_array().ok_or_else(|| {
            IwError::validation("providers", "providers must be a list of providers")
        })?;
        let current = self.load_rag_state()?;
        let providers = providers_patch_with_inheritance(raw_providers, &current);
        let mut combined = current.to_dict();
        combined.insert("providers".to_owned(), Value::Array(providers));
        combined.insert(
            "active_provider".to_owned(),
            patch
                .get("active_provider")
                .cloned()
                .unwrap_or_else(|| Value::String(String::new())),
        );
        let candidate = RagSettings::from_dict(&combined)?;
        let changed = candidate != current;
        if changed {
            // An unbuildable provider configuration must fail before the write.
            build_chat_provider(&candidate.llm(), None)?;
        }
        let removed: Vec<String> = current
            .providers
            .iter()
            .filter(|provider| candidate.provider_by_id(&provider.id).is_none())
            .map(|provider| provider.id.clone())
            .collect();
        save_rag_settings(self.db(), &candidate)?;
        for provider_id in removed {
            // The legacy single-provider slot is intentionally untouched.
            self.secrets().clear_provider_api_key(&provider_id)?;
        }
        self.model_settings_wire()
    }

    /// Save or clear one provider's write-only independent API key.
    ///
    /// A missing or empty `api_key` changes nothing; only
    /// `clear_api_key: true` deletes the slot. The two modes are mutually
    /// exclusive and an unknown provider id is rejected. Changing the active
    /// provider's key rebuilds the chat provider; other providers are untouched.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid/unknown field or a rejected key,
    /// `secret_not_supported` on a platform without a secret store, and
    /// storage/credential-file errors.
    pub fn update_model_provider_key(&self, patch: &Value) -> Result<Value> {
        to_value(
            "model settings",
            &self.update_model_provider_key_wire(patch)?,
        )
    }

    /// The typed result behind [`IwCore::update_model_provider_key`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::update_model_provider_key`].
    pub(crate) fn update_model_provider_key_wire(
        &self,
        patch: &Value,
    ) -> Result<ModelSettingsWire> {
        let patch = patch
            .as_object()
            .ok_or_else(|| IwError::validation("settings", "model settings must be an object"))?;
        reject_unknown_keys(patch, &["provider_id", "api_key", "clear_api_key"])?;
        let provider_id = match patch.get("provider_id") {
            Some(Value::String(raw)) => raw.as_str(),
            _ => {
                return Err(IwError::validation(
                    "provider_id",
                    "provider_id is required",
                ))
            }
        };
        let settings = self.load_rag_state()?;
        let Some(provider) = settings.provider_by_id(provider_id) else {
            return Err(IwError::validation("provider_id", "unknown model provider"));
        };
        let clear = match patch.get("clear_api_key") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                return Err(IwError::validation(
                    "clear_api_key",
                    "clear_api_key must be a boolean",
                ))
            }
        };
        let replacement = match patch.get("api_key") {
            None => None,
            Some(Value::String(raw)) if raw.is_empty() => None,
            Some(Value::String(raw)) => {
                validate_api_key(raw)?;
                Some(raw.clone())
            }
            Some(_) => return Err(IwError::validation("api_key", "api_key must be text")),
        };
        if clear && replacement.is_some() {
            return Err(IwError::validation(
                "api_key",
                "api_key and clear_api_key cannot be used together",
            ));
        }
        let key_changed = clear || replacement.is_some();
        if clear {
            self.secrets().clear_provider_api_key(&provider.id)?;
        } else if let Some(key) = replacement.as_deref() {
            self.secrets().write_provider_api_key(&provider.id, key)?;
        }
        if key_changed && provider.id == settings.active_provider {
            // Rebuild only for the live provider: a non-active key edit must not
            // reset the active provider's OpenCode session.
            let active_key = self.secrets().read_provider_api_key(&provider.id)?;
            build_chat_provider(&settings.llm(), active_key)?;
        }
        self.model_settings_wire()
    }

    /// Discover the models a draft provider serves without persisting anything.
    ///
    /// The draft fields fall back to the saved `provider_id` (an unsaved id is
    /// ignored, which is the "not created yet" form state) and then to the active
    /// provider. The credential fallback is request `api_key` → that provider's
    /// stored key → its environment variable (resolved inside `inflow-rag`). The key
    /// is sent only as an `Authorization` header and never returned or stored.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid draft field/unknown option,
    /// `llm_unavailable` for offline/missing endpoint, and provider/transport
    /// errors from discovery (already scrubbed).
    pub fn list_models(&self, options: Option<&Value>) -> Result<Value> {
        to_value("model list", &self.list_models_wire(options)?)
    }

    /// The typed result behind [`IwCore::list_models`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_models`].
    pub(crate) fn list_models_wire(&self, options: Option<&Value>) -> Result<ModelListWire> {
        let connection = self.model_connection(options, false)?;
        let models = discover_models(
            &connection.provider,
            &connection.base_url,
            &connection.api_key_env,
            connection.api_key.as_deref(),
        )?;
        Ok(ModelListWire {
            provider: model_provider_kind(&connection.provider)?,
            models,
        })
    }

    /// Send one tiny chat request to a draft provider without persisting anything.
    ///
    /// Same draft/credential fallback as [`IwCore::list_models`]; `model` is
    /// required. Returns `{provider, model, reply}` where `reply` may be empty on
    /// a successful probe. Provider failures stay structured and scrubbed.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_models`], plus a missing model.
    pub fn test_model(&self, options: Option<&Value>) -> Result<Value> {
        to_value("model probe", &self.test_model_wire(options)?)
    }

    /// The typed result behind [`IwCore::test_model`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::test_model`].
    pub(crate) fn test_model_wire(&self, options: Option<&Value>) -> Result<ModelProbeWire> {
        let connection = self.model_connection(options, true)?;
        let probe = probe_chat(
            &connection.provider,
            &connection.model,
            &connection.base_url,
            &connection.api_key_env,
            connection.api_key.as_deref(),
            connection.reasoning_effort,
        )?;
        Ok(ModelProbeWire {
            provider: model_provider_kind(&probe.provider)?,
            model: probe.model,
            reply: probe.reply,
        })
    }

    /// Validate one read-only draft descriptor (no persistence, no writes).
    fn model_connection(
        &self,
        options: Option<&Value>,
        include_model: bool,
    ) -> Result<DraftConnection> {
        let empty = Map::new();
        let map = match options {
            None => &empty,
            Some(value) => value.as_object().ok_or_else(|| {
                IwError::validation("settings", "model list options must be an object")
            })?,
        };
        let mut allowed = vec![
            "provider",
            "provider_id",
            "base_url",
            "api_key_env",
            "api_key",
        ];
        if include_model {
            // Only the connection test sends a chat request, so only it takes
            // the draft reasoning level; model discovery stays chat-free.
            allowed.push("model");
            allowed.push("reasoning_effort");
        }
        reject_unknown_keys(map, &allowed)?;

        let settings = self.load_rag_state()?;
        let provider_id = match map.get("provider_id") {
            None => None,
            Some(Value::String(raw)) => Some(raw.trim().to_owned()),
            Some(_) => {
                return Err(IwError::validation(
                    "provider_id",
                    "provider_id must be text",
                ))
            }
        };
        let selected = provider_id
            .as_deref()
            .and_then(|id| settings.provider_by_id(id));
        let llm = match selected {
            Some(provider) => provider.to_llm_settings(),
            None => settings.llm(),
        };
        let provider = match map.get("provider") {
            None => llm
                .provider
                .map_or_else(|| "none".to_owned(), |kind| kind.as_str().to_owned()),
            Some(Value::String(raw)) => raw.trim().to_ascii_lowercase(),
            Some(_) => return Err(IwError::validation("provider", "provider must be text")),
        };
        if provider == "none" {
            return Err(offline_draft_error(
                "provider",
                "offline mode has no model provider",
            ));
        }

        let base_url = match map.get("base_url") {
            None => llm.base_url.clone(),
            Some(Value::String(raw)) => raw.trim().trim_end_matches('/').to_owned(),
            Some(_) => return Err(IwError::validation("base_url", "base_url must be text")),
        };
        if provider != ProviderKind::Ollama.as_str() && base_url.is_empty() {
            return Err(offline_draft_error("base_url", "base_url is required"));
        }

        let api_key_env = match map.get("api_key_env") {
            None => llm.api_key_env.clone(),
            Some(Value::String(raw)) => raw.trim().to_owned(),
            Some(_) => {
                return Err(IwError::validation(
                    "api_key_env",
                    "api_key_env must be text",
                ))
            }
        };

        let model = if include_model {
            let model = match map.get("model") {
                None => llm.model.clone(),
                Some(Value::String(raw)) => raw.trim().to_owned(),
                Some(_) => return Err(IwError::validation("model", "model must be text")),
            };
            if model.is_empty() {
                return Err(offline_draft_error(
                    "model",
                    "model is required for a connection test",
                ));
            }
            model
        } else {
            String::new()
        };

        let reasoning_effort = match map.get("reasoning_effort") {
            None if include_model => llm.reasoning_effort,
            None => ReasoningEffort::Auto,
            Some(Value::String(raw)) => parse_reasoning_effort(raw, "reasoning_effort")?,
            Some(_) => {
                return Err(IwError::validation(
                    "reasoning_effort",
                    "reasoning_effort must be text",
                ))
            }
        };

        let supplied_key = match map.get("api_key") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    validate_api_key(trimmed)?;
                    Some(trimmed.to_owned())
                }
            }
            Some(_) => return Err(IwError::validation("api_key", "api_key must be text")),
        };
        let stored_key = match selected {
            Some(provider) => self.secrets().read_provider_api_key(&provider.id)?,
            None => None,
        };
        Ok(DraftConnection {
            provider,
            model,
            base_url,
            api_key_env,
            reasoning_effort,
            api_key: supplied_key.or(stored_key),
        })
    }
}

/// Load the persisted [`RagSettings`] (corrupt payloads fall back to the
/// offline defaults inside `inflow-rag`).
pub(crate) fn load_rag_state(db: &Db) -> Result<RagSettings> {
    load_rag_settings(db)
}

/// Build the active chat provider with its independently stored credential.
///
/// The key only ever lives in the provider instance for one operation; the
/// caller never receives it.
pub(crate) fn active_chat_provider(
    secrets: &SecretFile,
    settings: &RagSettings,
) -> Result<Option<Arc<dyn ChatProvider>>> {
    let Some(provider) = settings.active_llm_provider() else {
        return Ok(None);
    };
    let key = secrets.read_provider_api_key(&provider.id)?;
    build_chat_provider(&provider.to_llm_settings(), key)
}

/// The configured chat provider used by agent runs (`None` when offline or no
/// provider is configured). Missing/invalid credentials are reported, not
/// silently replaced by a fake provider.
pub(crate) fn chat_provider_for_agent(
    db: &Db,
    secrets: &SecretFile,
) -> Result<Option<Arc<dyn ChatProvider>>> {
    let settings = load_rag_state(db)?;
    active_chat_provider(secrets, &settings)
}

/// Build the chat provider used by the pipeline stages.
///
/// `choice` is the validated `(provider_id, model)` pipeline-only selection.
/// When it is absent, unknown or no longer one of that provider's models, the
/// active Agent provider is used instead, so a stale selection never blocks a
/// pipeline run. The returned flag is `true` when the effective provider is
/// remote (anything but a local Ollama server), which is what lets the
/// cloud-gated stages send cloud-allowed content to a model.
///
/// The credential is read from the selected provider's own slot and only lives
/// inside the provider instance; no caller receives it.
///
/// # Errors
///
/// Credential-file errors while reading the selected provider's key, plus chat
/// provider construction failures.
pub(crate) fn pipeline_chat_provider(
    secrets: &SecretFile,
    settings: &RagSettings,
    choice: Option<(&str, &str)>,
) -> Result<(Option<Arc<dyn ChatProvider>>, bool)> {
    let (chat, remote, _) = pipeline_chat_provider_with_model(secrets, settings, choice)?;
    Ok((chat, remote))
}

/// Resolved chat provider handle, remote flag, and `<provider_id>:<model>` label.
pub(crate) type ResolvedChatProvider = (Option<Arc<dyn ChatProvider>>, bool, Option<String>);

/// Same resolution as [`pipeline_chat_provider`], additionally returning the safe
/// `<provider_id>:<model>` display identifier (never credentials or URLs).
pub(crate) fn pipeline_chat_provider_with_model(
    secrets: &SecretFile,
    settings: &RagSettings,
    choice: Option<(&str, &str)>,
) -> Result<ResolvedChatProvider> {
    let selected = choice
        .and_then(|(provider_id, model)| {
            settings
                .provider_by_id(provider_id)
                .filter(|provider| {
                    provider.model == model
                        || provider
                            .enabled_models
                            .iter()
                            .any(|enabled| enabled == model)
                })
                .map(|provider| (provider, model.to_owned()))
        })
        .or_else(|| {
            settings
                .active_llm_provider()
                .map(|provider| (provider, provider.model.clone()))
        });
    let Some((provider, model)) = selected else {
        return Ok((None, false, None));
    };
    let remote = provider.kind != ProviderKind::Ollama;
    let llm = pipeline_llm(provider, &model);
    let key = secrets.read_provider_api_key(&provider.id)?;
    let chat = build_chat_provider(&llm, key)?;
    let model_id = chat.as_ref().map(|_| format!("{}:{model}", provider.id));
    Ok((chat, remote, model_id))
}

/// The effective chat settings of a pipeline stage: the provider's own settings
/// with only the model name replaced.
///
/// Every other non-secret knob — sampling, the token budget, the timeout and the
/// reasoning effort — stays exactly what the provider was saved with, so a
/// pipeline-only model never resets the user's dials.
fn pipeline_llm(provider: &LlmProvider, model: &str) -> LlmSettings {
    let mut llm = provider.to_llm_settings();
    llm.model = model.to_owned();
    llm
}

/// Run hybrid retrieval over one database and return the wire payload.
///
/// Shared by [`IwCore::search_hybrid`] and the agent `InfoPort` adapter so both
/// paths use exactly one retrieval implementation.
///
/// The optional `memory` seam is used only when `memory_demand_boost > 0`; at
/// the default weight no demand is read at all, so results are bit-for-bit the
/// plain RRF order. A failed demand read is swallowed on purpose: memory is a
/// ranking hint, never a retrieval dependency. Without a seam this is exactly
/// [`search_hybrid_value`].
pub(crate) fn search_hybrid_value_with_memory(
    db: &Arc<Db>,
    memory: Option<&dyn MemoryReadPort>,
    query: &str,
    limit: u32,
    mode: SearchMode,
    filters: &SearchFilters,
) -> Result<Value> {
    let Some(memory) = memory else {
        return search_hybrid_value(db, query, limit, mode, filters);
    };
    let settings = load_rag_state(db)?;
    let searcher = hybrid_searcher(db, &settings)?;
    let mut result = searcher.search(query, limit, mode, filters, None)?;
    if settings.memory_demand_boost > 0.0 {
        // The empty window list means the memory layer's own 7/30/90 set.
        if let Ok(demands) = memory.demands(&[], settings.memory_demand_limit) {
            apply_memory_demand_boost(&mut result, &demands, settings.memory_demand_boost);
        }
    }
    Ok(hybrid_result_value(&result))
}

/// Run hybrid retrieval without any memory seam (the original behaviour).
///
/// Public retrieval paths pass the real port through
/// [`search_hybrid_value_with_memory`]; this stays the one implementation for
/// callers that have no memory to read and never applies the demand boost.
pub(crate) fn search_hybrid_value(
    db: &Arc<Db>,
    query: &str,
    limit: u32,
    mode: SearchMode,
    filters: &SearchFilters,
) -> Result<Value> {
    let settings = load_rag_state(db)?;
    let searcher = hybrid_searcher(db, &settings)?;
    let result = searcher.search(query, limit, mode, filters, None)?;
    Ok(hybrid_result_value(&result))
}

/// One active demand's decayed weight and its `(type, value)` subject filters.
struct DemandWeight {
    weight: f64,
    subjects: Vec<(String, String)>,
}

/// The lowercase label set one hit can be matched against.
struct HitLabels {
    category: Option<String>,
    tags: Vec<String>,
    primary_type: String,
    item_id: String,
}

impl HitLabels {
    /// Pre-lowercase the hit's mappable fields once per hit.
    fn new(hit: &HybridHit) -> Self {
        Self {
            category: hit.category.as_deref().map(cleaned_label),
            tags: hit.tags.iter().map(|tag| cleaned_label(tag)).collect(),
            primary_type: cleaned_label(hit.primary_type.as_str()),
            item_id: cleaned_label(&hit.item_id.to_string()),
        }
    }

    /// Whether any of the demand's subjects names this hit.
    fn matches(&self, subjects: &[(String, String)]) -> bool {
        subjects
            .iter()
            .any(|(subject_type, value)| match subject_type.as_str() {
                "category" => self.category.as_deref() == Some(value.as_str()),
                "tag" => self.tags.iter().any(|tag| tag == value),
                "primary_type" => self.primary_type == *value,
                "item" => self.item_id == *value,
                // source / source_kind / source_app / storage_mode / mime_type and
                // every other (or future) type simply do not match in this version.
                _ => false,
            })
    }
}

/// Apply the optional memory-demand boost to one fused result.
///
/// `demands` is the `memory_demands` payload. Only `status == "active"` entries
/// are considered (candidate/archived/rejected are ignored); a demand's weight
/// is the largest finite `windows[].decayed_score`, normalised against the
/// strongest demand so every weight lands in `(0, 1]`. Each hit then takes the
/// strongest weight among the demands it matches and is multiplied by
/// `1 + boost * weight`; the final order is the searcher's own
/// `score DESC, updated_at DESC, chunk_id ASC` comparator.
///
/// This is a pure, deterministic step: no clock, randomness, I/O or event
/// recording, and `boost <= 0` returns before touching the result (so the
/// default configuration is bit-for-bit unchanged). Every other field of the
/// result, including the wire payload built from it, is left alone.
pub(crate) fn apply_memory_demand_boost(
    result: &mut HybridSearchResult,
    demands: &Value,
    boost: f64,
) {
    if boost <= 0.0 || !boost.is_finite() {
        return;
    }
    let Some(items) = demands.get("demands").and_then(Value::as_array) else {
        return;
    };
    let mut weighted: Vec<DemandWeight> = Vec::new();
    for item in items {
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .map_or_else(String::new, cleaned_label);
        if status != "active" {
            continue;
        }
        let weight = demand_decayed_score(item);
        if weight <= 0.0 {
            continue;
        }
        let subjects = demand_subjects(item);
        if subjects.is_empty() {
            continue;
        }
        weighted.push(DemandWeight { weight, subjects });
    }
    let maximum = weighted
        .iter()
        .map(|demand| demand.weight)
        .fold(0.0_f64, f64::max);
    if maximum <= 0.0 {
        return;
    }
    let mut changed = false;
    for hit in &mut result.hits {
        let labels = HitLabels::new(hit);
        let mut matched = 0.0_f64;
        for demand in &weighted {
            let weight = demand.weight / maximum;
            if weight > matched && labels.matches(&demand.subjects) {
                matched = weight;
            }
        }
        if matched > 0.0 {
            hit.score *= 1.0 + boost * matched;
            changed = true;
        }
    }
    if !changed {
        return;
    }
    // The exact comparator `HybridSearcher::fuse` uses after fusion.
    result.hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.chunk_id.cmp(&right.chunk_id))
    });
}

/// The largest finite `decayed_score` over one demand's windows (`<= 0` when
/// none is usable).
fn demand_decayed_score(item: &Value) -> f64 {
    item.get("windows")
        .and_then(Value::as_array)
        .map(|windows| {
            windows
                .iter()
                .filter_map(|window| window.get("decayed_score").and_then(Value::as_f64))
                .filter(|score| score.is_finite())
                .fold(0.0_f64, f64::max)
        })
        .unwrap_or(0.0)
}

/// The demand's `{type, value}` filters, trimmed and ASCII-lowercased.
///
/// A `subject` array is the DTO's shape; a single object is tolerated because
/// the comparison itself is defined on one filter.
fn demand_subjects(item: &Value) -> Vec<(String, String)> {
    let filters: Vec<&Value> = match item.get("subject") {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(object) if object.is_object() => vec![object],
        _ => return Vec::new(),
    };
    filters
        .iter()
        .filter_map(|filter| {
            let subject_type = filter
                .get("type")
                .and_then(Value::as_str)
                .map(cleaned_label)?;
            let value = filter
                .get("value")
                .and_then(Value::as_str)
                .map(cleaned_label)?;
            (!value.is_empty()).then_some((subject_type, value))
        })
        .collect()
}

/// Trim and ASCII-lowercase one label before comparison.
fn cleaned_label(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// Answer one question over one database and return the wire payload.
///
/// Shared by [`IwCore::ask`] and the agent `InfoPort` adapter. The answer keeps
/// the full `RagAnswer` shape (including citations) so tool handlers only need
/// to subset it, and the deterministic plan gets the same evidence/citation
/// structure as the non-agent answer path.
pub(crate) fn ask_value(
    db: &Arc<Db>,
    secrets: &SecretFile,
    question: &str,
    limit: u32,
    mode: AnswerMode,
    filters: &SearchFilters,
    ui_locale: Locale,
) -> Result<Value> {
    let settings = load_rag_state(db)?;
    let ai_output_language = crate::locale::load_ai_output_language(db)?;
    let searcher = hybrid_searcher(db, &settings)?;
    let provider = active_chat_provider(secrets, &settings)?;
    let service = AnswerService::new(searcher, provider, settings)
        .with_language(ai_output_language, ui_locale);
    let answer = service.ask(question, limit, mode, filters)?;
    Ok(rag_answer_value(&answer))
}

/// Build the retrieval searcher from the persisted settings.
///
/// Fusion, candidate windows and the three post-fusion rerank knobs all come
/// from `rag_settings`, so retrieval and answers always share one configuration.
fn hybrid_searcher(db: &Arc<Db>, settings: &RagSettings) -> Result<HybridSearcher> {
    let embedder = build_optional_embedder(db, settings);
    HybridSearcher::with_config_and_rerank(
        Arc::clone(db),
        embedder,
        settings.rrf_k,
        settings.fts_candidate_limit,
        settings.vector_candidate_limit,
        RerankConfig {
            recency_half_life_days: settings.recency_half_life_days,
            label_boost: settings.label_boost,
            vector_min_similarity: settings.vector_min_similarity,
        },
    )
}

/// One validated read-only discovery/probe descriptor.
///
/// Deliberately has no `Debug`, `Clone` or `Serialize`: `api_key` may hold a
/// plaintext credential for the lifetime of this single call only.
struct DraftConnection {
    provider: String,
    model: String,
    base_url: String,
    api_key_env: String,
    reasoning_effort: ReasoningEffort,
    api_key: Option<String>,
}

/// The offline/draft failure shape: `llm_unavailable` with a field detail.
fn offline_draft_error(field: &str, message: &str) -> IwError {
    IwError::new(ErrorCode::LlmUnavailable, message).with_detail("field", field)
}

/// The DTO kind of one already-validated wire provider name.
///
/// Discovery and probing reject an unknown provider themselves, so a name that
/// reaches this point is always one of the three stable tokens; the fallback is
/// an internal contract error, never user input.
fn model_provider_kind(raw: &str) -> Result<ModelProviderKind> {
    ProviderKind::from_wire(raw)
        .map(ModelProviderKind::from)
        .ok_or_else(|| IwError::internal("the model payload names an unknown provider"))
}

/// Build the configured embedding provider, degrading to `None` on build errors.
///
/// The built-in ONNX models live at `<data>/models/embeddings`; the data root is
/// derived from the open database path (`<data>/infoworld.db`), so the free
/// retrieval/answer helpers do not need a back-reference to `IwCore`.
fn build_optional_embedder(db: &Db, settings: &RagSettings) -> Option<Arc<dyn EmbeddingProvider>> {
    let models_root = db.path().parent().map(|root| {
        root.join("models")
            .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR)
    });
    match models_root {
        Some(root) => {
            inflow_rag::build_embedding_provider_with_models(&settings.embedding, Some(&root)).ok()
        }
        None => inflow_rag::build_embedding_provider(&settings.embedding).ok(),
    }
}

/// Build the configured embedding provider against the controlled model root.
///
/// Shared by [`IwCore::embedder`](crate::core::IwCore::embedder) and
/// [`semantic_entity_search_value`], so a search invoked through the agent
/// `InfoPort` uses the exact same provider construction as the facade. Only the
/// built-in ONNX provider reads the root; remote and hashing providers ignore
/// it.
pub(crate) fn build_embedder_with_root(
    settings: &EmbeddingSettings,
    models_root: &Path,
) -> Result<Arc<dyn EmbeddingProvider>> {
    if settings.provider == EmbeddingProviderKind::BuiltinOnnx {
        return inflow_rag::build_embedding_provider_with_models(settings, Some(models_root));
    }
    inflow_rag::build_embedding_provider(settings)
}

/// Semantic search over the pipeline entity vectors (categories/tags/narratives).
///
/// This is the free-function body of
/// [`IwCore::semantic_entity_search`], shared with the agent `InfoPort` adapter
/// so both return the identical payload. It only reads the configured embedding
/// provider and the persisted entity vectors: no write, no pipeline run and no
/// chat model call.
///
/// # Errors
///
/// `validation_error` for an unknown kind or limit, `invalid_query` for a
/// blank query, `embedding_unavailable` when the configured provider is not
/// installed, plus provider/storage failures.
pub(crate) fn semantic_entity_search_value(
    db: &Db,
    embedding_models_root: &Path,
    query: &str,
    kind: &str,
    limit: u32,
) -> Result<Value> {
    let kind = inflow_storage::entity_vectors::EntityKind::parse(kind)?;
    let settings = load_rag_state(db)?;
    let embedder = build_embedder_with_root(&settings.embedding, embedding_models_root)?;
    if !embedder.available() {
        return Err(IwError::new(
            ErrorCode::EmbeddingUnavailable,
            "the embedding provider for semantic entity search is unavailable",
        )
        .with_detail("provider", embedder.provider_id().to_owned()));
    }
    let hits =
        inflow_storage::entity_vectors::search_entities(db, embedder.as_ref(), query, kind, limit)?;
    let total = inflow_storage::entity_vectors::live_entity_count(db, embedder.as_ref(), kind)?;
    let hits = db.read(|connection| {
        // One bounded set of batched counts for the whole page instead of one
        // `json_each(items.tags_json)` scan per hit.
        let counts = match kind {
            inflow_storage::entity_vectors::EntityKind::Category
            | inflow_storage::entity_vectors::EntityKind::Tag => {
                let keys: Vec<String> = hits.iter().map(|hit| hit.key.clone()).collect();
                inflow_storage::entity_vectors::usage_counts(connection, kind, &keys)?
            }
            inflow_storage::entity_vectors::EntityKind::Narrative => {
                std::collections::BTreeMap::new()
            }
        };
        let mut out = Vec::with_capacity(hits.len());
        for hit in hits {
            let (title, summary, item_count) = match kind {
                inflow_storage::entity_vectors::EntityKind::Category
                | inflow_storage::entity_vectors::EntityKind::Tag => (
                    Some(hit.key.clone()),
                    None,
                    counts.get(&hit.key).copied().unwrap_or(0),
                ),
                inflow_storage::entity_vectors::EntityKind::Narrative => {
                    let Some(narrative) = inflow_pipeline::store::narrative(connection, &hit.key)?
                    else {
                        continue;
                    };
                    (
                        Some(narrative.title.clone()),
                        Some(narrative.summary.clone()),
                        narrative.item_ids.len() as u64,
                    )
                }
            };
            // A label no visible item uses any more is stale derived data:
            // the vector row survives a rename or a delete, the entity does not.
            if item_count == 0
                && !matches!(kind, inflow_storage::entity_vectors::EntityKind::Narrative)
            {
                continue;
            }
            out.push(json!({
                "kind": kind.as_str(),
                "key": hit.key,
                "score": hit.score,
                "title": title,
                "summary": summary,
                "item_count": item_count,
            }));
        }
        Ok(out)
    })?;
    Ok(json!({
        "query": query,
        "kind": kind.as_str(),
        "provider_id": embedder.provider_id(),
        "model": embedder.model(),
        "dimensions": embedder.dimensions(),
        "total": total,
        "hits": hits,
        "degraded": false,
        "degraded_reason": Option::<String>::None,
    }))
}

/// Reject keys outside the allowed set without echoing any value.
fn reject_unknown_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    let mut unknown: Vec<String> = map
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .cloned()
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort();
    Err(
        IwError::validation("settings", "unknown model setting").with_detail(
            "unknown",
            Value::Array(unknown.into_iter().map(Value::String).collect()),
        ),
    )
}

/// Decode the provider array while inheriting hidden sampling knobs.
///
/// Non-object entries are passed through unchanged so the strict provider
/// decoder reports them with the `provider` field exactly like `inflow-rag` does.
fn providers_patch_with_inheritance(raw: &[Value], current: &RagSettings) -> Vec<Value> {
    let mut providers = Vec::with_capacity(raw.len());
    for item in raw {
        let Value::Object(mut entry) = item.clone() else {
            providers.push(item.clone());
            continue;
        };
        if let Some(saved) = entry
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| current.provider_by_id(id))
        {
            for (name, value) in [
                ("temperature", json!(saved.temperature)),
                ("max_tokens", json!(saved.max_tokens)),
                ("timeout_seconds", json!(saved.timeout_seconds)),
                (
                    "reasoning_effort",
                    Value::String(saved.reasoning_effort.as_str().to_owned()),
                ),
                ("vision_enabled", Value::Bool(saved.vision_enabled)),
            ] {
                entry.entry(name.to_owned()).or_insert(value);
            }
        }
        providers.push(Value::Object(entry));
    }
    providers
}

/// The complete embedding-generation status payload (Python field semantics).
fn vector_status_value(db: &Db, embedder: Option<&dyn EmbeddingProvider>) -> Result<Value> {
    let status = vectors::status(db)?;
    let remote = embedder.is_some_and(|provider| provider.is_remote());
    let progress = vectors::progress_for(db, remote)?;
    let chunk_generation = db.read(index::active_generation)?;
    let provider_available = embedder.is_some_and(|provider| provider.available());
    let configured = embedder.is_some();

    let (provider_id, model, dimensions) = match embedder {
        Some(provider) => (
            provider.provider_id().to_owned(),
            provider.model().to_owned(),
            provider.dimensions(),
        ),
        None => (String::new(), String::new(), 0),
    };
    let identity_matches = status.generation > 0
        && embedder.is_some_and(|provider| {
            status.provider_id == provider.provider_id()
                && status.model == provider.model()
                && status.dimensions == provider.dimensions()
        });
    let (reported_provider, reported_model, reported_dimensions) = if status.generation > 0 {
        (status.provider_id, status.model, status.dimensions)
    } else {
        (provider_id, model, dimensions)
    };
    let status_text = if status.generation <= 0 {
        if configured {
            STATUS_EMPTY
        } else {
            STATUS_DISABLED
        }
    } else {
        status.status.as_str()
    };
    let index_generation = if status.generation > 0 {
        status.index_generation
    } else {
        chunk_generation
    };
    let usable = status.generation > 0
        && status.status == GenerationStatus::Ready
        && status.index_generation == chunk_generation
        && identity_matches
        && provider_available;

    Ok(json!({
        "generation": status.generation,
        "index_generation": index_generation,
        "provider_id": reported_provider,
        "model": reported_model,
        "dimensions": reported_dimensions,
        "status": status_text,
        "chunk_count": status.chunk_count,
        "expected_chunk_count": progress.expected_chunk_count,
        "pending_chunks": progress.pending_chunks,
        "usable": usable,
        "provider_available": provider_available,
        "last_error": status.last_error,
    }))
}

/// The `embedding` block of `rag_settings` as the settings page DTO.
fn embedding_settings_view(settings: &RagSettings) -> EmbeddingSettingsView {
    EmbeddingSettingsView {
        provider: settings.embedding.provider.as_str().to_owned(),
        model: settings.embedding.model.clone(),
        dimensions: settings.embedding.dimensions,
        base_url: settings.embedding.base_url.clone(),
        api_key_env: settings.embedding.api_key_env.clone(),
        device: settings.embedding.device.as_str().to_owned(),
    }
}

/// The runtime accelerator state for the settings page.
///
/// This never loads the ONNX session: before the first embedding call the
/// provider reports `active_device = null`, after a fallback it reports `cpu`
/// with a short reason.
fn embedding_runtime(
    settings: &RagSettings,
    embedder: Option<&dyn EmbeddingProvider>,
) -> EmbeddingRuntimeStatus {
    let requested_device = settings.embedding.device.as_str().to_owned();
    let report = embedder.and_then(EmbeddingProvider::device_report);
    match report {
        Some(report) => EmbeddingRuntimeStatus {
            requested_device,
            active_device: report.active.map(str::to_owned),
            fallback_reason: report.detail,
        },
        None => EmbeddingRuntimeStatus {
            requested_device,
            active_device: None,
            fallback_reason: None,
        },
    }
}

/// The `embedding` block of `rag_status`.
fn embedding_payload(embedder: Option<&dyn EmbeddingProvider>) -> Value {
    match embedder {
        Some(provider) => json!({
            "provider": provider.provider_id(),
            "model": provider.model(),
            "dimensions": provider.dimensions(),
            "available": provider.available(),
        }),
        None => json!({
            "provider": Value::Null,
            "model": Value::Null,
            "dimensions": Value::Null,
            "available": false,
        }),
    }
}

/// The `HybridSearchResult.to_dict()` shape.
fn hybrid_result_value(result: &HybridSearchResult) -> Value {
    json!({
        "query": result.query,
        "mode": result.mode.as_str(),
        "hits": result.hits.iter().map(hybrid_hit_value).collect::<Vec<Value>>(),
        "count": result.hits.len(),
        "degraded": result.degraded,
        "degraded_reason": result.degraded_reason,
        "vector": result.vector,
        "channels": &result.channels,
    })
}

/// One fused hit with every field of the Python `HybridHit.to_dict()`.
fn hybrid_hit_value(hit: &HybridHit) -> Value {
    json!({
        "item_id": hit.item_id.to_string(),
        "document_id": hit.document_id.to_string(),
        "chunk_id": hit.chunk_id.to_string(),
        "title": hit.title,
        "primary_type": hit.primary_type.as_str(),
        "category": hit.category,
        "tags": hit.tags,
        "snippet": hit.snippet,
        "content": hit.content,
        "score": hit.score,
        "updated_at": hit.updated_at.to_rfc3339_opts(SecondsFormat::Micros, false),
        "source_locator": hit.source_locator,
        "cloud_policy": hit.cloud_policy.as_str(),
        "security_level": hit.security_level.as_str(),
        "fts_rank": hit.fts_rank,
        "vector_rank": hit.vector_rank,
        "vector_similarity": hit.vector_similarity,
    })
}

/// One citation with every field of the Python `AnswerCitation.to_dict()`.
fn citation_value(citation: &AnswerCitation) -> Value {
    json!({
        "index": citation.index,
        "item_id": citation.item_id.to_string(),
        "document_id": citation.document_id.to_string(),
        "chunk_id": citation.chunk_id.to_string(),
        "title": citation.title,
        "source_locator": citation.source_locator,
        "snippet": citation.snippet,
    })
}

/// The `RagAnswer.to_dict()` shape.
fn rag_answer_value(answer: &RagAnswer) -> Value {
    let citations: Vec<Value> = answer.citations.iter().map(citation_value).collect();
    let evidence: Vec<Value> = answer.evidence.iter().cloned().map(Value::Object).collect();
    json!({
        "status": answer.status.as_str(),
        "mode": answer.mode,
        "answer": answer.answer,
        "citations": citations,
        "evidence": evidence,
        "grounded": answer.grounded,
        "degraded": answer.degraded,
        "degraded_reason": answer.degraded_reason,
        "model": answer.model,
        "context_chars": answer.context_chars,
        "truncated": answer.truncated,
        "excluded_cloud_items": answer.excluded_cloud_items,
        "citation_warnings": answer.citation_warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_testkit::TempDataDir;

    fn settings(providers: Value, active_provider: &str) -> RagSettings {
        RagSettings::from_value(&json!({
            "providers": providers,
            "active_provider": active_provider,
        }))
        .expect("valid test settings")
    }

    fn test_secrets(dir: &TempDataDir) -> SecretFile {
        SecretFile::new(dir.join("secrets.json"))
    }

    #[test]
    fn the_provider_patch_inherits_the_reasoning_effort_by_id() {
        let current = settings(providers(), "alpha");
        // A save from an older client omits the field entirely: the saved level
        // is re-inserted before the strict decoder runs.
        let inherited = providers_patch_with_inheritance(
            &[json!({"id": "alpha", "kind": "openai_compatible", "model": "active-model"})],
            &current,
        );
        assert_eq!(inherited[0]["reasoning_effort"], json!("high"));
        assert_eq!(
            inherited[0]["temperature"],
            json!(current.providers[0].temperature)
        );
        assert_eq!(
            inherited[0]["max_tokens"],
            json!(current.providers[0].max_tokens)
        );
        assert_eq!(
            inherited[0]["timeout_seconds"],
            json!(current.providers[0].timeout_seconds)
        );

        // An explicit value always wins over inheritance.
        let explicit = providers_patch_with_inheritance(
            &[json!({
                "id": "alpha",
                "kind": "openai_compatible",
                "model": "active-model",
                "reasoning_effort": "low"
            })],
            &current,
        );
        assert_eq!(explicit[0]["reasoning_effort"], json!("low"));

        // A brand-new provider inherits nothing and decodes to the default.
        let created = providers_patch_with_inheritance(
            &[json!({"id": "fresh", "kind": "ollama", "model": "m"})],
            &current,
        );
        assert!(created[0].get("reasoning_effort").is_none());
        let decoded = RagSettings::from_value(&json!({
            "providers": created,
            "active_provider": "fresh",
        }))
        .expect("a new provider decodes without the field");
        assert_eq!(decoded.providers[0].reasoning_effort, ReasoningEffort::Auto);

        // Malformed entries still fall through to the strict decoder, which is
        // what reports them with the documented field name.
        let malformed = providers_patch_with_inheritance(&[json!("not a provider")], &current);
        assert_eq!(malformed, vec![json!("not a provider")]);
    }

    fn providers() -> Value {
        json!([
            {
                "id": "alpha",
                "label": "Alpha",
                "kind": "openai_compatible",
                "model": "active-model",
                "enabled_models": ["active-model", "pipeline-model"],
                "base_url": "http://127.0.0.1:9/v1",
                "api_key_env": "",
                "reasoning_effort": "high"
            },
            {
                "id": "local",
                "label": "Local",
                "kind": "ollama",
                "model": "local-model",
                "base_url": "http://127.0.0.1:9",
                "api_key_env": ""
            }
        ])
    }

    #[test]
    fn pipeline_chat_provider_prefers_the_selection_and_degrades_to_the_active_model() {
        let dir = TempDataDir::new();
        let secrets = test_secrets(&dir);
        let settings = settings(providers(), "alpha");

        // A valid selection builds its own model and reports a remote provider.
        let (provider, remote) =
            pipeline_chat_provider(&secrets, &settings, Some(("alpha", "pipeline-model")))
                .expect("the selected provider builds");
        let provider = provider.expect("a provider instance");
        assert_eq!(provider.model(), "pipeline-model");
        assert!(remote, "a non-Ollama provider is remote");

        // No choice, an unknown provider and an unknown model all fall back to
        // the active Agent model instead of failing the pipeline run.
        for choice in [
            None,
            Some(("missing", "pipeline-model")),
            Some(("alpha", "missing-model")),
        ] {
            let (provider, remote) = pipeline_chat_provider(&secrets, &settings, choice)
                .expect("the fallback provider builds");
            let provider = provider.expect("the active provider");
            assert_eq!(provider.model(), "active-model");
            assert!(remote);
        }

        // A local Ollama selection is not remote, so cloud-gated stages keep
        // their local-only policy.
        let (provider, remote) =
            pipeline_chat_provider(&secrets, &settings, Some(("local", "local-model")))
                .expect("the local provider builds");
        assert!(provider.is_some());
        assert!(!remote);

        // No saved provider at all means no chat provider, never a fake one.
        let (provider, remote) = pipeline_chat_provider(
            &secrets,
            &RagSettings::default(),
            Some(("alpha", "pipeline-model")),
        )
        .expect("offline settings");
        assert!(provider.is_none());
        assert!(!remote);

        // A pipeline-only model replaces only the model name: the reasoning
        // effort (like every other saved knob) keeps the provider's value.
        let alpha = settings
            .provider_by_id("alpha")
            .expect("the alpha provider");
        let llm = pipeline_llm(alpha, "pipeline-model");
        assert_eq!(llm.model, "pipeline-model");
        assert_eq!(llm.reasoning_effort, ReasoningEffort::High);
        assert_eq!(llm.temperature, alpha.temperature);
        assert_eq!(llm.max_tokens, alpha.max_tokens);
        assert_eq!(llm.timeout_seconds, alpha.timeout_seconds);
        let local = settings
            .provider_by_id("local")
            .expect("the local provider");
        assert_eq!(
            pipeline_llm(local, "local-model").reasoning_effort,
            ReasoningEffort::Auto,
            "a provider saved before the field existed stays on auto"
        );
    }

    // ------------------------------------------------------------------
    // Memory-driven retrieval: demand boost (T5.3a)
    // ------------------------------------------------------------------

    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};
    use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
    use inflow_domain::ids::{ChunkId, DocumentId, ItemId};

    use crate::dto::CaptureTextInput;

    /// A fixed lowercase hyphenated UUID for deterministic identifiers.
    fn uuid_text(n: u128) -> String {
        format!("00000000-0000-7000-8000-{n:012x}")
    }

    fn item_id(n: u128) -> ItemId {
        ItemId::parse(&uuid_text(n), "item_id").expect("item id")
    }

    fn chunk_id(n: u128) -> ChunkId {
        ChunkId::parse(&uuid_text(n), "chunk_id").expect("chunk id")
    }

    fn document_id(n: u128) -> DocumentId {
        DocumentId::parse(&uuid_text(n), "document_id").expect("document id")
    }

    fn time(seconds: u32) -> DateTime<Utc> {
        let text = format!("2026-01-01T00:00:{seconds:02}Z");
        text.parse().expect("timestamp")
    }

    fn hit(
        item: u128,
        chunk: u128,
        score: f64,
        category: Option<&str>,
        tags: &[&str],
        updated_at: DateTime<Utc>,
    ) -> HybridHit {
        HybridHit {
            item_id: item_id(item),
            document_id: document_id(item),
            chunk_id: chunk_id(chunk),
            title: format!("hit-{item}"),
            primary_type: ItemType::Note,
            category: category.map(str::to_owned),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            snippet: String::new(),
            content: String::new(),
            score,
            updated_at,
            source_locator: None,
            cloud_policy: CloudPolicy::LocalOnly,
            security_level: SecurityLevel::Normal,
            fts_rank: Some(1),
            vector_rank: None,
            vector_similarity: None,
        }
    }

    fn result_with(hits: Vec<HybridHit>) -> HybridSearchResult {
        HybridSearchResult {
            query: "budget".to_owned(),
            mode: SearchMode::Fts,
            hits,
            degraded: true,
            degraded_reason: Some("vector_disabled".to_owned()),
            vector: json!({"status": "disabled", "usable": false}),
            channels: BTreeMap::from([("fts".to_owned(), 2)]),
        }
    }

    fn window(score: Value) -> Value {
        json!({"window_days": 7, "decayed_score": score})
    }

    fn demand(status: &str, subjects: Value, windows: Value) -> Value {
        json!({
            "entry_id": "entry-1",
            "kind": "demand",
            "status": status,
            "subject": subjects,
            "windows": windows,
        })
    }

    fn active(subjects: Value, windows: Value) -> Value {
        demand("active", subjects, windows)
    }

    fn fixture_demands(subject_type: &str, value: &str, score: f64) -> Value {
        json!({"demands": [active(
            json!([{"type": subject_type, "value": value}]),
            json!([window(json!(score))]),
        )]})
    }

    fn score_of(result: &HybridSearchResult, item: u128) -> f64 {
        result
            .hits
            .iter()
            .find(|hit| hit.item_id == item_id(item))
            .expect("the hit exists")
            .score
    }

    fn item_order(result: &HybridSearchResult) -> Vec<u128> {
        result
            .hits
            .iter()
            .map(|hit| {
                let text = hit.item_id.to_string();
                u128::from_str_radix(&text[24..], 16).expect("numeric suffix")
            })
            .collect()
    }

    #[test]
    fn demand_boost_matches_category_tag_primary_type_and_item() {
        let mut unmatched = hit(5, 5, 0.5, Some("Other"), &["other"], time(0));
        unmatched.primary_type = ItemType::Document;
        let mut result = result_with(vec![
            hit(1, 1, 0.5, Some("Work"), &["misc"], time(0)),
            hit(2, 2, 0.5, Some("Misc"), &["Budget"], time(0)),
            hit(3, 3, 0.5, None, &[], time(0)),
            hit(10, 4, 0.5, None, &[], time(0)),
            unmatched,
        ]);
        let demands = json!({"demands": [
            active(json!([{"type": "category", "value": "  WORK "}]), json!([window(json!(1.0))])),
            active(json!([{"type": "tag", "value": "budget"}]), json!([window(json!(1.0))])),
            active(json!([{"type": "primary_type", "value": "Note"}]), json!([window(json!(1.0))])),
            active(
                json!([{"type": "item", "value": uuid_text(10).to_ascii_uppercase()}]),
                json!([window(json!(1.0))]),
            ),
        ]});
        apply_memory_demand_boost(&mut result, &demands, 0.5);

        // Every mapped subject type matches after trim + ASCII lowercase; the
        // strongest (and only) weight normalises to 1, so the multiplier is 1.5.
        for item in [1, 2, 3, 10] {
            assert!(
                (score_of(&result, item) - 0.75).abs() < 1e-12,
                "item {item} must be boosted"
            );
        }
        assert_eq!(score_of(&result, 5), 0.5, "an unmatched hit is untouched");
        assert_eq!(result.hits.len(), 5, "the boost never drops or adds hits");
    }

    #[test]
    fn demand_boost_ignores_non_active_statuses() {
        let mut result = result_with(vec![hit(1, 1, 0.5, Some("Work"), &[], time(0))]);
        let matched = json!([{"type": "category", "value": "work"}]);
        let windows = json!([window(json!(9.0))]);
        let demands = json!({"demands": [
            demand("candidate", matched.clone(), windows.clone()),
            demand("archived", matched.clone(), windows.clone()),
            demand("rejected", matched.clone(), windows.clone()),
            demand("stale", matched.clone(), windows.clone()),
            // Active but without any positive weight: still no boost.
            active(matched, json!([window(json!(0.0)), window(json!(-2.0))])),
        ]});
        let before = result.clone();
        apply_memory_demand_boost(&mut result, &demands, 1.0);
        assert_eq!(
            result, before,
            "candidate / archived / rejected / stale / zero-weight demands never count"
        );
    }

    #[test]
    fn demand_boost_tolerates_empty_and_malformed_payloads() {
        let mut result = result_with(vec![hit(1, 1, 0.5, Some("Work"), &[], time(0))]);
        let before = result.clone();
        for payload in [
            json!({}),
            json!(null),
            json!({"demands": []}),
            json!({"demands": [1, "x", null]}),
            json!({"demands": [{"status": "active"}]}),
            json!({"demands": [active(json!([]), json!([window(json!(1.0))]))]}),
            json!({"demands": [active(
                json!([{"type": 7, "value": true}]),
                json!([window(json!(1.0))]),
            )]}),
            json!({"demands": [active(
                json!([{"type": "source", "value": "text"}]),
                json!([window(json!(1.0))]),
            )]}),
        ] {
            apply_memory_demand_boost(&mut result, &payload, 1.0);
            assert_eq!(result, before, "payload {payload} must be a no-op");
        }
    }

    #[test]
    fn demand_boost_normalises_weights_against_the_strongest_demand() {
        let mut result = result_with(vec![
            hit(1, 1, 0.4, Some("Work"), &[], time(0)),
            hit(2, 2, 0.4, Some("Misc"), &[], time(0)),
        ]);
        let demands = json!({"demands": [
            active(
                json!([{"type": "category", "value": "work"}]),
                json!([window(json!(4.0))]),
            ),
            active(
                json!([{"type": "category", "value": "misc"}]),
                json!([window(json!(1.0))]),
            ),
        ]});
        apply_memory_demand_boost(&mut result, &demands, 1.0);

        // w(work) = 4/4 = 1 -> x2; w(misc) = 1/4 = 0.25 -> x1.25.
        assert!((score_of(&result, 1) - 0.8).abs() < 1e-12);
        assert!((score_of(&result, 2) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn demand_boost_uses_the_strongest_window_and_ignores_unusable_scores() {
        let mut result = result_with(vec![hit(1, 1, 0.4, Some("Work"), &[], time(0))]);
        let demands = json!({"demands": [
            active(
                json!([{"type": "category", "value": "work"}]),
                json!([
                    window(json!(0.0)),
                    window(json!(3.0)),
                    window(json!(1.0)),
                    window(json!("7")),
                    window(json!(-1.0)),
                    json!({"window_days": 30}),
                ]),
            ),
        ]});
        apply_memory_demand_boost(&mut result, &demands, 0.5);
        // The max finite window is 3.0 and it is the only demand, so it
        // normalises to 1 and multiplies by 1.5.
        assert!((score_of(&result, 1) - 0.6).abs() < 1e-12);
    }

    #[test]
    fn demand_boost_resorts_with_the_searcher_comparator() {
        let mut result = result_with(vec![
            // 0.5 x2 = 1.0, chunk 2, base timestamp.
            hit(1, 2, 0.5, Some("Work"), &[], time(0)),
            // Already 1.0, chunk 1, base timestamp.
            hit(2, 1, 1.0, None, &[], time(0)),
            // 0.2 untouched.
            hit(3, 3, 0.2, None, &[], time(1)),
            // 0.5 x2 = 1.0, chunk 9, newest timestamp -> wins the tie.
            hit(4, 9, 0.5, Some("Work"), &[], time(2)),
        ]);
        let before = result.clone();
        let demands = fixture_demands("category", "work", 1.0);
        apply_memory_demand_boost(&mut result, &demands, 1.0);

        // score DESC, then updated_at DESC, then chunk_id ASC.
        assert_eq!(item_order(&result), vec![4, 2, 1, 3]);
        assert_eq!(score_of(&result, 2), 1.0, "an unmatched score stays");
        assert_eq!(score_of(&result, 4), 1.0);
        // The diagnostics are never rewritten by the boost.
        assert_eq!(result.degraded, before.degraded);
        assert_eq!(result.degraded_reason, before.degraded_reason);
        assert_eq!(result.vector, before.vector);
        assert_eq!(result.channels, before.channels);
    }

    #[test]
    fn demand_boost_at_zero_is_bit_for_bit_unchanged() {
        let result = result_with(vec![
            hit(1, 1, 0.5, Some("Work"), &["Budget"], time(0)),
            hit(2, 2, 0.4, None, &[], time(1)),
        ]);
        let demands = fixture_demands("category", "work", 9.0);
        for boost in [0.0, -1.0, f64::NEG_INFINITY, f64::NAN] {
            let mut copy = result.clone();
            apply_memory_demand_boost(&mut copy, &demands, boost);
            assert_eq!(copy, result, "boost {boost} must be a no-op");
        }
    }

    /// Fake read seam for the retrieval wiring: records demand reads and
    /// returns the injected payload (or a scripted error).
    struct FakeMemory {
        demands: Mutex<Result<Value>>,
        calls: Mutex<Vec<(Vec<u32>, u32)>>,
    }

    impl FakeMemory {
        fn new(payload: Value) -> Self {
            Self {
                demands: Mutex::new(Ok(payload)),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn failing(error: IwError) -> Self {
            Self {
                demands: Mutex::new(Err(error)),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(Vec<u32>, u32)> {
            self.calls.lock().expect("demand calls").clone()
        }
    }

    impl MemoryReadPort for FakeMemory {
        fn find(&self, _query: &str, _limit: u32, _offset: u32) -> Result<Value> {
            Ok(json!({"entries": [], "count": 0}))
        }

        fn read(&self, _reference: &str) -> Result<Value> {
            Ok(json!({"current": false}))
        }

        fn demands(&self, windows: &[u32], limit: u32) -> Result<Value> {
            self.calls
                .lock()
                .expect("demand calls")
                .push((windows.to_vec(), limit));
            self.demands.lock().expect("demand result").clone()
        }
    }

    fn capture(core: &IwCore, text: &str, title: &str) -> String {
        core.capture_text(CaptureTextInput {
            text: text.to_owned(),
            title: Some(title.to_owned()),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture the note")
        .item
        .id
    }

    /// The item id of the last (weakest) baseline FTS hit.
    fn weakest_hit(payload: &Value) -> String {
        payload["hits"]
            .as_array()
            .expect("hits")
            .last()
            .expect("at least one hit")["item_id"]
            .as_str()
            .expect("item id")
            .to_owned()
    }

    #[test]
    fn memory_aware_search_skips_the_demand_read_until_the_boost_is_enabled() {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        let captured = capture(&core, "budget alpha plan", "Budget alpha");
        assert!(!captured.is_empty());
        let memory = FakeMemory::new(json!({"demands": []}));
        let db = core.db_handle();
        let filters = SearchFilters::none();
        let base = search_hybrid_value(&db, "budget", 10, SearchMode::Fts, &filters)
            .expect("memory-free search");
        let with_memory = search_hybrid_value_with_memory(
            &db,
            Some(&memory),
            "budget",
            10,
            SearchMode::Fts,
            &filters,
        )
        .expect("memory-aware search");
        assert_eq!(
            with_memory, base,
            "the default configuration is bit-for-bit unchanged"
        );
        assert!(
            memory.calls().is_empty(),
            "no demand is read while the boost is off"
        );

        // Without a seam the result is the same memory-free shape.
        let without_seam =
            search_hybrid_value_with_memory(&db, None, "budget", 10, SearchMode::Fts, &filters)
                .expect("seamless search");
        assert_eq!(without_seam, base);
    }

    #[test]
    fn memory_aware_search_boosts_active_demands_and_swallows_read_failures() {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        capture(&core, "budget alpha plan", "Budget alpha");
        capture(&core, "budget beta plan extra", "Budget beta");
        let db = core.db_handle();
        let filters = SearchFilters::none();
        let baseline = search_hybrid_value(&db, "budget", 10, SearchMode::Fts, &filters)
            .expect("baseline search");
        assert_eq!(baseline["count"], 2, "both notes must be retrievable");
        let target = weakest_hit(&baseline);

        // Default: the boost is off, so the real settings never read memory.
        let off = FakeMemory::new(json!({"demands": []}));
        let unboosted = search_hybrid_value_with_memory(
            &db,
            Some(&off),
            "budget",
            10,
            SearchMode::Fts,
            &filters,
        )
        .expect("unboosted search");
        assert_eq!(unboosted, baseline);
        assert!(off.calls().is_empty());

        core.update_rag_settings(&json!({
            "memory_demand_boost": 1.0,
            "memory_demand_limit": 3
        }))
        .expect("enable the demand boost");
        // The real demand DTO carries title/content; the boost reads neither and
        // they must never reach the retrieval payload.
        let memory = FakeMemory::new(json!({"demands": [{
            "entry_id": "entry-1",
            "kind": "demand",
            "status": "active",
            "title": "demand-title-must-never-leak",
            "content": "demand-content-must-never-leak",
            "subject": [{"type": "item", "value": target}],
            "windows": [window(json!(3.0))],
        }]}));
        let boosted = search_hybrid_value_with_memory(
            &db,
            Some(&memory),
            "budget",
            10,
            SearchMode::Fts,
            &filters,
        )
        .expect("boosted search");

        // The port is asked once, with the memory layer's default windows and
        // the configured limit.
        assert_eq!(memory.calls(), vec![(Vec::new(), 3)]);
        assert_eq!(boosted["count"], baseline["count"]);
        assert_eq!(boosted["degraded"], baseline["degraded"]);
        assert_eq!(boosted["degraded_reason"], baseline["degraded_reason"]);
        assert_eq!(boosted["vector"], baseline["vector"]);
        assert_eq!(boosted["channels"], baseline["channels"]);
        assert_eq!(
            boosted["hits"][0]["item_id"],
            json!(target),
            "the demanded topic is ranked first"
        );
        // Only the score changes; every other hit field is identical.
        let plain_hit = baseline["hits"]
            .as_array()
            .expect("hits")
            .iter()
            .find(|hit| hit["item_id"] == json!(target))
            .expect("the target hit");
        let boosted_hit = &boosted["hits"][0];
        for key in [
            "item_id",
            "document_id",
            "chunk_id",
            "title",
            "primary_type",
            "category",
            "tags",
            "snippet",
            "content",
            "updated_at",
            "source_locator",
            "cloud_policy",
            "security_level",
            "fts_rank",
            "vector_rank",
            "vector_similarity",
        ] {
            assert_eq!(boosted_hit[key], plain_hit[key], "{key} must not change");
        }
        let plain_score = plain_hit["score"].as_f64().expect("score");
        let boosted_score = boosted_hit["score"].as_f64().expect("score");
        assert_eq!(
            boosted_score,
            plain_score * 2.0,
            "one active demand with weight 1 doubles the score"
        );
        let rendered = serde_json::to_string(&boosted).expect("serialise the payload");
        assert!(!rendered.contains("must-never-leak"), "{rendered}");

        // A failed demand read never fails retrieval and leaves the result
        // exactly as the unboosted search.
        let failing = FakeMemory::failing(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            "memory unavailable",
        ));
        let degraded = search_hybrid_value_with_memory(
            &db,
            Some(&failing),
            "budget",
            10,
            SearchMode::Fts,
            &filters,
        )
        .expect("retrieval must not fail on a memory error");
        assert_eq!(degraded, baseline);
        assert_eq!(failing.calls().len(), 1);
    }

    #[test]
    fn iwcore_search_hybrid_wiring_boosts_through_the_memory_port() {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        capture(&core, "budget alpha plan", "Budget alpha");
        capture(&core, "budget beta plan extra", "Budget beta");
        let filters = SearchFilters::none();
        let db = core.db_handle();

        // The real facade at the default weight is the memory-free search.
        let real = core
            .search_hybrid("budget", 10, SearchMode::Fts, &filters)
            .expect("plain facade search");
        let plain = search_hybrid_value(&db, "budget", 10, SearchMode::Fts, &filters)
            .expect("memory-free search");
        assert_eq!(real, plain);

        // With the weight enabled and no demands the real port changes nothing.
        core.update_rag_settings(&json!({"memory_demand_boost": 1.0}))
            .expect("enable the demand boost");
        let real_with_boost = core
            .search_hybrid("budget", 10, SearchMode::Fts, &filters)
            .expect("facade search with the boost enabled");
        assert_eq!(real_with_boost, plain, "an empty demand list is a no-op");

        // The injected port drives the same body the facade runs: the strongest
        // baseline hit is boosted first.
        let target = weakest_hit(&plain);
        let memory = FakeMemory::new(json!({"demands": [active(
            json!([{"type": "item", "value": target}]),
            json!([window(json!(3.0))]),
        )]}));
        let boosted = core
            .search_hybrid_with_memory_for_tests(&memory, "budget", 10, SearchMode::Fts, &filters)
            .expect("wired search");
        assert_eq!(boosted["hits"][0]["item_id"], json!(target));
        assert_eq!(memory.calls(), vec![(Vec::new(), 5)]);
    }
}
