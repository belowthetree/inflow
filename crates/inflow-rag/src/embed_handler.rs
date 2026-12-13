//! Real `embed_document` job handler.
//!
//! The handler is database-aware but never accepts a caller-supplied path or
//! payload: a job names an item and pins its revision, and the handler resolves
//! the current document/chunks through storage itself.
//!
//! ## Only the current revision may be written
//!
//! The handler embeds the item's current-revision document and hands the write
//! to [`vectors::index_item_with_guard`]. The write guard runs **inside** the
//! storage write transaction and re-reads both rows there:
//!
//! * the job must still be `running` — a cancelled (or lease-reclaimed) job
//!   yields [`GuardDecision::Skip`], so nothing is deleted or inserted and the
//!   worker's state authority keeps the cancellation visible;
//! * the item's `current_revision` must equal the job's pinned
//!   `subject_revision` — a stale revision aborts the transaction with
//!   `revision_conflict`, so derived vectors for an old revision can never
//!   replace the current ones.
//!
//! Before embedding, the handler also re-reads the item once: an item that is
//! gone, soft-deleted, secret (secret content is excluded from retrieval by
//! design) or already ahead of the job's revision is handled without a write.
//! A missing current document or a document without chunks is an idempotent
//! success — there is simply nothing derived to store.
//!
//! ## Generation identity
//!
//! [`vectors::ensure_current`] makes the active embedding generation current for
//! this provider (it rebuilds when the provider/model/dimensions or the chunk
//! generation changed). If that cannot succeed, the recorded vector-index error
//! decides retryability. The handler never writes into a generation whose
//! recorded provider identity differs from its own embedder.
//!
//! ## Retry classification
//!
//! Temporary model/network/I/O/storage/internal failures are retryable
//! (`embedding_unavailable`, `embedding_provider_error`, `model_http_error`,
//! `filesystem_error`, `storage_error`, `internal_error`, and the
//! `vector_index_generation_changed` race). Invalid input, a stale revision,
//! dimension/configuration errors and a permanently unusable index are fatal, so
//! a deterministic failure cannot spin in the retry queue forever.
//!
//! Core assembly (constructing the provider from `rag_settings` and registering
//! the handler next to the parse handler) belongs to the later core-integration
//! task; this crate only owns the handler.

use std::sync::Arc;

use inflow_domain::enums::{JobStatus, JobType, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository;
use inflow_jobs::worker::{JobFailure, JobHandler, JobResult};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_storage::vectors::{self, Embedder, GuardDecision, WriteTransaction};
use serde_json::Value;

use crate::contracts::EmbeddingProvider;

/// The real `embed_document` handler.
///
/// One instance is shared by every worker thread of a pool, so it only holds the
/// database handle and the (thread-safe) provider.
pub struct EmbedHandler {
    db: Arc<Db>,
    embedder: Arc<dyn EmbeddingProvider>,
}

impl EmbedHandler {
    /// Build the handler over the shared database and embedding provider.
    #[must_use]
    pub fn new(db: Arc<Db>, embedder: Arc<dyn EmbeddingProvider>) -> Self {
        Self { db, embedder }
    }

    fn execute_embed(&self, job: &Job) -> JobResult {
        let Some(item_id) = job.item_id() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "embed job does not name an item subject",
                )
                .with_detail("reason", "missing_item_subject"),
            ));
        };
        let Some(expected_revision) = job.item_revision() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "embed job does not pin an item revision",
                )
                .with_detail("reason", "missing_item_revision"),
            ));
        };
        if !self.embedder.available() {
            return Err(JobFailure::transient(
                IwError::new(
                    ErrorCode::EmbeddingUnavailable,
                    "embedding provider is not available",
                )
                .with_detail("provider", self.embedder.provider_id().to_owned()),
            ));
        }

        // Cheap pre-check so a stale job does not embed an item at all. The
        // authoritative check still happens inside the write transaction.
        let item = match self
            .db
            .read(|connection| repositories::get_item(connection, item_id, false))
        {
            Ok(item) => item,
            Err(error) => return Err(classify_failure(error)),
        };
        let Some(item) = item else {
            // Unknown or soft-deleted item: derived data has nothing to do.
            return Ok(());
        };
        if item.security_level() == SecurityLevel::Secret {
            // Secret content is excluded from the vector index by design.
            return Ok(());
        }
        if item.current_revision() != expected_revision {
            return Err(JobFailure::fatal(revision_conflict_error(
                item_id,
                expected_revision,
                item.current_revision(),
            )));
        }

        let embedder: &dyn Embedder = self.embedder.as_ref();
        let status = match vectors::ensure_current(&self.db, embedder) {
            Ok(status) => status,
            Err(error) => return Err(classify_failure(error)),
        };
        if status.generation <= 0
            || status.provider_id != embedder.provider_id()
            || status.model != embedder.model()
            || status.dimensions != embedder.dimensions()
        {
            if status.generation <= 0 && status.last_error.is_none() {
                // Nothing has been chunked yet, so there is no vector to derive.
                return Ok(());
            }
            return Err(index_failure(status.last_error.as_deref()));
        }

        let job_id = job.id();
        let expected_attempts = job.attempts();
        let guard = move |transaction: &WriteTransaction<'_>| {
            // Runs inside the storage write transaction, after the active
            // generation re-check and before any vector delete/insert.
            let Some(current) = repository::get(transaction, job_id)? else {
                return Ok(GuardDecision::Skip);
            };
            if current.status() != JobStatus::Running || current.attempts() != expected_attempts {
                return Ok(GuardDecision::Skip);
            }
            let Some(current_item) = repositories::get_item(transaction, item_id, false)? else {
                return Ok(GuardDecision::Skip);
            };
            if current_item.current_revision() != expected_revision {
                return Err(revision_conflict_error(
                    item_id,
                    expected_revision,
                    current_item.current_revision(),
                ));
            }
            Ok(GuardDecision::Proceed)
        };
        match vectors::index_item_with_guard(&self.db, embedder, item_id, guard) {
            Ok(_written) => Ok(()),
            Err(error) => Err(classify_failure(error)),
        }
    }
}

impl JobHandler for EmbedHandler {
    fn job_type(&self) -> JobType {
        JobType::EmbedDocument
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::EmbedDocument {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the embed handler only executes embed_document jobs, not '{}'",
                    job.job_type()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        self.execute_embed(job)
    }
}

/// Whether `code` describes a failure that may resolve on a later attempt.
fn is_transient(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::EmbeddingUnavailable
            | ErrorCode::EmbeddingProviderError
            | ErrorCode::ModelHttpError
            | ErrorCode::FilesystemError
            | ErrorCode::StorageError
            | ErrorCode::InternalError
            | ErrorCode::VectorIndexGenerationChanged
    )
}

/// Map an error from storage/embedding onto the job's retry policy.
fn classify_failure(error: IwError) -> JobFailure {
    if is_transient(error.code()) {
        JobFailure::transient(error)
    } else {
        JobFailure::fatal(error)
    }
}

fn revision_conflict_error(item_id: ItemId, expected: u32, actual: u32) -> IwError {
    IwError::new(
        ErrorCode::RevisionConflict,
        "item revision changed while the embed was in progress",
    )
    .with_detail("item_id", item_id.to_string())
    .with_detail("expected_revision", expected)
    .with_detail("actual_revision", actual)
}

/// Failure derived from the vector index's recorded error.
///
/// `EmbeddingIndexStatus::last_error` stores `"{code}: {message}"` of the last
/// failed rebuild; splitting that prefix back into a stable code keeps the
/// handler's retry decision honest instead of blaming every failed rebuild on an
/// unusable index.
fn index_failure(last_error: Option<&str>) -> JobFailure {
    let Some(text) = last_error else {
        return JobFailure::fatal(
            IwError::new(
                ErrorCode::VectorIndexUnavailable,
                "the vector index is not ready for the configured embedding provider",
            )
            .with_detail("reason", "no_generation"),
        );
    };
    let recorded =
        text.split(':').next().map(str::trim).and_then(|code| {
            serde_json::from_value::<ErrorCode>(Value::String(code.to_owned())).ok()
        });
    let code = recorded.unwrap_or(ErrorCode::VectorIndexUnavailable);
    let error = IwError::new(
        code,
        "the vector index could not be brought current for the configured embedding provider",
    )
    .with_detail("reason", text.to_owned());
    if is_transient(code) {
        JobFailure::transient(error)
    } else {
        JobFailure::fatal(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_codes_are_the_temporary_ones() {
        for code in [
            ErrorCode::EmbeddingUnavailable,
            ErrorCode::EmbeddingProviderError,
            ErrorCode::ModelHttpError,
            ErrorCode::FilesystemError,
            ErrorCode::StorageError,
            ErrorCode::InternalError,
            ErrorCode::VectorIndexGenerationChanged,
        ] {
            assert!(is_transient(code), "{code} must be retryable");
        }
        for code in [
            ErrorCode::InvalidInput,
            ErrorCode::RevisionConflict,
            ErrorCode::EmbeddingDimensionMismatch,
            ErrorCode::InvalidEmbeddingDimensions,
            ErrorCode::VectorIndexUnavailable,
            ErrorCode::VectorIndexTooLarge,
            ErrorCode::EmbeddingError,
        ] {
            assert!(!is_transient(code), "{code} must be fatal");
        }
    }

    #[test]
    fn recorded_index_errors_keep_their_retry_policy() {
        let transient = index_failure(Some("embedding_provider_error: provider exploded"));
        assert!(transient.retryable);
        assert_eq!(transient.code(), ErrorCode::EmbeddingProviderError);

        let fatal = index_failure(Some(
            "embedding_dimension_mismatch: embedding dimensions do not match the configured value",
        ));
        assert!(!fatal.retryable);
        assert_eq!(fatal.code(), ErrorCode::EmbeddingDimensionMismatch);

        let unknown = index_failure(Some("not-a-code: boom"));
        assert!(!unknown.retryable);
        assert_eq!(unknown.code(), ErrorCode::VectorIndexUnavailable);
        assert!(!index_failure(None).retryable);
    }

    #[test]
    fn revision_conflicts_carry_the_expected_and_actual_revision() {
        let item_id = ItemId::new_v7();
        let error = revision_conflict_error(item_id, 1, 2);
        assert_eq!(error.code(), ErrorCode::RevisionConflict);
        assert_eq!(error.details()["expected_revision"], 1);
        assert_eq!(error.details()["actual_revision"], 2);
        assert_eq!(error.details()["item_id"], item_id.to_string());
    }
}
