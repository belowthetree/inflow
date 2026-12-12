//! Thin administrative facades over the durable job queue and the structured /
//! vector index.
//!
//! These methods only compose the existing `inflow-jobs` and `inflow-storage`
//! primitives; they own no new persistence rule. They exist so the CLI (and
//! later the desktop task center) can inspect/retry/cancel jobs and administer
//! the two index generations without ever receiving a database handle.
//!
//! Shapes follow the Python `ApplicationAPI` methods:
//!
//! * `list_jobs` → `{jobs, count, limit, offset}` with `item_title`/`item_type`
//!   enriched from one batched item lookup;
//! * `retry_job` / `cancel_job` → one `Job.to_dict()` object;
//! * `index_status` → `{active_generation, chunker_version, status,
//!   document_count, chunk_count}`;
//! * `rebuild_index` → the new chunk-index status (the derived vector index is
//!   brought current best effort, never failing the committed chunk rebuild);
//! * `index_pending_vectors` → `{embedded_chunks, pending_items, vector_index}`.

use std::collections::{HashMap, HashSet};

use inflow_domain::enums::JobStatus;
use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::limits;
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::models::JobListQuery;
use inflow_jobs::queue::JobQueue;
use inflow_storage::index::{self, IndexStatus};
use inflow_storage::{repositories, vectors};
use serde_json::{json, Map, Value};

use crate::agent::job_json;
use crate::core::IwCore;

impl IwCore {
    /// List newest durable jobs with the optional status/item filters.
    ///
    /// Each job is enriched with its item's current title and primary type from
    /// one batched lookup, so a task-center page needs a single call.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown status, a malformed item id or a limit
    /// outside 1–500, plus storage failures.
    pub fn list_jobs(
        &self,
        status: Option<&str>,
        item_id: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Value> {
        let resolved_status = match status {
            Some(value) => Some(JobStatus::parse(value, "status")?),
            None => None,
        };
        let resolved_item = match item_id {
            Some(value) => Some(ItemId::parse(value, "item_id")?),
            None => None,
        };
        let mut query = JobListQuery::default()
            .with_limit(limit)
            .with_offset(offset);
        if let Some(status) = resolved_status {
            query = query.with_status(status);
        }
        if let Some(item_id) = resolved_item {
            query = query.with_item_id(item_id);
        }
        let jobs = JobQueue::new(self.db_handle()).list(&query)?;

        let mut unique: Vec<ItemId> = Vec::new();
        let mut seen: HashSet<ItemId> = HashSet::new();
        for job in &jobs {
            if let Some(item_id) = job.item_id() {
                if seen.insert(item_id) {
                    unique.push(item_id);
                }
            }
        }
        let mut items: HashMap<String, (String, String)> = HashMap::with_capacity(unique.len());
        if !unique.is_empty() {
            let details = self
                .db()
                .read(|connection| repositories::item_details(connection, &unique, false))?;
            for detail in details {
                let item = detail.item();
                items.insert(
                    item.id().to_string(),
                    (
                        item.title().to_owned(),
                        item.primary_type().as_str().to_owned(),
                    ),
                );
            }
        }

        let payloads: Vec<Value> = jobs
            .iter()
            .map(|job| {
                let entry = job.item_id().and_then(|id| items.get(&id.to_string()));
                let (item_title, item_type) = match entry {
                    Some((title, primary_type)) => (
                        Value::String(title.clone()),
                        Value::String(primary_type.clone()),
                    ),
                    None => (Value::Null, Value::Null),
                };
                let base = job_json(job);
                let mut fields = match base {
                    Value::Object(map) => map,
                    other => {
                        let mut map = Map::new();
                        map.insert("job".to_owned(), other);
                        map
                    }
                };
                fields.insert("item_title".to_owned(), item_title);
                fields.insert("item_type".to_owned(), item_type);
                Value::Object(fields)
            })
            .collect();
        Ok(json!({
            "jobs": payloads,
            "count": payloads.len(),
            "limit": limit,
            "offset": offset,
        }))
    }

    /// Load one durable job directly from the queue by id.
    ///
    /// This is the additive facade for MCP `info_job_status --job-id`: the old
    /// path listed the newest 500 jobs and searched that page, so an older job
    /// was invisible even though it exists. The read is a single queue lookup,
    /// never a write, and schema/payload shapes are unchanged.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id and `job_not_found` for an unknown
    /// job, plus storage failures.
    pub fn get_job(&self, job_id: &str) -> Result<Value> {
        let job_id = JobId::parse(job_id, "job_id")?;
        let job = JobQueue::new(self.db_handle()).get(job_id)?;
        Ok(job_json(&job))
    }

    /// Cancel a queued, waiting or running job (idempotent once cancelled).
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `job_not_found` for an unknown
    /// job, `job_state_error` for a terminal job that cannot be cancelled.
    pub fn cancel_job(&self, job_id: &str) -> Result<Value> {
        let job_id = JobId::parse(job_id, "job_id")?;
        let job = JobQueue::new(self.db_handle()).cancel(job_id, utc_now())?;
        Ok(job_json(&job))
    }

    /// Move a failed, cancelled or retry-wait job back to the queue.
    ///
    /// The attempt counter is reset (the Python `retry_job` default), so a job
    /// that exhausted its attempts can run again.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `job_not_found` for an unknown
    /// job, `job_state_error` for a queued/running/succeeded job.
    pub fn retry_job(&self, job_id: &str) -> Result<Value> {
        let job_id = JobId::parse(job_id, "job_id")?;
        let job = JobQueue::new(self.db_handle()).retry(job_id, true, utc_now())?;
        self.notify_worker();
        Ok(job_json(&job))
    }

    /// Delete one durable job row by id.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `job_not_found` for an unknown
    /// job, plus storage failures.
    pub fn delete_job(&self, job_id: &str) -> Result<Value> {
        let job_id = JobId::parse(job_id, "job_id")?;
        JobQueue::new(self.db_handle()).delete(job_id)?;
        Ok(json!({ "job_id": job_id.to_string() }))
    }

    /// Clear all durable job rows across every status.
    ///
    /// # Errors
    ///
    /// `storage_error` when the jobs table cannot be cleared.
    pub fn clear_jobs(&self) -> Result<Value> {
        let cleared_count = JobQueue::new(self.db_handle()).clear_all()?;
        Ok(json!({ "cleared_count": cleared_count }))
    }

    /// The active structured-index generation and its counts.
    ///
    /// # Errors
    ///
    /// `storage_error` when the generation rows/counters cannot be read.
    pub fn index_status(&self) -> Result<Value> {
        let status = index::status(self.db(), limits::CHUNKER_VERSION)?;
        Ok(index_status_value(&status))
    }

    /// Rebuild the chunk index from every canonical document.
    ///
    /// The chunk rebuild is the authoritative part and commits atomically. The
    /// derived vector index is then brought current against the new generation
    /// **best effort**, exactly like the Python service: a provider failure is
    /// recorded on the vector index status instead of failing a chunk rebuild
    /// that already committed.
    ///
    /// # Errors
    ///
    /// Chunker/storage failures from [`index::rebuild`].
    pub fn rebuild_index(&self) -> Result<Value> {
        let status = index::rebuild(self.db(), self.chunker())?;
        self.refresh_derived_vector_index();
        Ok(index_status_value(&status))
    }

    /// Backfill embeddings for items whose current chunks lack vectors.
    ///
    /// `limit` bounds the number of pending items embedded in this call and is
    /// validated to 1–1000 like the Python service. The reported
    /// `pending_items` are capped at 100 entries and describe the state after
    /// the backfill.
    ///
    /// # Errors
    ///
    /// `validation_error` for a limit outside 1–1000, `embedding_unavailable`
    /// when the configured provider cannot embed, plus provider/storage errors.
    pub fn index_pending_vectors(&self, limit: u32) -> Result<Value> {
        if !(1..=1000).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                "limit must be an integer between 1 and 1000",
            )
            .with_detail("max", 1000));
        }
        let settings = crate::rag::load_rag_state(self.db())?;
        let embedder = self.embedder(&settings.embedding)?;
        if !embedder.available() {
            return Err(IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "embedding provider is not available",
            )
            .with_detail("provider", embedder.provider_id()));
        }
        let storage_embedder: &dyn vectors::Embedder = embedder.as_ref();
        let embedded_chunks = vectors::index_pending(self.db(), storage_embedder, limit)?;
        let pending = vectors::pending_items_for(self.db(), limit.min(100), embedder.is_remote())?;
        let pending_items: Vec<String> = pending.iter().map(ToString::to_string).collect();
        let vector_index = self.vector_index_status()?;
        Ok(json!({
            "embedded_chunks": embedded_chunks,
            "pending_items": pending_items,
            "vector_index": vector_index,
        }))
    }

    /// Bring the derived vector index current after a chunk rebuild.
    ///
    /// This is deliberately best effort: the chunk rebuild already committed,
    /// so a missing/unavailable provider must not turn success into failure.
    fn refresh_derived_vector_index(&self) {
        let Ok(settings) = crate::rag::load_rag_state(self.db()) else {
            return;
        };
        let Ok(embedder) = self.embedder(&settings.embedding) else {
            return;
        };
        if !embedder.available() {
            return;
        }
        let storage_embedder: &dyn vectors::Embedder = embedder.as_ref();
        let _ = vectors::ensure_current(self.db(), storage_embedder);
    }
}

/// The Python `IndexStatus.to_dict()` shape (the `stale_reason` diagnostic is
/// surfaced by `rag status`, not by this administration payload).
fn index_status_value(status: &IndexStatus) -> Value {
    json!({
        "active_generation": status.active_generation,
        "chunker_version": status.chunker_version,
        "status": status.status.as_str(),
        "document_count": status.document_count,
        "chunk_count": status.chunk_count,
    })
}
