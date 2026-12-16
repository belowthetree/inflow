//! Real `parse_document` job handler and its worker-pass assembly.
//!
//! The handler is the only database-aware part of `inflow-parsing`. It never
//! accepts a caller-supplied path or payload: a job names an item, and the
//! handler resolves that item's persisted source/asset records itself.
//!
//! ## Bytes come from persisted metadata only
//!
//! * `managed` assets are read through the content-addressed
//!   [`ObjectStore`](inflow_storage::objects::ObjectStore) by `object_key`; the
//!   bytes are checked against the recorded SHA-256 and size, so a missing or
//!   damaged object fails instead of silently producing text from other bytes;
//! * `reference` assets are read from the absolute path recorded on that item's
//!   own file source — never from a second item's source and never from the
//!   caller;
//! * inline items, soft-deleted/missing items, secret items and items without a
//!   file asset are stable failures. Error messages never contain a filesystem
//!   path or secret material.
//!
//! ## Parse outside, commit inside one transaction
//!
//! Parsing runs without holding a write transaction. Before committing, the
//! handler re-reads the job and the item **inside** the same [`Db::write`]:
//! a job that is no longer `running` (cancelled or reclaimed) is left untouched,
//! and an item whose `current_revision` no longer matches the job's
//! `subject_revision` fails with `revision_conflict` instead of writing derived
//! data for a stale revision. The canonical document, its `documents_fts` row,
//! the active-generation chunks/FTS, the derived classification, the embedding
//! job and the semantic pipeline job all commit together; no item revision is
//! added and the user-visible title is not rewritten.
//!
//! ## Retry classification
//!
//! Only parser panics (`parse_failed`), transient storage/internal failures and
//! explicit I/O failures are retryable. Unknown/unsupported formats, missing
//! parser dependencies, invalid input, `pdf_no_text`, OCR/ASR "no text" and
//! contract errors are deterministic and fail permanently, so a bad file cannot
//! spin forever in the retry queue.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use inflow_domain::enums::{ActorKind, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode};
use inflow_domain::ids::{DocumentId, ItemId, RevisionId, SnapshotId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Document, Item, JsonMap, Revision, Source};
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::models::{Job, JobListQuery};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository;
use inflow_jobs::worker::{JobFailure, JobHandler, JobResult};
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_storage::snapshots::{self, ItemSnapshot, SnapshotKind, SnapshotRole};
use inflow_storage::vectors::WriteTransaction;
use inflow_storage::watch as watch_store;
use serde_json::Value;

use crate::builtin::build_default_registry_for_locale;
use crate::chunking::TextChunker;
use crate::classification::classify_item;
use crate::contracts::{ParseInput, ParsedDocument};
use crate::pdf_render::PdfiumLibrary;
use crate::registry::ParserRegistry;
use crate::settings::ParsingSettings;

/// Read buffer for a reference source; bounded like the object store's.
const READ_CHUNK: usize = 1024 * 1024;

/// Idempotency-key prefix for explicit user-triggered file re-analysis jobs.
///
/// Unlike normal capture parses, a re-analysis parse re-reads the asset even
/// when the current revision already owns a canonical document, atomically
/// advancing `current_revision` only once fresh parsed output is ready.
pub const REANALYZE_PARSE_KEY_PREFIX: &str = "parse_document:reanalyze:";

/// The real `parse_document` handler.
///
/// Construction brings the structured index up to date, exactly like
/// [`IwCore`](inflow_core::IwCore) does at startup, so the commit can always attach
/// chunks to a ready generation.
pub struct ParseHandler {
    db: Arc<Db>,
    objects: ObjectStore,
    registry: Arc<ParserRegistry>,
    chunker: TextChunker,
}

impl ParseHandler {
    /// Build the handler over the shared database, object store and registry.
    ///
    /// The index generation is brought current before the first job runs; the
    /// chunker is the frozen [`TextChunker`] (algorithm version `1`), so chunks
    /// written by this handler stay searchable by the rest of the application.
    ///
    /// # Errors
    ///
    /// Propagates index-generation read/build failures from `inflow-storage`.
    pub fn try_new(
        db: Arc<Db>,
        objects: ObjectStore,
        registry: Arc<ParserRegistry>,
    ) -> Result<Self> {
        let chunker = TextChunker::new();
        index::ensure_current(&db, &chunker)?;
        Ok(Self {
            db,
            objects,
            registry,
            chunker,
        })
    }

    /// The parser registry this handler uses (mainly for worker assembly tests).
    #[must_use]
    pub fn registry(&self) -> &ParserRegistry {
        &self.registry
    }

    /// Execute one already-claimed parse job.
    fn execute_parse(&self, job: &Job) -> JobResult {
        let Some(item_id) = job.item_id() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "parse job does not name an item subject",
                )
                .with_detail("reason", "missing_item_subject"),
            ));
        };
        let Some(expected_revision) = job.item_revision() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "parse job does not pin an item revision",
                )
                .with_detail("reason", "missing_item_revision"),
            ));
        };

        let snapshot = self.read_snapshot(item_id)?;
        let Some(item) = snapshot.item else {
            return Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_missing"),
            ));
        };
        if item.security_level() == SecurityLevel::Secret {
            return Err(JobFailure::fatal(
                IwError::secret_not_supported("secret items are not parsed in the background")
                    .with_detail("reason", "secret_item"),
            ));
        }
        let force_reparse = job
            .idempotency_key()
            .starts_with(REANALYZE_PARSE_KEY_PREFIX);
        let has_doc_for_current = snapshot
            .documents
            .iter()
            .any(|document| document.revision() == item.current_revision());

        // Idempotency: for normal parse jobs, the current revision already owns
        // its canonical text (for example inline `core.text`), so there is
        // nothing to derive twice. For explicit manual re-analysis jobs
        // (`parse_document:reanalyze:*`), proceed to re-parse the asset and
        // bump the item revision atomically on commit so existing search
        // visibility is never lost while parsing or on parse failure.
        if has_doc_for_current {
            if item.current_revision() != expected_revision {
                return Err(JobFailure::fatal(revision_conflict(
                    item_id,
                    expected_revision,
                )));
            }
            if !force_reparse {
                return self.ensure_derived_jobs(job, item_id, expected_revision);
            }
        }
        let target_revision = if force_reparse && has_doc_for_current {
            expected_revision
                .checked_add(1)
                .ok_or_else(|| JobFailure::fatal(IwError::internal("item revision overflow")))?
        } else {
            expected_revision
        };

        let asset = snapshot
            .assets
            .iter()
            .rev()
            .find(|asset| asset.storage_mode() != StorageMode::Inline)
            .ok_or_else(|| {
                JobFailure::fatal(
                    IwError::new(
                        ErrorCode::InvalidInput,
                        "item has no managed or reference file asset to parse",
                    )
                    .with_detail("reason", "no_source")
                    .with_detail("item_id", item_id.to_string()),
                )
            })?;
        let limit = self.input_limit(&item_id, asset)?;
        let (data, locator) = match asset.storage_mode() {
            StorageMode::Managed => self.read_managed(asset, limit)?,
            StorageMode::Reference => self.read_reference(&snapshot.sources, limit)?,
            StorageMode::Inline => {
                return Err(JobFailure::fatal(
                    IwError::new(
                        ErrorCode::InvalidInput,
                        "inline items are not parsed from external bytes",
                    )
                    .with_detail("reason", "no_source"),
                ))
            }
        };

        let input = self.parse_input(&item_id, asset, data, &locator)?;
        let parsed = self
            .registry
            .parse(&input)
            .map_err(classify_parse_failure)?;

        self.commit(
            job,
            &item,
            expected_revision,
            target_revision,
            force_reparse,
            asset,
            &parsed,
            &locator,
        )
    }

    fn read_snapshot(
        &self,
        item_id: inflow_domain::ids::ItemId,
    ) -> std::result::Result<Snapshot, JobFailure> {
        self.db
            .snapshot(|connection| {
                Ok(Snapshot {
                    item: repositories::get_item(connection, item_id, false)?,
                    sources: repositories::sources_for_item(connection, item_id)?,
                    assets: repositories::assets_for_item(connection, item_id)?,
                    documents: repositories::documents_for_item(connection, item_id)?,
                })
            })
            .map_err(JobFailure::transient)
    }

    /// The parser input byte budget for this asset (documents vs. media).
    fn input_limit(
        &self,
        item_id: &inflow_domain::ids::ItemId,
        asset: &Asset,
    ) -> std::result::Result<usize, JobFailure> {
        let probe = ParseInput::new(
            &item_id.to_string(),
            Vec::new(),
            asset.mime_type(),
            asset.original_name(),
        )
        .map_err(JobFailure::fatal)?;
        Ok(if probe.is_media() {
            self.registry.max_media_input_bytes()
        } else if probe.is_model_3d() {
            self.registry.max_model_input_bytes()
        } else if probe.is_image() {
            self.registry.max_image_input_bytes()
        } else {
            self.registry.max_input_bytes()
        })
    }

    fn parse_input(
        &self,
        item_id: &inflow_domain::ids::ItemId,
        asset: &Asset,
        data: Vec<u8>,
        locator: &str,
    ) -> std::result::Result<ParseInput, JobFailure> {
        let mut metadata = JsonMap::new();
        metadata.insert(
            "storage_mode".to_owned(),
            Value::String(asset.storage_mode().as_str().to_owned()),
        );
        let input = ParseInput::new(
            &item_id.to_string(),
            data,
            asset.mime_type(),
            asset.original_name(),
        )
        .and_then(|input| input.with_asset_id(&asset.id().to_string()))
        .map(|input| {
            input
                .with_source_locator(Some(locator))
                .with_metadata(metadata)
        })
        .map_err(JobFailure::fatal)?;
        Ok(input)
    }

    /// Read a managed asset's bytes and verify them against its metadata.
    fn read_managed(
        &self,
        asset: &Asset,
        limit: usize,
    ) -> std::result::Result<(Vec<u8>, String), JobFailure> {
        let Some(key) = asset.object_key() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::ObjectStoreError,
                    "managed asset has no object key",
                )
                .with_detail("reason", "invalid_object_key"),
            ));
        };
        if !ObjectStore::is_valid_key(key) {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::ObjectStoreError,
                    "managed asset object key is invalid",
                )
                .with_detail("reason", "invalid_object_key"),
            ));
        }
        let expected = usize::try_from(asset.size_bytes()).map_err(|_| input_too_large(limit))?;
        if expected > limit {
            return Err(input_too_large(limit));
        }
        if !self.objects.exists(key) {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::ObjectStoreError,
                    "managed object bytes are missing from the object store",
                )
                .with_detail("reason", "object_missing"),
            ));
        }
        let data = self
            .objects
            .read_bytes(key, expected.saturating_add(1))
            .map_err(JobFailure::transient)?;
        if data.len() != expected {
            return Err(corrupt_object());
        }
        if hex_digest(&Sha256::digest(&data)) != asset.sha256() {
            return Err(corrupt_object());
        }
        Ok((data, format!("object:{key}")))
    }

    /// Read a reference item from the absolute path recorded on its own source.
    fn read_reference(
        &self,
        sources: &[Source],
        limit: usize,
    ) -> std::result::Result<(Vec<u8>, String), JobFailure> {
        let source = sources
            .iter()
            .find(|source| source.kind() == SourceKind::File)
            .ok_or_else(|| {
                JobFailure::fatal(
                    IwError::new(
                        ErrorCode::InvalidInput,
                        "reference item has no recorded file source",
                    )
                    .with_detail("reason", "reference_source_missing"),
                )
            })?;
        let path = Path::new(source.uri());
        if !path.is_absolute() {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "reference source URI is not an absolute recorded path",
                )
                .with_detail("reason", "invalid_source_path"),
            ));
        }
        let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => JobFailure::fatal(filesystem_failure(
                "source file no longer exists",
                "source_not_found",
            )),
            _ => JobFailure::transient(filesystem_failure(
                "source file cannot be inspected",
                "source_unavailable",
            )),
        })?;
        if !metadata.is_file() {
            return Err(JobFailure::fatal(filesystem_failure(
                "source is not a regular file",
                "source_not_regular_file",
            )));
        }
        if metadata.len() > limit as u64 {
            return Err(input_too_large(limit));
        }
        let mut reader = std::fs::File::open(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => JobFailure::fatal(filesystem_failure(
                "source file no longer exists",
                "source_not_found",
            )),
            _ => JobFailure::transient(filesystem_failure(
                "source file could not be read",
                "source_read_failed",
            )),
        })?;
        let mut data = Vec::new();
        let mut buffer = vec![0u8; READ_CHUNK];
        loop {
            let read = reader.read(&mut buffer).map_err(|_| {
                JobFailure::transient(filesystem_failure(
                    "source file could not be read",
                    "source_read_failed",
                ))
            })?;
            if read == 0 {
                break;
            }
            data.extend_from_slice(&buffer[..read]);
            if data.len() > limit {
                return Err(input_too_large(limit));
            }
        }
        let locator = format!("reference:{}", source_file_name(path));
        Ok((data, locator))
    }

    /// Commit the derived document, FTS mirror, chunks and classification.
    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        job: &Job,
        item: &Item,
        expected_revision: u32,
        target_revision: u32,
        force_reparse: bool,
        asset: &Asset,
        parsed: &ParsedDocument,
        locator: &str,
    ) -> JobResult {
        let item_id = item.id();
        let content_hash = hex_digest(&Sha256::digest(parsed.text().as_bytes()));
        let created_at = utc_now();

        // Store derived snapshot bytes in the content-addressed ObjectStore
        // *before* entering the SQLite write transaction (bytes first, row
        // second: a rolled-back or cancelled job never leaves a dangling row).
        let mut staged_snapshots: Vec<ItemSnapshot> = Vec::with_capacity(parsed.snapshots().len());
        for snap in parsed.snapshots() {
            let role = SnapshotRole::parse(snap.role()).map_err(JobFailure::fatal)?;
            let kind = SnapshotKind::parse(snap.kind()).map_err(JobFailure::fatal)?;
            let stored = self
                .objects
                .put_bytes(snap.data())
                .map_err(JobFailure::transient)?;
            let meta_json = serde_json::to_string(snap.metadata()).map_err(|_| {
                JobFailure::fatal(IwError::internal("snapshot metadata cannot be serialized"))
            })?;
            let row = ItemSnapshot::from_parts(
                SnapshotId::new_v7(),
                item_id,
                target_revision,
                role,
                kind,
                stored.key(),
                stored.sha256(),
                snap.mime_type(),
                snap.width(),
                snap.height(),
                stored.size_bytes(),
                &meta_json,
                created_at,
            )
            .map_err(JobFailure::fatal)?;
            staged_snapshots.push(row);
        }

        let outcome = self
            .db
            .write(|transaction| {
                let Some(current) = repository::get(transaction, job.id())? else {
                    return Ok(CommitOutcome::JobNotRunning);
                };
                if current.status() != JobStatus::Running {
                    return Ok(CommitOutcome::JobNotRunning);
                }
                let Some(stored_item) = repositories::get_item(transaction, item_id, false)? else {
                    return Ok(CommitOutcome::ItemMissing);
                };
                if stored_item.current_revision() != expected_revision {
                    return Ok(CommitOutcome::RevisionChanged);
                }
                let existing = repositories::documents_for_item(transaction, item_id)?;
                let has_doc_for_expected = existing
                    .iter()
                    .any(|document| document.revision() == expected_revision);
                if has_doc_for_expected && target_revision == expected_revision {
                    if force_reparse {
                        enqueue_reanalyze_derived_in(
                            transaction,
                            item_id,
                            expected_revision,
                            created_at,
                        )?;
                    } else {
                        enqueue_derived_in(transaction, item_id, created_at)?;
                    }
                    return Ok(CommitOutcome::AlreadyPresent);
                }
                if !has_doc_for_expected && target_revision > expected_revision {
                    return Ok(CommitOutcome::RevisionChanged);
                }

                let previous_latest_hash = existing
                    .iter()
                    .filter(|document| document.revision() < target_revision)
                    .max_by_key(|document| document.revision())
                    .map(|document| document.content_hash().to_owned());
                let is_resync = has_doc_for_expected || previous_latest_hash.is_some();
                let content_changed =
                    previous_latest_hash.as_deref() != Some(content_hash.as_str());

                let classification = classify_item(
                    Some(stored_item.title()),
                    stored_item.primary_type(),
                    asset.mime_type(),
                    Some(asset.original_name()),
                    Some(parsed.text()),
                    Some(SourceKind::File),
                );
                // Preserve user/pipeline category and tags when resyncing or
                // re-analyzing an already-parsed item so parsing never clobbers
                // manual or semantic classification before the pipeline runs.
                let next_category = if is_resync && stored_item.category().is_some() {
                    stored_item.category()
                } else {
                    Some(classification.category)
                };
                let next_tags: Vec<String> = if is_resync && !stored_item.tags().is_empty() {
                    stored_item.tags().to_vec()
                } else {
                    classification.tags
                };

                if target_revision > expected_revision {
                    let updated_item = Item::from_parts(
                        stored_item.id(),
                        stored_item.title(),
                        stored_item.primary_type(),
                        stored_item.security_level(),
                        stored_item.cloud_policy(),
                        target_revision,
                        stored_item.created_at(),
                        created_at,
                        stored_item.summary(),
                        stored_item.deleted_at(),
                        next_category,
                        &next_tags,
                        stored_item.format().map(|format| format.as_str()),
                    )?;
                    repositories::update_item(transaction, &updated_item)?;
                    let mut details = JsonMap::new();
                    details.insert(
                        "parser_id".to_owned(),
                        Value::String(parsed.parser_id().to_owned()),
                    );
                    details.insert(
                        "parser_version".to_owned(),
                        Value::String(parsed.parser_version().to_owned()),
                    );
                    details.insert(
                        "content_hash".to_owned(),
                        Value::String(content_hash.clone()),
                    );
                    let mut patch = JsonMap::new();
                    patch.insert(
                        "operation".to_owned(),
                        Value::String("reanalyze_parse".to_owned()),
                    );
                    patch.insert("details".to_owned(), Value::Object(details));
                    let rev = Revision::from_parts(
                        RevisionId::new_v7(),
                        item_id,
                        target_revision,
                        patch,
                        ActorKind::User,
                        created_at,
                    )?;
                    repositories::add_revision(transaction, &rev)?;
                }

                let document = Document::from_parts(
                    DocumentId::new_v7(),
                    item_id,
                    target_revision,
                    parsed.text(),
                    parsed.parser_id(),
                    parsed.parser_version(),
                    &content_hash,
                    created_at,
                    parsed.source_locator().or(Some(locator)),
                )?;
                repositories::add_document(transaction, &document, stored_item.title())?;
                let generation = index::active_generation(transaction)?;
                if generation < 1 {
                    return Err(IwError::internal(
                        "no ready index generation is available for parsed chunks",
                    ));
                }
                index::index_document_in_transaction(
                    transaction,
                    &self.chunker,
                    &document,
                    generation,
                )?;
                repositories::update_item_classification(
                    transaction,
                    item_id,
                    next_category,
                    &next_tags,
                    classification.format.map(|format| format.as_str()),
                )?;
                if !staged_snapshots.is_empty() {
                    snapshots::upsert_item_snapshots(transaction, &staged_snapshots)?;
                }
                // The derived embedding and semantic pipeline jobs join the
                // document/chunk commit: parse success and its outbox entries
                // never split. Watch-triggered refreshes obey content-hash and
                // LLM cost-gating rules.
                enqueue_derived_for_job_in(
                    transaction,
                    item_id,
                    job.priority(),
                    content_changed,
                    created_at,
                )?;
                Ok(CommitOutcome::Written)
            })
            .map_err(classify_commit_failure)?;

        match outcome {
            CommitOutcome::Written
            | CommitOutcome::AlreadyPresent
            | CommitOutcome::JobNotRunning => Ok(()),
            CommitOutcome::ItemMissing => Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
            )),
            CommitOutcome::RevisionChanged => Err(JobFailure::fatal(revision_conflict(
                item_id,
                expected_revision,
            ))),
        }
    }

    /// Ensure the current revision has its derived `embed_document` and
    /// `process_pipeline` jobs.
    ///
    /// This is the idempotent-parse path: no derived parse data is written, so
    /// the enqueue runs in its own transaction and re-checks that the job is
    /// still running and that the item revision did not move. A cancelled or
    /// stale job therefore never enqueues work; the idempotency keys make a
    /// repeated pass a no-op.
    fn ensure_derived_jobs(&self, job: &Job, item_id: ItemId, expected_revision: u32) -> JobResult {
        let now = utc_now();
        let outcome = self
            .db
            .write(|transaction| {
                let Some(current) = repository::get(transaction, job.id())? else {
                    return Ok(DerivedEnqueueOutcome::JobNotRunning);
                };
                if current.status() != JobStatus::Running {
                    return Ok(DerivedEnqueueOutcome::JobNotRunning);
                }
                let Some(stored_item) = repositories::get_item(transaction, item_id, false)? else {
                    return Ok(DerivedEnqueueOutcome::ItemMissing);
                };
                if stored_item.current_revision() != expected_revision {
                    return Ok(DerivedEnqueueOutcome::RevisionChanged);
                }
                enqueue_derived_in(transaction, item_id, now)?;
                Ok(DerivedEnqueueOutcome::Enqueued)
            })
            .map_err(classify_commit_failure)?;
        match outcome {
            DerivedEnqueueOutcome::Enqueued | DerivedEnqueueOutcome::JobNotRunning => Ok(()),
            DerivedEnqueueOutcome::ItemMissing => Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
            )),
            DerivedEnqueueOutcome::RevisionChanged => Err(JobFailure::fatal(revision_conflict(
                item_id,
                expected_revision,
            ))),
        }
    }
}

impl JobHandler for ParseHandler {
    fn job_type(&self) -> JobType {
        JobType::ParseDocument
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::ParseDocument {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the parse handler only executes parse_document jobs, not '{}'",
                    job.job_type()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        self.execute_parse(job)
    }
}

/// Build the default ten-parser registry for one explicit worker pass.
///
/// This is [`build_default_registry`] with the ASR scratch directory pinned
/// under `<data>/tmp` (plan §2.5): the production pass must not spool user media
/// into the OS/user temp directory. Only the media plugin is replaced; the
/// registration order, ids, versions and priorities stay exactly the same as the
/// default assembly.
///
/// # Errors
///
/// Propagates the same engine/registration errors as [`build_default_registry`]
/// plus the transcriber construction error.
pub fn build_worker_registry(
    settings: &ParsingSettings,
    scratch_root: &Path,
) -> Result<ParserRegistry> {
    build_worker_registry_for_locale(settings, scratch_root, Locale::ZhCn)
}

/// Build the worker parser registry using `locale` for generated canonical Markdown templates.
pub fn build_worker_registry_for_locale(
    settings: &ParsingSettings,
    scratch_root: &Path,
    locale: Locale,
) -> Result<ParserRegistry> {
    build_default_registry_for_locale(
        settings,
        PdfiumLibrary::discover(),
        Some(scratch_root),
        locale,
    )
}

struct Snapshot {
    item: Option<Item>,
    sources: Vec<Source>,
    assets: Vec<Asset>,
    documents: Vec<Document>,
}

enum CommitOutcome {
    Written,
    AlreadyPresent,
    JobNotRunning,
    ItemMissing,
    RevisionChanged,
}

/// Result of ensuring the idempotent derived jobs for an already parsed item.
enum DerivedEnqueueOutcome {
    Enqueued,
    JobNotRunning,
    ItemMissing,
    RevisionChanged,
}

/// Retryability policy for parser failures (frozen in M3 §2.2).
fn classify_parse_failure(error: IwError) -> JobFailure {
    match error.code() {
        ErrorCode::ParseFailed | ErrorCode::InternalError | ErrorCode::StorageError => {
            JobFailure::transient(error)
        }
        _ => JobFailure::fatal(error),
    }
}

/// Commit failures are storage bugs/recoverable I/O unless explicitly invalid.
fn classify_commit_failure(error: IwError) -> JobFailure {
    match error.code() {
        ErrorCode::StorageError | ErrorCode::InternalError => JobFailure::transient(error),
        _ => JobFailure::fatal(error),
    }
}

fn corrupt_object() -> JobFailure {
    JobFailure::fatal(
        IwError::new(
            ErrorCode::ObjectStoreError,
            "managed object bytes do not match the recorded digest and size",
        )
        .with_detail("reason", "object_corrupt"),
    )
}

fn input_too_large(limit: usize) -> JobFailure {
    JobFailure::fatal(
        IwError::new(
            ErrorCode::InputTooLarge,
            "asset exceeds the parser size limit",
        )
        .with_detail("max_input_bytes", limit),
    )
}

fn filesystem_error(message: &str) -> IwError {
    IwError::new(ErrorCode::FilesystemError, message)
}

fn filesystem_failure(message: &str, reason: &str) -> IwError {
    filesystem_error(message).with_detail("reason", reason)
}

/// Enqueue the derived `embed_document` and `process_pipeline` jobs inside the
/// caller's transaction.
///
/// The default idempotency keys (`embed_document:<item>:r<revision>` and
/// `process_pipeline:<item>:r<revision>`) dedupe jobs that a capture already
/// enqueued for the same revision. The pipeline runs at
/// [`limits::PIPELINE_JOB_PRIORITY`] so it never overtakes parsing/embedding.
/// Enqueue failures are returned to the caller so the parse commit rolls back as
/// one unit.
/// Default minimum cooldown (seconds) between watch-triggered semantic
/// pipeline runs on the same item when `auto_pipeline_mode = "on_meaningful_change"`.
const WATCH_PIPELINE_COOLDOWN_SECONDS: i64 = 120;

/// Decide whether watch-triggered background refreshes should enqueue embedding
/// and/or semantic pipeline jobs, enforcing the canonical-text hash gate and
/// persisted `watch_settings.auto_pipeline_mode`.
pub(crate) fn enqueue_derived_for_job_in(
    transaction: &WriteTransaction<'_>,
    item_id: inflow_domain::ids::ItemId,
    source_job_priority: i32,
    content_changed: bool,
    now: DateTime<Utc>,
) -> Result<()> {
    let is_watch_job = source_job_priority <= limits::WATCH_JOB_PRIORITY;
    if !is_watch_job {
        return enqueue_derived_in(transaction, item_id, now);
    }
    // Canonical-text hash gate: identical extracted text skips both embedding
    // recomputation and cloud LLM calls.
    if !content_changed {
        return Ok(());
    }

    let embed_priority = limits::WATCH_JOB_PRIORITY - 1;
    JobQueue::enqueue_in(
        transaction,
        item_id,
        JobType::EmbedDocument,
        embed_priority,
        limits::DEFAULT_MAX_ATTEMPTS,
        None,
        now,
    )?;

    let mode = read_watch_auto_pipeline_mode(transaction);
    let enqueue_pipeline = match mode.as_str() {
        "local_only" => false,
        "always" => true,
        _ => {
            // `on_meaningful_change`: enforce per-item LLM cooldown.
            let last_pipeline = watch_store::get_watch_target(transaction, item_id)
                .ok()
                .flatten()
                .and_then(|row| row.last_pipeline_at);
            match last_pipeline {
                Some(prev) => (now - prev).num_seconds() >= WATCH_PIPELINE_COOLDOWN_SECONDS,
                None => true,
            }
        }
    };
    if enqueue_pipeline {
        let pipeline_priority = limits::WATCH_JOB_PRIORITY - 2;
        JobQueue::enqueue_in(
            transaction,
            item_id,
            JobType::ProcessPipeline,
            pipeline_priority,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        let _ = watch_store::touch_last_pipeline_at(transaction, item_id, now);
    }
    Ok(())
}

fn read_watch_auto_pipeline_mode(transaction: &WriteTransaction<'_>) -> String {
    let raw: Option<String> = transaction
        .query_row(
            "SELECT value FROM app_metadata WHERE key = 'watch_settings'",
            [],
            |row| row.get(0),
        )
        .ok();
    raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|val| {
            val.get("auto_pipeline_mode")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "on_meaningful_change".to_owned())
}

/// Enqueue fresh `embed_document` and `process_pipeline` jobs for a manual
/// re-analysis pass when the item revision stayed unchanged (for example an
/// unchanged folder directory whose semantic synthesis should still re-run).
///
/// Active (`queued` / `running` / `retry_wait`) jobs of each type are reused
/// rather than duplicated; otherwise a unique `*:reanalyze:*` idempotency key
/// bypasses previously succeeded keys for the same revision.
pub(crate) fn enqueue_reanalyze_derived_in(
    transaction: &WriteTransaction<'_>,
    item_id: inflow_domain::ids::ItemId,
    revision: u32,
    now: DateTime<Utc>,
) -> Result<()> {
    let has_active = |job_type: JobType| -> Result<bool> {
        let jobs = repository::list(
            transaction,
            &JobListQuery {
                status: None,
                item_id: Some(item_id),
                job_type: Some(job_type),
                subject_type: None,
                limit: 20,
                offset: 0,
            },
        )?;
        Ok(jobs.into_iter().any(|job| {
            matches!(
                job.status(),
                JobStatus::Queued | JobStatus::Running | JobStatus::RetryWait
            )
        }))
    };

    if !has_active(JobType::EmbedDocument)? {
        let embed_key = format!(
            "embed_document:reanalyze:{item_id}:r{revision}:{}",
            uuid::Uuid::now_v7()
        );
        JobQueue::enqueue_in(
            transaction,
            item_id,
            JobType::EmbedDocument,
            limits::DERIVED_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&embed_key),
            now,
        )?;
    }

    if !has_active(JobType::ProcessPipeline)? {
        let pipeline_key = format!(
            "process_pipeline:reanalyze:{item_id}:r{revision}:{}",
            uuid::Uuid::now_v7()
        );
        JobQueue::enqueue_in(
            transaction,
            item_id,
            JobType::ProcessPipeline,
            limits::PIPELINE_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&pipeline_key),
            now,
        )?;
    }
    Ok(())
}

fn enqueue_derived_in(
    transaction: &WriteTransaction<'_>,
    item_id: inflow_domain::ids::ItemId,
    now: DateTime<Utc>,
) -> Result<()> {
    JobQueue::enqueue_in(
        transaction,
        item_id,
        JobType::EmbedDocument,
        limits::DERIVED_JOB_PRIORITY,
        limits::DEFAULT_MAX_ATTEMPTS,
        None,
        now,
    )?;
    JobQueue::enqueue_in(
        transaction,
        item_id,
        JobType::ProcessPipeline,
        limits::PIPELINE_JOB_PRIORITY,
        limits::DEFAULT_MAX_ATTEMPTS,
        None,
        now,
    )?;
    Ok(())
}

/// The stable revision-conflict error for a stale parse/embed-enqueue attempt.
fn revision_conflict(item_id: inflow_domain::ids::ItemId, expected_revision: u32) -> IwError {
    IwError::new(
        ErrorCode::RevisionConflict,
        "item revision changed while the parse was in progress",
    )
    .with_detail("item_id", item_id.to_string())
    .with_detail("expected_revision", expected_revision)
}

/// The final path segment of a recorded reference path (safe for diagnostics).
fn source_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "reference".to_owned())
}

/// Lower-case SHA-256 hex digest of `bytes`.
fn hex_digest(digest: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(64);
    for byte in digest {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_policy_separates_transient_from_deterministic_parse_errors() {
        for retryable in [
            ErrorCode::ParseFailed,
            ErrorCode::InternalError,
            ErrorCode::StorageError,
        ] {
            let failure = classify_parse_failure(IwError::new(retryable, "boom"));
            assert!(failure.retryable, "{retryable} must be retryable");
        }
        for fatal in [
            ErrorCode::UnsupportedFormat,
            ErrorCode::ParserDependencyMissing,
            ErrorCode::InvalidInput,
            ErrorCode::PdfNoText,
            ErrorCode::OcrNoText,
            ErrorCode::AsrNoText,
            ErrorCode::TextEncodingError,
            ErrorCode::ParserContractError,
            ErrorCode::InputTooLarge,
            ErrorCode::TextTooLarge,
            ErrorCode::RevisionConflict,
        ] {
            let failure = classify_parse_failure(IwError::new(fatal, "boom"));
            assert!(!failure.retryable, "{fatal} must be fatal");
        }
        let transient: JobFailure = classify_commit_failure(IwError::storage("boom"));
        assert!(transient.retryable);
        let deterministic = classify_commit_failure(IwError::validation("x", "y"));
        assert!(!deterministic.retryable);
    }

    #[test]
    fn locator_and_error_messages_never_echo_the_recorded_path() {
        let path = Path::new("private-folder").join("report.txt");
        assert_eq!(source_file_name(&path), "report.txt");
        let error = filesystem_failure("source file could not be read", "source_read_failed");
        assert!(!error.to_string().contains("private-folder"));
        assert!(!corrupt_object().error.to_string().contains("report.txt"));
        assert!(!input_too_large(5).error.to_string().contains("report.txt"));
    }
}
