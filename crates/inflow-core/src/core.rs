//! The use-case facade: text/file capture, aggregate list, search, detail and
//! the explicit background-worker pass.
//!
//! [`IwCore`] owns the resolved data directory, the single shared [`Db`] and the
//! object store; it builds `inflow-parsing`'s [`TextChunker`] for the structured
//! index and the real parse handler for worker passes. UI callers never receive
//! a repository or a connection (plan §9, invariant 16); every persistence step
//! goes through `inflow-storage`.
//!
//! ## Startup order (frozen)
//!
//! [`IwCore::open`] resolves the data directory, **prepares** it (which includes
//! the DACL gate), opens the database and only then brings the structured index
//! up to date. A directory that cannot be restricted fails before any row is
//! written, so a core that cannot keep its data private never starts.
//!
//! ## One transaction per capture
//!
//! `capture_text` writes the item, its source, the document (including
//! `documents_fts`), the active-generation chunks (including `chunks_fts`) and
//! the first revision in a **single** [`Db::write`] transaction, using
//! [`inflow_storage::index::index_document_in_transaction`]. There is deliberately
//! no second transaction and no post-commit indexing step, so a failure at any
//! step leaves no item behind.
//!
//! `capture_file` follows the same rule: a managed file is fully written to the
//! content-addressed object store **first** (a failure may leave an orphan
//! object), and then the item, source, asset, first revision and optional
//! `parse_document` job are committed in one `Db::write`. The reverse order is
//! never allowed: the database must never reference bytes that were not stored.
//!
//! ## Explicit worker pass
//!
//! [`IwCore::process_jobs`] runs ready jobs in the caller's context. Every pass
//! re-loads the persisted parsing settings, the persisted RAG settings and the
//! persisted pipeline settings and rebuilds the default parser registry, the
//! real [`ParseHandler`], the real `EmbedHandler`, the real
//! [`PipelineHandler`](inflow_pipeline::PipelineHandler) and the worker, so a
//! settings change takes effect on the next pass. All handlers are registered
//! together: a parse never needs a second caller to schedule its embedding or
//! pipeline run, and every capture enqueues the semantic pipeline in its own
//! transaction. The ASR scratch directory for that pass is `<data>/tmp`. No
//! thread is started here — the production worker pool belongs to M7.
//!
//! ## RAG wiring
//!
//! Startup opens the per-provider [`SecretFile`] under `<data>/secrets.json`,
//! migrates a version-1 single-provider credential, and brings the embedding
//! generation current. `capture_text` enqueues its `embed_document` job in the
//! same transaction as the item/document/chunks and returns that job id; the
//! job only runs on an explicit pass. The RAG/answer/model use cases live in
//! the private `rag` module over the same private database handle, so no caller
//! receives a connection.
//!
//! ## Reads are aggregate, never N+1
//!
//! `list` and `search` read their children with the batched `*_for_items`
//! queries of `inflow-storage` inside one WAL snapshot; `search` first
//! deduplicates the ranked chunk hits by item while keeping the ranking order.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};

use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemType, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode,
    JOB_TYPE_SPECS,
};
use inflow_domain::ids::{AssetId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Document, Item, ItemDetail, JsonMap, Revision, Source};
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::validate::{
    derive_title, normalize_http_url, normalize_mime_type, normalize_title, parse_uuid, utc_now,
};
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::models::{Job, JobListQuery};
use inflow_jobs::queue::{JobQueue, DEFAULT_LEASE_SECONDS};
use inflow_jobs::repository as job_repo;
use inflow_jobs::worker::{
    HandlerRegistry, JobExecutionHook, JobFailure, JobHandler, JobResult, Worker, WorkerPool,
    WorkerPoolConfig, WorkerWakeup, WORKER_LOCK_NAME,
};
use inflow_memory::{
    MemoryBootstrapHandler, MemoryCleanupHandler, MemoryRebuildHandler, MemoryService,
    MemoryVerifyHandler,
};
use inflow_parsing::{
    build_worker_registry_for_locale, classify_item, load_settings, AnalyzeFolderHandler,
    ParseHandler, TextChunker, REANALYZE_FOLDER_KEY_PREFIX, REANALYZE_PARSE_KEY_PREFIX,
};
use inflow_pipeline::store;
use inflow_pipeline::{PipelineHandler, PipelineRegistry};
use inflow_rag::{load_rag_settings, EmbedHandler, EmbeddingProvider, EmbeddingSettings};
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::paths::{prepare_data_dir, resolve_data_dir, DataDirResolution, DataPaths};
use inflow_storage::repositories::{self, ListQuery};
use inflow_storage::search::{search_chunks, tokenize_search_query};
use inflow_storage::secrets::SecretFile;
use inflow_storage::subscriptions as sub_store;
use inflow_storage::vault::{self, Vault};
use inflow_storage::watch::{
    self as watch_store, UpsertWatchTarget, WatchDriveKind, WatchMode, WatchStatus,
    WatchTargetKind, WatchTargetRecord,
};
use serde_json::Value;

use crate::dto::{
    CaptureFileInput, CaptureFileResult, CaptureSecretInput, CaptureSecretResult, CaptureTextInput,
    CaptureTextResult, CaptureUrlInput, CaptureUrlResult, CategorySummary, DeleteItemResult,
    EmbeddingRebuildProgress, ItemSource, ItemWatchStatus, LibraryItem, ReanalyzeItemResult,
    SetItemWatchModeInput, WatchReconcileResult, WatchRuntimeStatus, WatchSettings,
};
use crate::watch::{
    detect_drive_kind, load_watch_settings, load_watch_settings_in, now_epoch_millis,
    reconcile_targets_once, save_watch_settings, stat_file_meta, FileStatOutcome, PowerMonitor,
    SystemPowerMonitor, WatchJobHook, WatchReconcileStats, WatchService,
};

/// Largest page [`IwCore::list`] accepts (the legacy `list_details` maximum).
const MAX_LIST_LIMIT: u32 = 200;

/// Largest page [`IwCore::search`] accepts (the legacy `search_details` maximum).
const MAX_SEARCH_LIMIT: u32 = 100;

/// How many ranked candidates are read before de-duplicating items.
///
/// One item can contribute several matching chunks, so cutting the raw hits to
/// `limit` would let a single item fill the whole page. The legacy
/// `_search_fts`/`_search_like` read `min(limit * 4, 400)` candidates and only
/// then collapsed documents; this keeps that behaviour (plan §9.6).
const MAX_SEARCH_CANDIDATES: u32 = 400;

/// English fallback title when a note has no meaningful first line.
const UNTITLED_NOTE_EN: &str = "Untitled note";

/// Simplified Chinese fallback title when a note has no meaningful first line.
const UNTITLED_NOTE_ZH: &str = "未命名笔记";

/// Resolve the fallback note title for the active runtime UI locale.
fn untitled_note(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => UNTITLED_NOTE_ZH,
        Locale::En => UNTITLED_NOTE_EN,
    }
}

/// Parser id recorded on every `core.text` document.
const PARSER_ID: &str = "core.text";

/// Parser version recorded on every `core.text` document.
const PARSER_VERSION: &str = "1";

/// Source label the desktop shows for inline text.
const TEXT_SOURCE_LABEL: &str = "手动输入";

/// Source label the desktop shows when no source row exists.
const UNKNOWN_SOURCE_LABEL: &str = "未知来源";

/// File source label when neither the asset nor the path yields a name.
const FILE_SOURCE_LABEL: &str = "本地文件";

/// Folder source label when the path yields no directory name.
const FOLDER_SOURCE_LABEL: &str = "本地文件夹";

/// URL source label when the URI has no host.
const URL_SOURCE_LABEL: &str = "网页链接";

/// Streaming read buffer for hashing a reference file.
const READ_CHUNK: usize = 1024 * 1024;

/// Narrative origin written by the Agent pipeline, and the only origin a
/// deletion is allowed to edit. User-authored narratives keep their membership.
const NARRATIVE_ORIGIN_AGENT: &str = "agent";

/// Narrative status for a machine-written narrative whose membership shrank and
/// therefore needs a rebuild.
const NARRATIVE_STATUS_STALE: &str = "stale";

/// Worker threads the desktop default pool starts.
///
/// One thread mirrors the retired Python scheduler: jobs are sequential, an ASR
/// job cannot be overtaken, and the pool still owns the `jobs.worker` process
/// lock so a second desktop instance cannot process the same database.
const DESKTOP_WORKER_COUNT: u32 = 1;

/// Every real job type the desktop worker executes, filtered from the domain's
/// static [`JOB_TYPE_SPECS`] table (`worker = true` rows, declaration order).
///
/// The table is the single source of truth: a job type is worker-executable
/// exactly when its domain row says so, and a missing handler would persist a
/// non-retryable `unsupported_operation`. [`WorkerHandlers::build`] still
/// matches every [`JobType`] exhaustively, so the compiler also rejects a table
/// entry that has no handler.
fn worker_job_types() -> Vec<JobType> {
    JOB_TYPE_SPECS
        .iter()
        .filter(|spec| spec.worker)
        .map(|spec| spec.job_type)
        .collect()
}

struct RunningWorker {
    // Declare `pool` before `file_lock` so Drop stops worker threads and deletes
    // the SQLite `locks` row before releasing the OS-level exclusive file handle.
    pool: WorkerPool,
    file_lock: Option<WorkerFileLock>,
}

struct WorkerFileLock {
    #[cfg(any(windows, unix))]
    file: std::fs::File,
    prev_owner_id: Option<String>,
}

#[cfg(any(windows, unix))]
fn lock_already_running_error() -> IwError {
    IwError::new(
        ErrorCode::JobStateError,
        "process lock is already held by another owner",
    )
    .with_detail("name", WORKER_LOCK_NAME)
    .with_detail("reason", "already_running")
}

#[cfg(any(windows, unix))]
fn read_prev_owner_id(file: &mut std::fs::File) -> Option<String> {
    use std::io::{Seek, SeekFrom};

    let mut raw = String::new();
    let _ = file.seek(SeekFrom::Start(0));
    let _ = (&*file).take(128).read_to_string(&mut raw);
    raw.lines()
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| parse_uuid(value, "owner_id").ok())
        .map(|uuid| uuid.to_string())
}

impl WorkerFileLock {
    #[cfg(windows)]
    fn acquire(tmp_dir: &Path) -> Result<Option<Self>> {
        use std::fs::{self, OpenOptions};
        use std::os::windows::fs::OpenOptionsExt;

        let _ = fs::create_dir_all(tmp_dir);
        let lock_path = tmp_dir.join("jobs.worker.lock");
        let mut file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                return Err(lock_already_running_error());
            }
            Err(_) => return Ok(None),
        };

        let prev_owner_id = read_prev_owner_id(&mut file);
        Ok(Some(Self {
            file,
            prev_owner_id,
        }))
    }

    #[cfg(unix)]
    fn acquire(tmp_dir: &Path) -> Result<Option<Self>> {
        use std::fs::{self, OpenOptions};
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        let _ = fs::create_dir_all(tmp_dir);
        let lock_path = tmp_dir.join("jobs.worker.lock");
        let mut file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(_) => return Ok(None),
        };

        // SAFETY: `file.as_raw_fd()` is a live open descriptor owned by `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error();
            if matches!(errno, Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN) {
                return Err(lock_already_running_error());
            }
            return Ok(None);
        }

        let prev_owner_id = read_prev_owner_id(&mut file);
        Ok(Some(Self {
            file,
            prev_owner_id,
        }))
    }

    #[cfg(not(any(windows, unix)))]
    fn acquire(_tmp_dir: &Path) -> Result<Option<Self>> {
        Ok(None)
    }

    #[cfg(any(windows, unix))]
    fn record_owner(&mut self, owner_id: &str) {
        use std::io::{Seek, SeekFrom, Write};

        if self.file.seek(SeekFrom::Start(0)).is_ok() && self.file.set_len(0).is_ok() {
            let _ = self.file.write_all(owner_id.as_bytes());
            let _ = self.file.flush();
        }
    }

    #[cfg(not(any(windows, unix)))]
    fn record_owner(&mut self, _owner_id: &str) {}

    #[cfg(any(windows, unix))]
    fn clear(&mut self) {
        use std::io::{Seek, SeekFrom, Write};

        if self.file.seek(SeekFrom::Start(0)).is_ok() && self.file.set_len(0).is_ok() {
            let _ = self.file.flush();
        }
    }

    #[cfg(not(any(windows, unix)))]
    fn clear(&mut self) {}
}

/// Host callback invoked after subscription syncs mutate library items
/// (e.g. emitting `library:mutated` to the desktop frontend).
pub(crate) type LibraryMutatedHookSlot = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

/// The use-case facade over `inflow-storage`.
///
/// The fields stay private: the only way to change data is through the use-case
/// methods below, so no caller can hold a connection or escape a transaction.
pub struct IwCore {
    storage: DataDirResolution,
    paths: DataPaths,
    db: Arc<Db>,
    objects: ObjectStore,
    chunker: TextChunker,
    secrets: Arc<SecretFile>,
    memory: MemoryService,
    agent: crate::agent::AgentRuntime,
    /// Controlled whisper.cpp model acquisition below `<data>/models/whisper`.
    /// The service owns file/network I/O only; the facade in `crate::models`
    /// composes it with the persisted ASR settings.
    models: crate::models::WhisperModels,
    /// Built-in ONNX embedding models below `<data>/models/embeddings`.
    embedding_models: crate::embedding_models::EmbeddingModels,
    /// Chunk-level progress of the in-flight explicit vector rebuild. The
    /// rebuild itself is one blocking call; a second command reads this state.
    vector_rebuild_progress: Arc<Mutex<EmbeddingRebuildProgress>>,
    /// Event-driven wakeup handle shared with the running `WorkerPool` and `WatchService`.
    worker_wakeup: WorkerWakeup,
    /// Epoch-millisecond timestamp of the last foreground interactive search/agent call.
    last_interactive_ms: Arc<AtomicU64>,
    /// Active UI/CLI display locale (encoded via `Locale::to_u8`), synced from
    /// the desktop shell or CLI startup without touching SQLite.
    runtime_locale: Arc<AtomicU8>,
    /// Execution hook bridging `WorkerPool` EcoQoS/interactive-yield with `WatchService`.
    watch_hook: Arc<WatchJobHook>,
    /// Optional host callback invoked when subscriptions ingest or delete items.
    library_mutated_hook: LibraryMutatedHookSlot,
    /// Replaceable HTTP(S) transport for `fetch_webpage` background jobs.
    webpage_transport: Arc<dyn crate::webpage::WebpageTransport>,
    /// Replaceable HTTP(S) transport for external subscriptions.
    subscription_transport: Arc<dyn inflow_subscriptions::SubscriptionHttpTransport>,
    /// Replaceable TCP/TLS transport for read-only IMAP email subscriptions.
    imap_transport: Arc<dyn inflow_subscriptions::ImapTransport>,
    /// Test-only chat provider override for periodic subscription digests.
    digest_chat_override: crate::subscriptions::digest::DigestChatOverrideSlot,
    /// Injectable OS power monitor shared by watch & subscription schedulers.
    power_monitor: Arc<dyn PowerMonitor>,
    /// Power-aware periodic subscription poller. Declared **before** `worker`.
    subscription_service: Mutex<Option<crate::subscriptions::SubscriptionService>>,
    /// External file & folder watch service. Declared **before** `worker` so
    /// the fallback drop order stops the watcher before joining worker threads.
    watcher: Mutex<Option<WatchService>>,
    /// The optional long-running desktop worker pool. `None` for CLI/process
    /// callers that use the explicit [`IwCore::process_jobs`] pass, and after a
    /// graceful [`IwCore::stop_worker`]. Declared **after** `agent` and `watcher`
    /// so the fallback drop order stops agent runs and watcher before joining workers.
    worker: Mutex<Option<RunningWorker>>,
}

impl IwCore {
    /// Open (creating if needed) the library below the resolved data directory.
    ///
    /// The order is fixed: `resolve_data_dir` → `prepare_data_dir` (directory
    /// layout plus DACL gate) → `Db::open` → `index::ensure_current` → RAG
    /// wiring (secret file, v1 credential migration, vector generation) → the
    /// one-time cloud-default migration. The ACL gate therefore runs before the
    /// database is opened for writing.
    ///
    /// # Errors
    ///
    /// `data_directory_error` / `runtime_acl_error` from the path layer,
    /// `schema_error` / `storage_error` from SQLite, chunker/storage failures
    /// from the initial index build, secret/vector-index failures from the RAG
    /// wiring, and a failed cloud-default migration (it retries on the next
    /// open because its marker commits with the rows it describes).
    pub fn open(explicit_data_dir: Option<&Path>) -> Result<Self> {
        let resolution = resolve_data_dir(explicit_data_dir)?;
        let paths = prepare_data_dir(&resolution)?;
        let db = Arc::new(Db::open(paths.database())?);
        let objects = ObjectStore::new(paths.objects());
        let chunker = TextChunker::new();
        index::ensure_current(&db, &chunker)?;
        let secrets = Arc::new(SecretFile::new(paths.secrets()));
        // Persistent memory is part of the core, not an optional add-on: the
        // single facade opens over the same database/data directory and the
        // Agent receives its real read port below. The constructor only ensures
        // the durable outbox checkpoints exist; nothing is collected until the
        // persisted settings opt in.
        let memory =
            MemoryService::new(Arc::clone(&db), paths.root())?.with_objects(objects.clone());
        let runtime_locale = Arc::new(AtomicU8::new(crate::Locale::default().to_u8()));
        // The agent runtime only holds the database, chunker, credentials, the
        // memory read port and its own run registry; it has no back-reference to
        // `IwCore`, so the dependency direction stays `inflow-agent <- inflow-core` and
        // no `Arc` cycle can keep the core alive.
        let agent = crate::agent::AgentRuntime::new(
            Arc::clone(&db),
            paths.root().to_path_buf(),
            chunker,
            Arc::clone(&secrets),
            memory.clone(),
            paths
                .models()
                .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR),
            Arc::clone(&runtime_locale),
        );
        // The controlled model directory is derived from the same resolved data
        // dir; the service creates it lazily and never reads unrelated state.
        let models_root = paths.models().join(crate::models::WHISPER_MODEL_SUBDIR);
        let embedding_models = crate::embedding_models::EmbeddingModels::new(
            paths
                .models()
                .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR),
        );
        let worker_wakeup = WorkerWakeup::new();
        let last_interactive_ms = Arc::new(AtomicU64::new(0));
        let watch_hook = Arc::new(WatchJobHook::new(Arc::clone(&last_interactive_ms)));
        let core = Self {
            storage: resolution,
            paths,
            db,
            objects,
            chunker,
            secrets,
            memory,
            agent,
            models: crate::models::WhisperModels::new(models_root),
            embedding_models,
            vector_rebuild_progress: Arc::new(Mutex::new(EmbeddingRebuildProgress::default())),
            worker_wakeup,
            last_interactive_ms,
            runtime_locale,
            watch_hook,
            library_mutated_hook: Arc::new(Mutex::new(None)),
            webpage_transport: Arc::new(crate::webpage::ReqwestWebpageTransport::new()),
            subscription_transport: Arc::new(crate::webpage::ReqwestSubscriptionTransport::new()),
            imap_transport: Arc::new(crate::subscriptions::RustlsImapTransport::new()),
            digest_chat_override: Arc::new(Mutex::new(None)),
            power_monitor: Arc::new(SystemPowerMonitor::new()),
            subscription_service: Mutex::new(None),
            watcher: Mutex::new(None),
            worker: Mutex::new(None),
        };
        // Credential migration and the embedding generation are derived state:
        // the core is fully open even when the configured remote embedder is
        // temporarily unavailable (the failure is recorded on the index).
        core.initialise_rag_index()?;
        // The one-time cloud-default migration is not derived state: it rewrites
        // routing and the stored pipeline settings, so a failure must fail the
        // open instead of silently leaving the library local-only.
        core.migrate_cloud_defaults()?;
        // The widening migration above leaves `security_level = private` rows
        // alone only because it skips `secret`; a private row stored as
        // `cloud_allowed` under the old default is narrowed back here, in its
        // own transaction and after the widening step.
        core.migrate_private_items_to_local_only()?;
        // Existing password descriptions saved under the legacy forced
        // `private + local_only` default are promoted so the description can
        // participate in cloud pipeline classification while the sealed secret
        // itself remains strictly local.
        core.migrate_secret_descriptions_to_cloud()?;
        // The standalone-narrative behavior only affects future pipeline
        // passes, so items that settled without a narrative need one fresh
        // pass. This is a separate one-time marker from the cloud migration.
        core.backfill_standalone_narratives()?;
        Ok(core)
    }

    /// Wake any idle background worker immediately after committing a new job.
    pub(crate) fn notify_worker(&self) {
        self.worker_wakeup.notify_work();
    }

    /// Record recent foreground interactive activity (search / agent) so
    /// low-priority watch refreshes briefly yield worker CPU/I/O.
    pub(crate) fn note_interactive_activity(&self) {
        self.last_interactive_ms
            .store(now_epoch_millis(), Ordering::Relaxed);
    }

    /// Ask the running `WatchService` to reload active targets and OS roots.
    pub(crate) fn refresh_watch_targets(&self) {
        if let Some(service) = self.lock_watcher().as_ref() {
            service.refresh_targets();
        }
    }

    /// Active runtime interface locale used as fallback for generated output.
    #[must_use]
    pub fn runtime_locale(&self) -> crate::Locale {
        crate::Locale::from_u8(self.runtime_locale.load(Ordering::Acquire))
    }

    /// Update the active runtime interface locale (lock-free, does not touch SQLite).
    pub fn set_runtime_locale(&self, locale: crate::Locale) {
        self.runtime_locale.store(locale.to_u8(), Ordering::Release);
    }

    /// The resolved data directory this core reads and writes.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        self.paths.root()
    }

    /// Built-in embedding model acquisition (files, downloads, verification).
    #[must_use]
    pub(crate) fn embedding_models(&self) -> &crate::embedding_models::EmbeddingModels {
        &self.embedding_models
    }

    /// Shared chunk counter for the in-flight explicit vector rebuild.
    #[must_use]
    pub(crate) fn rebuild_progress_state(&self) -> Arc<Mutex<EmbeddingRebuildProgress>> {
        Arc::clone(&self.vector_rebuild_progress)
    }

    /// Drop cached in-process providers after a settings/model change.
    pub(crate) fn clear_embedder_cache(&self) {
        inflow_rag::builtin::clear_model_cache();
    }

    /// Build the embedding provider for `settings`.
    ///
    /// Built-in ONNX sessions are cached process-wide by `inflow-rag`, keyed by the
    /// model directory and identity, so repeated retrieval/worker calls reuse
    /// the loaded session. Remote and hashing providers keep the previous
    /// "build per call" behaviour.
    ///
    /// # Errors
    ///
    /// Bubbles the provider construction errors; a built-in model whose files
    /// are missing still constructs a provider whose `available()` is `false`,
    /// exactly like an unconfigured remote provider.
    pub(crate) fn embedder(
        &self,
        settings: &EmbeddingSettings,
    ) -> Result<Arc<dyn EmbeddingProvider>> {
        crate::rag::build_embedder_with_root(settings, self.embedding_models.root())
    }

    /// The immutable facts about how the data directory was selected.
    ///
    /// Crate-private: only the storage-settings facade needs the source and the
    /// default/configured paths; UI callers receive the safe DTO instead.
    pub(crate) fn storage_resolution(&self) -> &DataDirResolution {
        &self.storage
    }

    /// The shared database handle for the in-crate use-case modules.
    ///
    /// Deliberately crate-private: callers outside `inflow-core` never receive a
    /// connection or a repository (plan §9, invariant 16).
    pub(crate) fn db(&self) -> &Db {
        &self.db
    }

    /// A cloned shared database handle for helper types that own an `Arc<Db>`.
    pub(crate) fn db_handle(&self) -> Arc<Db> {
        Arc::clone(&self.db)
    }

    /// Content-addressed object store under `<data>/objects`.
    pub(crate) fn objects(&self) -> &ObjectStore {
        &self.objects
    }

    /// The per-provider credential file (write-only outside the provider wiring).
    pub(crate) fn secrets(&self) -> &SecretFile {
        &self.secrets
    }

    pub(crate) fn secrets_handle(&self) -> Arc<SecretFile> {
        Arc::clone(&self.secrets)
    }

    /// HTTP(S) webpage + DeepSeek Web Tools transport (test-replaceable via `CoreBuilder`).
    pub(crate) fn webpage_transport(&self) -> &dyn crate::webpage::WebpageTransport {
        self.webpage_transport.as_ref()
    }

    /// The single persistent-memory facade (used by the memory facades and the
    /// Agent read port only; never exposed to UI callers).
    pub(crate) fn memory_service(&self) -> &MemoryService {
        &self.memory
    }

    /// The structural chunker shared with the metadata-update use case.
    pub(crate) fn chunker(&self) -> &TextChunker {
        &self.chunker
    }

    /// The controlled whisper.cpp model service (facade composition only).
    pub(crate) fn models_service(&self) -> &crate::models::WhisperModels {
        &self.models
    }

    /// Replace the model service in a unit test with a loopback catalog.
    #[cfg(test)]
    pub(crate) fn replace_models_for_tests(&mut self, models: crate::models::WhisperModels) {
        self.models = models;
    }

    /// Override the webpage HTTP transport (used by loopback integration tests).
    #[must_use]
    pub fn with_webpage_transport(
        mut self,
        transport: Arc<dyn crate::webpage::WebpageTransport>,
    ) -> Self {
        self.webpage_transport = transport;
        self
    }

    /// Override the subscription HTTP transport (used by loopback integration tests).
    #[must_use]
    pub fn with_subscription_transport(
        mut self,
        transport: Arc<dyn inflow_subscriptions::SubscriptionHttpTransport>,
    ) -> Self {
        self.subscription_transport = transport;
        self
    }

    /// Override the subscription IMAP transport (used by loopback integration tests).
    #[must_use]
    pub fn with_imap_transport(
        mut self,
        transport: Arc<dyn inflow_subscriptions::ImapTransport>,
    ) -> Self {
        self.imap_transport = transport;
        self
    }

    /// Override the chat provider used by periodic subscription digests (for tests).
    #[must_use]
    pub fn with_digest_chat_provider(
        self,
        provider: Arc<dyn inflow_rag::ChatProvider>,
        is_remote: bool,
    ) -> Self {
        *self
            .digest_chat_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((provider, is_remote, "test-model".to_owned()));
        self
    }

    /// Override the OS power monitor shared by background schedulers (for tests).
    #[must_use]
    pub fn with_power_monitor(mut self, monitor: Arc<dyn PowerMonitor>) -> Self {
        self.power_monitor = monitor;
        self
    }

    /// Register a host callback invoked when external subscriptions ingest or
    /// delete library items (so the desktop host can notify open windows).
    pub fn set_library_mutated_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self
            .library_mutated_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    pub(crate) fn library_mutated_hook(&self) -> LibraryMutatedHookSlot {
        Arc::clone(&self.library_mutated_hook)
    }

    pub(crate) fn notify_library_mutated(&self) {
        let hook = self
            .library_mutated_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone);
        if let Some(callback) = hook {
            callback();
        }
    }

    pub(crate) fn subscription_transport(
        &self,
    ) -> &Arc<dyn inflow_subscriptions::SubscriptionHttpTransport> {
        &self.subscription_transport
    }

    pub(crate) fn imap_transport(&self) -> &Arc<dyn inflow_subscriptions::ImapTransport> {
        &self.imap_transport
    }

    pub(crate) fn runtime_locale_atomic(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.runtime_locale)
    }

    pub(crate) fn digest_chat_override(
        &self,
    ) -> &crate::subscriptions::digest::DigestChatOverrideSlot {
        &self.digest_chat_override
    }

    pub(crate) fn digest_chat_override_slot(
        &self,
    ) -> crate::subscriptions::digest::DigestChatOverrideSlot {
        Arc::clone(&self.digest_chat_override)
    }

    pub(crate) fn power_monitor(&self) -> &Arc<dyn PowerMonitor> {
        &self.power_monitor
    }

    pub(crate) fn worker_wakeup(&self) -> &inflow_jobs::worker::WorkerWakeup {
        &self.worker_wakeup
    }

    pub(crate) fn notify_subscriptions_mutated(&self) {
        if let Some(svc) = self.lock_subscription_service().as_ref() {
            svc.on_mutated();
        }
    }

    pub(crate) fn lock_subscription_service(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<crate::subscriptions::SubscriptionService>> {
        self.subscription_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The agent composition runtime (tool ports, audit store, run registry).
    pub(crate) fn agent_runtime(&self) -> &crate::agent::AgentRuntime {
        &self.agent
    }

    /// Build a second agent runtime over the same database for provider-seam
    /// tests. Production code only uses [`IwCore::agent_runtime`], whose
    /// provider comes from the persisted RAG settings and the secret file.
    #[cfg(test)]
    pub(crate) fn agent_with_provider_for_tests(
        &self,
        provider: Arc<dyn inflow_rag::ChatProvider>,
    ) -> crate::agent::AgentRuntime {
        crate::agent::AgentRuntime::with_provider(
            self.db_handle(),
            self.data_dir().to_path_buf(),
            self.chunker,
            Arc::clone(&self.secrets),
            self.memory.clone(),
            self.paths
                .models()
                .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR),
            Arc::clone(&self.runtime_locale),
            provider,
        )
    }

    /// Persist inline text as a note with exactly one document and one revision.
    ///
    /// The text is stored verbatim; an explicit title is normalised by the
    /// domain layer (an explicit empty title is rejected) and a missing title is
    /// derived from the first meaningful line. Classification is local and
    /// deterministic and follows the requested `item_type` (default `note`);
    /// `source_app` and the JSON-object `metadata` are stored on the source row
    /// exactly like the legacy `capture_text`. `security_level` defaults to
    /// `normal`; `cloud_policy` defaults to `cloud_allowed` for `normal` text
    /// and `local_only` for `private` text. `secret` is refused and a `private`
    /// item that asks for `cloud_allowed` is rejected before anything is
    /// written. The whole capture commits or rolls
    /// back as one transaction. The returned `job_id` is the `embed_document` job
    /// that was enqueued in that same transaction; it starts `queued` and only
    /// runs on an explicit [`IwCore::process_jobs`] pass. The semantic pipeline
    /// job is enqueued in the same transaction but its id is not returned.
    ///
    /// # Errors
    ///
    /// `validation_error` for empty/oversized text, an invalid title,
    /// non-object metadata or `private` content that requests `cloud_allowed`
    /// (`details.field = "cloud_policy"`,
    /// `details.reason = "private_requires_local_only"`), `secret_not_supported`
    /// for a `secret` security level, plus storage failures from the single write
    /// transaction.
    pub fn capture_text(&self, input: CaptureTextInput) -> Result<CaptureTextResult> {
        let captured =
            capture_text_use_case(&self.db, &self.chunker, input, self.runtime_locale())?;
        self.notify_worker();
        // One explicit top-level capture, best effort; learning is off by
        // default and a capture failure never fails the stored item.
        self.record_capture_event(&captured.item.id);
        Ok(captured)
    }

    /// Desktop text capture with automatic URL/child-link detection.
    ///
    /// - A single standalone HTTP(S) URL (explicit `https://...` / `<https://...>`
    ///   or a schemeless domain such as `example.com/path`) with only surrounding
    ///   whitespace automatically promotes to a `webpage` item and enqueues
    ///   `fetch_webpage`.
    /// - Prose, Markdown, or messages containing two or more links stay a parent
    ///   `note`, persist deduplicated child `webpage` rows in `item_links` for up
    ///   to the first [`inflow_parsing::webpage::MAX_TEXT_EXTRACTED_LINKS`] (3)
    ///   unique links, enqueue `fetch_webpage` for newly created children, and
    ///   hydrate `item.linked_webpages`.
    /// - CLI/MCP [`IwCore::capture_text`] stays completely offline and unchanged.
    pub fn desktop_capture_text(&self, input: CaptureTextInput) -> Result<CaptureTextResult> {
        validate_capture_text(&input.text)?;
        let extracted = inflow_parsing::webpage::extract_text_links(&input.text);
        if extracted.only_single_link
            && extracted.urls.len() == 1
            && matches!(
                input.item_type,
                None | Some(ItemType::Note | ItemType::Webpage)
            )
        {
            let url = extracted.urls.into_iter().next().unwrap_or_default();
            let captured = self.desktop_capture_url(CaptureUrlInput {
                url,
                title: input.title,
                security_level: input.security_level,
                cloud_policy: input.cloud_policy,
                source_app: input.source_app,
                metadata: input.metadata,
                enqueue_fetch: true,
            })?;
            return Ok(CaptureTextResult {
                item: captured.item,
                job_id: captured.job_id,
            });
        }

        let mut captured = self.capture_text(input)?;
        if !extracted.urls.is_empty() && !captured.item.has_secret {
            if let Ok(parent_id) = ItemId::parse(&captured.item.id, "item_id") {
                let text_body = captured.item.content.clone();
                let (linked, enqueued_fetch) = crate::webpage::sync_text_links_for_item(
                    &self.db,
                    parent_id,
                    &text_body,
                    captured.item.security_level,
                    captured.item.cloud_policy,
                    captured.item.has_secret,
                )?;
                if enqueued_fetch {
                    self.notify_worker();
                }
                if !linked.is_empty() {
                    captured.item.linked_webpages = Some(linked);
                }
            }
        }
        Ok(captured)
    }

    /// Persist one password: a searchable description plus a sealed secret.
    ///
    /// The description follows the exact [`IwCore::capture_text`] path, with
    /// `security_level = normal` and `cloud_policy = cloud_allowed` when the
    /// caller omits them (or `local_only` when the caller explicitly requests
    /// `security_level = private`). The vault seals `secret` and its `secrets`
    /// row joins the same write transaction as the item/document/chunks/
    /// revision/jobs, so a failure on either side rolls both back. The secret is
    /// stored verbatim (it is only trimmed for the non-empty check) and never
    /// leaves the local vault — never reaching a document, index, prompt,
    /// event, log or returned DTO; only the local [`IwCore::reveal_secret`] call
    /// returns it.
    ///
    /// # Errors
    ///
    /// `validation_error` for a blank/oversized description or secret, a
    /// `private` item that requests `cloud_allowed`
    /// (`details.reason = "private_requires_local_only"`),
    /// `secret_not_supported` for the `secret` security level, plus storage and
    /// vault failures from the single write transaction.
    pub fn capture_secret(&self, input: CaptureSecretInput) -> Result<CaptureSecretResult> {
        let CaptureSecretInput {
            description,
            secret,
            title,
            security_level,
            cloud_policy,
        } = input;
        validate_secret(&secret)?;
        let security_level = security_level.unwrap_or(SecurityLevel::Normal);
        let cloud_policy = cloud_policy.unwrap_or_else(|| default_cloud_policy(security_level));
        let vault = Vault::new(self.paths.root());
        let captured = capture_text_and_secret(
            &self.db,
            &self.chunker,
            CaptureTextInput {
                text: description,
                title,
                item_type: None,
                security_level: Some(security_level),
                cloud_policy: Some(cloud_policy),
                source_app: None,
                metadata: None,
            },
            Some((&vault, secret.as_bytes())),
            self.runtime_locale(),
        )?;
        self.notify_worker();
        // Same one explicit top-level capture event as `capture_text`; the event
        // carries only the item id, never any secret material.
        self.record_capture_event(&captured.item.id);
        Ok(CaptureSecretResult {
            item: captured.item,
            job_id: captured.job_id,
        })
    }

    /// Replace the description and/or the secret of one existing item.
    ///
    /// A supplied `description` is validated exactly like a text capture, is
    /// written as a new document revision (new content hash, rebuilt chunks,
    /// `EmbedDocument` + `ProcessPipeline` enqueued) and bumps the item revision;
    /// `{"description": true}` is recorded as the revision's operation fields. A
    /// supplied `secret` is sealed and upserted (the row keeps its id) and does
    /// **not** bump the revision. Both writes share one transaction, so a stale
    /// `expected_revision` or a failing vault write leaves the description and
    /// the secret exactly as they were.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, a non-positive
    /// `expected_revision`, an invalid description/secret or an empty patch,
    /// `item_not_found` for a missing or soft-deleted item, `revision_conflict`
    /// for a stale `expected_revision` before any write, plus storage and vault
    /// failures.
    pub fn update_secret(
        &self,
        item_id: &str,
        expected_revision: u32,
        description: Option<&str>,
        secret: Option<&str>,
    ) -> Result<LibraryItem> {
        let item_id = ItemId::parse(item_id, "item_id")?;
        if expected_revision < 1 {
            return Err(IwError::validation(
                "expected_revision",
                "expected_revision must be a positive integer",
            ));
        }
        if description.is_none() && secret.is_none() {
            return Err(IwError::validation(
                "patch",
                "provide a description or a secret to update",
            ));
        }
        if let Some(description) = description {
            validate_capture_text(description)?;
        }
        if let Some(secret) = secret {
            validate_secret(secret)?;
        }
        let canonical = item_id.to_string();
        let vault = Vault::new(self.paths.root());
        self.db.write(|transaction| {
            // The revision guard runs before *any* write in this transaction, so
            // a stale caller can never change the description or the secret.
            let current = repositories::get_item(transaction, item_id, false)?
                .ok_or_else(|| IwError::item_not_found(item_id))?;
            let actual = current.current_revision();
            if actual != expected_revision {
                return Err(revision_conflict(item_id, expected_revision, actual));
            }

            if let Some(description) = description {
                let revision = current
                    .current_revision()
                    .checked_add(1)
                    .ok_or_else(|| IwError::internal("item revision overflow"))?;
                let now = utc_now();
                let updated = Item::from_parts(
                    current.id(),
                    current.title(),
                    current.primary_type(),
                    current.security_level(),
                    current.cloud_policy(),
                    revision,
                    current.created_at(),
                    now,
                    current.summary(),
                    current.deleted_at(),
                    current.category(),
                    current.tags(),
                    current.format().map(|format| format.as_str()),
                )?;
                if !repositories::update_item(transaction, &updated)? {
                    return Err(IwError::item_not_found(item_id));
                }

                let content_hash = sha256_hex(description);
                let document = Document::from_parts(
                    DocumentId::new_v7(),
                    item_id,
                    revision,
                    description,
                    PARSER_ID,
                    PARSER_VERSION,
                    &content_hash,
                    now,
                    None,
                )?;
                repositories::add_document(transaction, &document, updated.title())?;
                let generation = index::active_generation(transaction)?;
                index::index_document_in_transaction(
                    transaction,
                    &self.chunker,
                    &document,
                    generation,
                )?;

                let mut fields = JsonMap::new();
                fields.insert("description".to_owned(), Value::Bool(true));
                let mut patch = JsonMap::new();
                patch.insert(
                    "operation".to_owned(),
                    Value::String("update_secret".to_owned()),
                );
                patch.insert("fields".to_owned(), Value::Object(fields));
                let revision_row = Revision::from_parts(
                    RevisionId::new_v7(),
                    item_id,
                    revision,
                    patch,
                    ActorKind::User,
                    now,
                )?;
                repositories::add_revision(transaction, &revision_row)?;

                let _ = JobQueue::enqueue_in(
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
            }

            if let Some(secret) = secret {
                // The row id is only a primary key: any UUIDv7 is accepted and
                // an existing row keeps its own id on update.
                let sealed = vault.seal(&canonical, secret.as_bytes())?;
                vault::upsert_secret(
                    transaction,
                    &DocumentId::new_v7().to_string(),
                    &canonical,
                    &sealed,
                )?;
            }
            Ok(())
        })?;

        if description.is_some() {
            self.notify_worker();
        }

        // Read the committed state back with the same projection as every other
        // read path (including the batched `has_secret` lookup). No behaviour
        // event is recorded: an update_secret is not an open/search/capture.
        let item = self.db.snapshot(|connection| {
            let Some(detail) = repositories::item_detail(connection, item_id, false)? else {
                return Ok(None);
            };
            let mut item = library_item(&detail);
            item.has_secret = !vault::items_with_secret(connection, &[item_id])?.is_empty();
            let item_snaps =
                inflow_storage::snapshots::latest_snapshots_for_items(connection, &[item_id])?;
            if !item_snaps.is_empty() {
                let mut slice = [item];
                crate::asset_preview::apply_item_snapshots(&mut slice, &item_snaps);
                let [enriched] = slice;
                item = enriched;
            }
            if detail.item().primary_type() == ItemType::Folder {
                let folder_snaps =
                    inflow_storage::folders::latest_snapshots_for_items(connection, &[item_id])?;
                let mut summaries = HashMap::new();
                summaries.insert(
                    detail.item().id(),
                    detail.item().summary().map(str::to_owned),
                );
                let mut slice = [item];
                crate::folder::apply_folder_summaries(&mut slice, &folder_snaps, &summaries);
                let [enriched] = slice;
                item = enriched;
            }
            let mut slice = [item];
            apply_watch_statuses(connection, &mut slice)?;
            crate::webpage::apply_linked_webpages(connection, &mut slice)?;
            let [enriched] = slice;
            Ok(Some(enriched))
        })?;
        item.ok_or_else(|| IwError::internal("the updated item could not be read back"))
    }

    /// Decrypt the stored secret of one item for local display.
    ///
    /// The item must exist, not be soft-deleted and own a `secrets` row. The
    /// call is a pure local read: it never writes the database, never calls a
    /// model, never records a behaviour event and never logs the plaintext. Only
    /// the desktop `reveal_secret` command exposes it; agent/MCP/CLI never see a
    /// key tool.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `item_not_found` for a missing or
    /// soft-deleted item, `secret_store_error` with `details["reason"] =
    /// "no_secret"` when no secret row exists and the vault's own
    /// `secret_store_error` (`reason = "decrypt_failed"` / `"key_unavailable"`)
    /// when decryption fails. Non-UTF-8 plaintext is `secret_store_error` with
    /// `reason = "decrypt_failed"`.
    pub fn reveal_secret(&self, item_id: &str) -> Result<String> {
        let parsed = ItemId::parse(item_id, "item_id")?;
        let canonical = parsed.to_string();
        let stored = self.db.snapshot(|connection| {
            if repositories::get_item(connection, parsed, false)?.is_none() {
                return Err(IwError::item_not_found(parsed));
            }
            vault::secret_for_item(connection, &canonical)
        })?;
        let Some(stored) = stored else {
            return Err(
                IwError::new(ErrorCode::SecretStoreError, "the item has no stored secret")
                    .with_detail("reason", "no_secret"),
            );
        };
        let sealed = vault::SealedSecret {
            key_id: stored.key_id,
            nonce: stored.nonce,
            ciphertext: stored.ciphertext,
        };
        let plaintext = Vault::new(self.paths.root()).open(&canonical, &sealed)?;
        String::from_utf8(plaintext).map_err(|_| {
            IwError::new(
                ErrorCode::SecretStoreError,
                "the stored secret is not valid UTF-8",
            )
            .with_detail("reason", "decrypt_failed")
        })
    }

    /// Persist an HTTP(S) URL as a web page without any network access.
    ///
    /// Only the URL, title, provenance and user metadata are stored: the
    /// capture never fetches the page and never creates a document. Its
    /// `process_pipeline` job is enqueued in the same transaction so the
    /// rule-based relation stage can use the URL title/classification; the
    /// semantic stages skip themselves when no model is configured. The URL is
    /// validated by the domain's `normalize_http_url` (http/https only, bounded
    /// length, no credentials, no whitespace/control characters); a missing
    /// title is derived from the host and path exactly like the legacy
    /// `_title_from_url`. `security_level` defaults to `normal` and
    /// `cloud_policy` to `local_only`.
    ///
    /// # Errors
    ///
    /// `invalid_url` for a malformed/non-HTTP URL, `validation_error` for an
    /// invalid explicit title or `private` content that requests
    /// `cloud_allowed` (`details.reason = "private_requires_local_only"`),
    /// `secret_not_supported` for `secret` content, plus storage failures from
    /// the single write transaction.
    pub fn capture_url(&self, input: CaptureUrlInput) -> Result<CaptureUrlResult> {
        let url = normalize_http_url(&input.url)?;
        let title = match input.title {
            Some(title) => normalize_title(&title)?,
            None => url_title(&url),
        };
        let security_level = input.security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be stored in the local library",
            )
            .with_detail("field", "security_level"));
        }
        // Normal URLs default to `cloud_allowed`; private URLs default to
        // `local_only` and refuse `cloud_allowed` before anything is written.
        let cloud_policy = input
            .cloud_policy
            .unwrap_or_else(|| default_cloud_policy(security_level));
        ensure_private_stays_local(security_level, cloud_policy)?;
        let classification = classify_item(
            Some(&title),
            ItemType::Webpage,
            "",
            None,
            None,
            Some(SourceKind::Url),
        );
        let now = utc_now();
        let item_id = ItemId::new_v7();
        let item = Item::from_parts(
            item_id,
            &title,
            ItemType::Webpage,
            security_level,
            cloud_policy,
            1,
            now,
            now,
            None,
            None,
            Some(classification.category),
            &classification.tags,
            classification.format.map(|format| format.as_str()),
        )?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Url,
            &url,
            now,
            input.source_app.as_deref(),
            input.metadata.unwrap_or_default(),
        )?;
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            1,
            capture_url_patch(&url, &title),
            ActorKind::User,
            now,
        )?;

        let fetch_job_id = self.db.write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_source(transaction, &source)?;
            repositories::add_revision(transaction, &revision)?;
            if input.enqueue_fetch {
                let enqueued = JobQueue::enqueue_in(
                    transaction,
                    item_id,
                    JobType::FetchWebpage,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    None,
                    now,
                )?;
                Ok(Some(enqueued.job.id().to_string()))
            } else {
                // Offline bookmark capture: no document yet, but title and local
                // classification can participate in rule-based relations.
                JobQueue::enqueue_in(
                    transaction,
                    item_id,
                    JobType::ProcessPipeline,
                    limits::PIPELINE_JOB_PRIORITY,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    None,
                    now,
                )?;
                Ok(None)
            }
        })?;
        self.notify_worker();
        self.record_capture_event(&item_id.to_string());

        let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), vec![revision]);
        Ok(CaptureUrlResult {
            item: library_item(&detail),
            job_id: fetch_job_id,
        })
    }

    /// Desktop URL capture: normalizes schemeless domains to `https://`,
    /// records the webpage item and enqueues `fetch_webpage`.
    pub fn desktop_capture_url(&self, mut input: CaptureUrlInput) -> Result<CaptureUrlResult> {
        input.url = inflow_parsing::webpage::normalize_loose_http_url(&input.url)?;
        input.enqueue_fetch = true;
        self.capture_url(input)
    }

    /// Capture one local file as a managed object or a path reference.
    ///
    /// `managed` copies the complete bytes into the content-addressed object
    /// store (with physical deduplication) and then writes the item, source,
    /// asset, first revision and optional parse job in one transaction;
    /// `reference` hashes the file without copying or modifying it and records
    /// its canonical absolute path. `inline`, directories, missing or
    /// non-regular files and `secret` content are refused before anything is
    /// written, and a `private` file that requests `cloud_allowed` is refused
    /// before the object store sees a byte. Errors never echo the absolute path.
    ///
    /// The returned shape is `{ item, job_id }`: `job_id` is only present when
    /// `enqueue_parse` was set, and the job starts in `queued` state — this call
    /// never runs a worker.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty/missing/invalid path, a blank title, an
    /// invalid MIME type or `inline` storage, or `private` content that requests
    /// `cloud_allowed` (`details.reason = "private_requires_local_only"`);
    /// `directory_capture_unsupported` for a directory; `secret_not_supported`
    /// for secret content; `object_store_error` / `filesystem_error` when the
    /// bytes cannot be stored, hashed or read; plus storage failures from the
    /// single write transaction (which rolls the item, source, asset, revision
    /// and job back together).
    pub fn capture_file(&self, input: CaptureFileInput) -> Result<CaptureFileResult> {
        let CaptureFileInput {
            path,
            storage_mode,
            title,
            mime_type,
            item_type,
            security_level,
            cloud_policy,
            source_app,
            metadata,
            enqueue_parse,
        } = input;

        let storage_mode = storage_mode.unwrap_or(StorageMode::Managed);
        if storage_mode == StorageMode::Inline {
            return Err(IwError::validation(
                "storage_mode",
                "files require managed or reference storage mode",
            ));
        }
        let security_level = security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be stored in the M1 main database",
            )
            .with_detail("field", "security_level"));
        }
        // Normal files default to `cloud_allowed`; private files default to
        // `local_only` and refuse `cloud_allowed` before the object store or
        // the database sees anything.
        let cloud_policy = cloud_policy.unwrap_or_else(|| default_cloud_policy(security_level));
        ensure_private_stays_local(security_level, cloud_policy)?;
        let source_app = clean_optional(source_app, "source_app")?;
        let metadata = metadata.unwrap_or_default();

        let canonical_path = resolve_capture_path(&path)?;
        let original_name = capture_file_name(&canonical_path)?;
        let mime_type = resolve_mime_type(mime_type.as_deref(), &original_name)?;
        let item_type = item_type.unwrap_or_else(|| infer_item_type(&mime_type));
        let resolved_title = match title {
            Some(title) => normalize_title(&title)?,
            None => normalize_title(&original_name)?,
        };
        let classification = classify_item(
            Some(&resolved_title),
            item_type,
            &mime_type,
            Some(&original_name),
            None,
            Some(SourceKind::File),
        );

        let now = utc_now();
        let item_id = ItemId::new_v7();
        let (sha256, size_bytes, object_key) = match storage_mode {
            StorageMode::Managed => {
                // Bytes first: a failure here leaves at worst an orphan object.
                let stored = self.objects.put_file(&canonical_path)?;
                (
                    stored.sha256().to_owned(),
                    stored.size_bytes(),
                    Some(stored.key().to_owned()),
                )
            }
            StorageMode::Reference => {
                let (sha256, size_bytes) = sha256_file(&canonical_path)?;
                (sha256, size_bytes, None)
            }
            StorageMode::Inline => {
                return Err(IwError::validation(
                    "storage_mode",
                    "files require managed or reference storage mode",
                ))
            }
        };

        // Repeated capture of the same on-disk file folds into the existing
        // item instead of opening a duplicate item + job row: same canonical
        // path, same storage mode and identical bytes mean there is nothing new
        // to parse. A file whose content changed — or a capture under a
        // different storage mode — is still a fresh capture (the managed object
        // store already deduped identical bytes physically).
        let canonical_recorded = recorded_path(&canonical_path);
        let existing = self.db.snapshot(|conn| {
            repositories::find_active_item_by_file_path(conn, &canonical_recorded)
        })?;
        if let Some(existing_id) = existing {
            let detail = self
                .db
                .snapshot(|conn| repositories::item_detail(conn, existing_id, false))?;
            if let Some(detail) = detail {
                let same_capture = detail
                    .assets()
                    .iter()
                    .rev()
                    .find(|asset| asset.storage_mode() != StorageMode::Inline)
                    .is_some_and(|asset| {
                        asset.sha256() == sha256 && asset.storage_mode() == storage_mode
                    });
                if same_capture {
                    let item = self
                        .get_item(&existing_id.to_string())?
                        .unwrap_or_else(|| library_item(&detail));
                    return Ok(CaptureFileResult { item, job_id: None });
                }
            }
        }

        let drive_kind = detect_drive_kind(&canonical_path);
        let initial_mtime_us = match stat_file_meta(&canonical_path) {
            FileStatOutcome::Ready { mtime_us, .. } => Some(mtime_us),
            _ => None,
        };
        let initial_watch_status = if drive_kind == WatchDriveKind::Network {
            WatchStatus::UnsupportedDrive
        } else {
            WatchStatus::Active
        };

        let item = Item::from_parts(
            item_id,
            &resolved_title,
            item_type,
            security_level,
            cloud_policy,
            1,
            now,
            now,
            None,
            None,
            Some(classification.category),
            &classification.tags,
            classification.format.map(|format| format.as_str()),
        )?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::File,
            &canonical_recorded,
            now,
            source_app.as_deref(),
            metadata,
        )?;
        let asset = Asset::from_parts(
            AssetId::new_v7(),
            item_id,
            storage_mode,
            &original_name,
            &mime_type,
            size_bytes,
            &sha256,
            now,
            object_key.as_deref(),
        )?;
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            1,
            capture_file_patch(storage_mode, &sha256, object_key.as_deref(), &original_name),
            ActorKind::User,
            now,
        )?;
        let watch_target = UpsertWatchTarget {
            item_id,
            target_kind: WatchTargetKind::File,
            canonical_path: canonical_recorded,
            watch_mode: WatchMode::Inherit,
            drive_kind,
            status: initial_watch_status,
            last_size_bytes: Some(size_bytes),
            last_mtime_us: initial_mtime_us,
            last_sha256: Some(sha256),
            last_fingerprint: None,
            updated_at: now,
        };

        let job_id = self.db.write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_source(transaction, &source)?;
            repositories::add_asset(transaction, &asset)?;
            repositories::add_revision(transaction, &revision)?;
            watch_store::upsert_watch_target(transaction, &watch_target)?;
            if !enqueue_parse {
                return Ok(None);
            }
            // Outbox-style enqueue: the item and its parse job roll back
            // together, and no nested transaction is opened.
            let enqueued = JobQueue::enqueue_in(
                transaction,
                item_id,
                inflow_domain::enums::JobType::ParseDocument,
                0,
                limits::DEFAULT_MAX_ATTEMPTS,
                None,
                now,
            )?;
            Ok(Some(enqueued.job.id().to_string()))
        })?;

        if job_id.is_some() {
            self.notify_worker();
        }
        self.refresh_watch_targets();

        let detail = ItemDetail::new(item, vec![source], vec![asset], Vec::new(), vec![revision]);
        let mut projected = library_item(&detail);
        if let Ok(settings) = load_watch_settings(&self.db) {
            let record = WatchTargetRecord {
                item_id,
                target_kind: WatchTargetKind::File,
                canonical_path: watch_target.canonical_path,
                watch_mode: WatchMode::Inherit,
                drive_kind,
                status: initial_watch_status,
                last_size_bytes: watch_target.last_size_bytes,
                last_mtime_us: watch_target.last_mtime_us,
                last_sha256: watch_target.last_sha256,
                last_fingerprint: None,
                last_event_at: None,
                last_synced_at: Some(now),
                last_pipeline_at: None,
                consecutive_triggers: 0,
                cooldown_until: None,
                dirty_while_running: false,
                deferred_reason: None,
                last_error_code: None,
                updated_at: now,
            };
            projected.watch_status =
                Some(project_item_watch_status(&record, storage_mode, &settings));
        }
        let captured = CaptureFileResult {
            item: projected,
            job_id,
        };
        self.record_capture_event(&captured.item.id);
        Ok(captured)
    }

    /// Run up to `max_jobs` ready jobs in the caller's thread.
    ///
    /// The pass re-loads the persisted parsing and RAG settings and rebuilds
    /// the default registry (with `<data>/tmp` as the ASR scratch root), the
    /// real [`ParseHandler`], the real [`EmbedHandler`] and the worker every
    /// time, so a settings change applies to the next pass without restarting
    /// the process. Both handlers are registered together: a successful parse
    /// enqueues its embedding in the same transaction, and the embedding runs
    /// in this same pass when the budget allows. Expired leases are recovered
    /// first; a delayed retry ends the pass instead of sleeping.
    ///
    /// # Errors
    ///
    /// Settings/registry/handler construction failures and storage failures;
    /// individual job failures are recorded on the job and do not fail the pass.
    pub fn process_jobs(&self, max_jobs: usize) -> Result<Vec<Job>> {
        let handlers = self.worker_handlers().registry()?;
        let worker = Worker::new(JobQueue::new(Arc::clone(&self.db)), handlers);
        worker.run(max_jobs, DEFAULT_LEASE_SECONDS)
    }

    /// Start the long-running desktop worker pool.
    ///
    /// Every real handler is registered once, but each execution rebuilds the
    /// underlying parser/embedder/memory handler from the persisted settings, so
    /// a settings change applies to the next job without restarting the app (the
    /// retired Python scheduler rebuilt its ApplicationAPI handlers per pass).
    /// The pool owns the `jobs.worker` process lock: a second pool over the same
    /// data directory fails with the stable `job_state_error`, and a failure to
    /// start is returned to the caller instead of being retried silently.
    ///
    /// # Errors
    ///
    /// `job_state_error` when this core already has a worker or another process
    /// holds the worker lock, handler construction failures, and storage errors.
    pub fn start_worker(&self) -> Result<()> {
        let mut guard = self.lock_worker();
        if guard.is_some() {
            return Err(IwError::new(
                ErrorCode::JobStateError,
                "the background worker is already running",
            ));
        }
        let mut file_lock = WorkerFileLock::acquire(self.paths.tmp())?;
        let dead_owner_id = file_lock
            .as_ref()
            .and_then(|lock| lock.prev_owner_id.clone());
        let source = self.worker_handlers();
        let mut handlers = HandlerRegistry::new();
        for job_type in worker_job_types() {
            handlers.register(ReloadingHandler {
                handlers: source.clone(),
                job_type,
            })?;
        }
        let config = WorkerPoolConfig::new(DESKTOP_WORKER_COUNT)
            .with_idle_poll_cap(inflow_jobs::DEFAULT_IDLE_POLL_CAP);
        let mut pool = WorkerPool::new(JobQueue::new(Arc::clone(&self.db)), handlers, config)?
            .with_wakeup(self.worker_wakeup.clone())
            .with_hook(Arc::clone(&self.watch_hook) as Arc<dyn JobExecutionHook>);
        pool.start_reclaiming_owner(dead_owner_id.as_deref())?;
        if let Some(ref mut lock) = file_lock {
            lock.record_owner(pool.owner_id());
        }

        let power_monitor = Arc::clone(&self.power_monitor);
        let watch_service = match WatchService::start(
            Arc::clone(&self.db),
            self.objects.clone(),
            self.paths.root().to_path_buf(),
            self.worker_wakeup.clone(),
            power_monitor,
            Some(Arc::clone(&self.watch_hook)),
        ) {
            Ok(service) => service,
            Err(error) => {
                self.watch_hook.detach_watch_sender();
                let _ = pool.stop();
                if let Some(ref mut lock) = file_lock {
                    lock.clear();
                }
                drop(file_lock);
                return Err(error);
            }
        };
        let subscription_service = match self.start_subscription_service() {
            Ok(service) => service,
            Err(error) => {
                let mut ws = watch_service;
                ws.stop();
                self.watch_hook.detach_watch_sender();
                let _ = pool.stop();
                if let Some(ref mut lock) = file_lock {
                    lock.clear();
                }
                drop(file_lock);
                return Err(error);
            }
        };
        *self.lock_subscription_service() = Some(subscription_service);
        *self.lock_watcher() = Some(watch_service);
        *guard = Some(RunningWorker { pool, file_lock });
        Ok(())
    }

    /// Stop and join the desktop worker pool and its external watch service;
    /// a no-op when not running.
    ///
    /// # Errors
    ///
    /// A panicked worker thread or a failed lock release, after the pool has
    /// already been shut down.
    pub fn stop_worker(&self) -> Result<()> {
        if let Some(mut sub_svc) = self.lock_subscription_service().take() {
            sub_svc.stop();
        }
        self.watch_hook.detach_watch_sender();
        if let Some(mut watcher) = self.lock_watcher().take() {
            watcher.stop();
        }
        let mut guard = self.lock_worker();
        match guard.take() {
            Some(mut running) => {
                let result = running.pool.stop();
                if let Some(ref mut lock) = running.file_lock {
                    lock.clear();
                }
                result
            }
            None => Ok(()),
        }
    }

    /// Whether this core currently owns a running desktop worker pool.
    #[must_use]
    pub fn is_worker_running(&self) -> bool {
        self.lock_worker()
            .as_ref()
            .is_some_and(|running| running.pool.is_running())
    }

    /// Load the persisted external watch & power-saving settings.
    pub fn watch_settings(&self) -> Result<WatchSettings> {
        load_watch_settings(&self.db)
    }

    /// Validate, persist and hot-apply external watch & power-saving settings.
    pub fn update_watch_settings(&self, settings: &WatchSettings) -> Result<WatchSettings> {
        let saved = save_watch_settings(&self.db, settings)?;
        if let Some(service) = self.lock_watcher().as_ref() {
            service.apply_settings(saved.clone());
        }
        Ok(saved)
    }

    /// Live telemetry snapshot of the external watch engine and host power state.
    pub fn watch_status(&self) -> Result<WatchRuntimeStatus> {
        if let Some(service) = self.lock_watcher().as_ref() {
            let snap = service.snapshot();
            let settings = load_watch_settings(&self.db)?;
            let fallback_profile = SystemPowerMonitor::new()
                .current_state()
                .effective_profile(&settings);
            return Ok(WatchRuntimeStatus {
                running: snap.running,
                enabled: snap.enabled,
                power_profile: snap.power_profile.unwrap_or(fallback_profile),
                on_ac: snap.on_ac,
                battery_percent: snap.battery_percent,
                energy_saver: snap.energy_saver,
                os_handle_count: snap.os_handle_count,
                active_targets: snap.active_targets,
                deferred_targets: snap.deferred_targets,
                throttled_targets: snap.throttled_targets,
                missing_targets: snap.missing_targets,
                cloud_placeholder_targets: snap.cloud_placeholder_targets,
                truncated_targets: snap.truncated_targets,
                last_reconcile_at: snap.last_reconcile_at,
                last_sync_at: snap.last_sync_at,
            });
        }

        let settings = load_watch_settings(&self.db)?;
        let power = SystemPowerMonitor::new().current_state();
        let profile = power.effective_profile(&settings);
        let rows = self.db.read(watch_store::list_active_watch_targets)?;
        let mut active = 0u32;
        let mut deferred = 0u32;
        let mut throttled = 0u32;
        let mut missing = 0u32;
        let mut cloud_placeholder = 0u32;
        for row in rows {
            if !settings.is_target_enabled(&row) {
                continue;
            }
            match row.record.status {
                WatchStatus::Active | WatchStatus::Idle => active = active.saturating_add(1),
                WatchStatus::PausedPower => deferred = deferred.saturating_add(1),
                WatchStatus::Throttled => throttled = throttled.saturating_add(1),
                WatchStatus::Missing => missing = missing.saturating_add(1),
                WatchStatus::CloudPlaceholder => {
                    cloud_placeholder = cloud_placeholder.saturating_add(1);
                }
                WatchStatus::UnsupportedDrive | WatchStatus::Error => {}
            }
        }
        Ok(WatchRuntimeStatus {
            running: false,
            enabled: settings.enabled,
            power_profile: profile,
            on_ac: power.on_ac,
            battery_percent: power.battery_percent,
            energy_saver: power.energy_saver,
            os_handle_count: 0,
            active_targets: active,
            deferred_targets: deferred,
            throttled_targets: throttled,
            missing_targets: missing,
            cloud_placeholder_targets: cloud_placeholder,
            truncated_targets: 0,
            last_reconcile_at: None,
            last_sync_at: None,
        })
    }

    /// Override monitoring for a single captured file or folder item
    /// (`"inherit"`, `"enabled"`, or `"disabled"`).
    pub fn set_item_watch_mode(&self, input: &SetItemWatchModeInput) -> Result<LibraryItem> {
        let item_id = ItemId::parse(&input.item_id, "item_id")?;
        let mode = WatchMode::parse(&input.watch_mode)?;
        let now = utc_now();

        self.db.write(|tx| {
            let Some(_item) = repositories::get_item(tx, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            if watch_store::update_watch_mode(tx, item_id, mode, now)? {
                return Ok(());
            }
            // Item has no `watch_targets` row yet: allow creating one if it
            // owns an external file or folder source, otherwise reject.
            let sources = repositories::sources_for_item(tx, item_id)?;
            let external = sources
                .iter()
                .find(|s| matches!(s.kind(), SourceKind::File | SourceKind::Folder))
                .ok_or_else(|| {
                    IwError::validation(
                        "item_id",
                        "item does not reference an external file or folder",
                    )
                })?;
            let target_kind = match external.kind() {
                SourceKind::Folder => WatchTargetKind::Folder,
                _ => WatchTargetKind::File,
            };
            let path = Path::new(external.uri());
            let drive_kind = detect_drive_kind(path);
            let assets = repositories::assets_for_item(tx, item_id)?;
            let latest_asset = assets
                .iter()
                .rev()
                .find(|a| a.storage_mode() != StorageMode::Inline);
            let initial_mtime_us = if target_kind == WatchTargetKind::File {
                match stat_file_meta(path) {
                    FileStatOutcome::Ready { mtime_us, .. } => Some(mtime_us),
                    _ => None,
                }
            } else {
                None
            };
            watch_store::upsert_watch_target(
                tx,
                &UpsertWatchTarget {
                    item_id,
                    target_kind,
                    canonical_path: external.uri().to_owned(),
                    watch_mode: mode,
                    drive_kind,
                    status: if drive_kind == WatchDriveKind::Network {
                        WatchStatus::UnsupportedDrive
                    } else {
                        WatchStatus::Active
                    },
                    last_size_bytes: latest_asset.map(Asset::size_bytes),
                    last_mtime_us: initial_mtime_us,
                    last_sha256: latest_asset.map(|a| a.sha256().to_owned()),
                    last_fingerprint: None,
                    updated_at: now,
                },
            )
        })?;

        self.refresh_watch_targets();
        self.get_item(&item_id.to_string())?
            .ok_or_else(|| IwError::item_not_found(item_id))
    }

    /// Run an explicit immediate reconciliation scan across all enabled external
    /// watch targets (bypasses power throttling so user-initiated refreshes work).
    pub fn reconcile_watched_now(&self) -> Result<WatchReconcileResult> {
        let pending_rx = {
            let guard = self.lock_watcher();
            guard
                .as_ref()
                .map(WatchService::request_reconcile_now)
                .transpose()?
        };
        let stats: WatchReconcileStats = if let Some(rx) = pending_rx {
            rx.recv_timeout(Duration::from_secs(60))
                .map_err(|_| IwError::internal("watch reconciliation timed out"))??
        } else {
            let settings = load_watch_settings(&self.db)?;
            let profile = SystemPowerMonitor::new()
                .current_state()
                .effective_profile(&settings);
            reconcile_targets_once(
                &self.db,
                &self.objects,
                &self.worker_wakeup,
                &settings,
                profile,
                true,
            )?
        };
        Ok(WatchReconcileResult {
            checked_targets: stats.checked_targets,
            enqueued_files: stats.enqueued_files,
            enqueued_folders: stats.enqueued_folders,
            unchanged_skipped: stats.unchanged_skipped,
            missing_detected: stats.missing_detected,
            cloud_placeholders_skipped: stats.cloud_placeholders_skipped,
            deferred_by_power: stats.deferred_by_power,
        })
    }

    fn lock_watcher(&self) -> std::sync::MutexGuard<'_, Option<WatchService>> {
        self.watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_worker(&self) -> std::sync::MutexGuard<'_, Option<RunningWorker>> {
        self.worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn worker_handlers(&self) -> WorkerHandlers {
        WorkerHandlers {
            db: Arc::clone(&self.db),
            objects: self.objects.clone(),
            root: self.paths.root().to_path_buf(),
            tmp: self.paths.tmp().to_path_buf(),
            secrets: Arc::clone(&self.secrets),
            webpage_transport: Arc::clone(&self.webpage_transport),
            runtime_locale: Arc::clone(&self.runtime_locale),
        }
    }

    /// List the newest `limit` items starting at `offset`, with their children.
    ///
    /// `limit` must be 1–200 and `offset` may be any value; the result is ordered
    /// `created_at DESC, id DESC`. Related rows are loaded in batches inside one
    /// snapshot, never one query per row. Soft-deleted items stay hidden.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "limit"`) outside 1–200, plus
    /// storage failures.
    pub fn list(&self, limit: u32, offset: u32) -> Result<Vec<LibraryItem>> {
        self.list_filtered(limit, offset, None, None, false)
    }

    /// List items with the legacy metadata filters and deleted-item visibility.
    ///
    /// This is the additive facade behind the CLI `list --type`,
    /// `--security-level` and `--include-deleted` flags. The filters are applied
    /// by `inflow-storage`'s `ListQuery` (one snapshot, batched children), never by
    /// post-filtering a page in the caller.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "limit"`) outside 1–200, plus
    /// storage failures.
    pub fn list_filtered(
        &self,
        limit: u32,
        offset: u32,
        item_type: Option<ItemType>,
        security_level: Option<SecurityLevel>,
        include_deleted: bool,
    ) -> Result<Vec<LibraryItem>> {
        let limit = checked_limit(limit, MAX_LIST_LIMIT)?;
        let mut query = ListQuery::new(limit).with_offset(offset);
        if let Some(item_type) = item_type {
            query = query.with_item_type(item_type);
        }
        if let Some(security_level) = security_level {
            query = query.with_security_level(security_level);
        }
        query = query.with_include_deleted(include_deleted);
        self.db.snapshot(|connection| {
            let items = repositories::list_items(connection, &query)?;
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let ids: Vec<ItemId> = items.iter().map(Item::id).collect();
            // `item_details` batches the child tables and keeps the
            // `created_at DESC, id DESC` order of `list_items`; the secret
            // ownership lookup is one more batched query, never one per row.
            let details = repositories::item_details(connection, &ids, include_deleted)?;
            let with_secret = vault::items_with_secret(connection, &ids)?;
            let folder_ids: Vec<ItemId> = details
                .iter()
                .filter(|detail| detail.item().primary_type() == ItemType::Folder)
                .map(|detail| detail.item().id())
                .collect();
            let folder_snaps =
                inflow_storage::folders::latest_snapshots_for_items(connection, &folder_ids)?;
            let item_snaps =
                inflow_storage::snapshots::latest_snapshots_for_items(connection, &ids)?;
            let summaries: HashMap<ItemId, Option<String>> = details
                .iter()
                .map(|detail| {
                    (
                        detail.item().id(),
                        detail.item().summary().map(str::to_owned),
                    )
                })
                .collect();
            let mut projected: Vec<LibraryItem> = details
                .iter()
                .map(|detail| {
                    let mut item = library_item(detail);
                    item.has_secret = with_secret.contains(&detail.item().id());
                    item
                })
                .collect();
            crate::folder::apply_folder_summaries(&mut projected, &folder_snaps, &summaries);
            crate::asset_preview::apply_item_snapshots(&mut projected, &item_snaps);
            apply_watch_statuses(connection, &mut projected)?;
            crate::webpage::apply_linked_webpages(connection, &mut projected)?;
            Ok(projected)
        })
    }

    /// Search the structured index and return one entry per matching item.
    ///
    /// `limit` must be 1–100. The query is tokenised by the storage layer, so
    /// operators are literal words and an empty/punctuation-only query is
    /// `invalid_query`; terms shorter than three characters take the `LIKE` path
    /// (the trigram index cannot answer them — S6).
    ///
    /// Ranking happens **before** items are collapsed: the storage layer is
    /// asked for `min(limit * 4, 400)` ranked hits, the first occurrence of each
    /// item wins, and the page is cut to `limit` only afterwards. A single item
    /// with many matching chunks therefore cannot crowd the other items out of a
    /// page, and the result never exceeds `limit`. Related rows are loaded in
    /// batches, never one query per item.
    ///
    /// # Errors
    ///
    /// `invalid_query` for an unusable query, `validation_error`
    /// (`details["field"] = "limit"`) outside 1–100, plus storage failures.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<LibraryItem>> {
        self.search_with_filters(query, limit, &SearchFilters::none())
    }

    /// Search one category only, with the exact [`IwCore::search`] semantics.
    ///
    /// The category is a *retrieval* filter: `SearchFilters` carries it into the
    /// storage query, so the candidate window and the ranking are computed from
    /// this category's chunks only. Taking a global page first and dropping
    /// foreign-category items afterwards would silently return short pages and
    /// is never done here. Tokenising, the `min(limit * 4, 400)` candidate
    /// window, per-item de-duplication and the search-event record are shared
    /// with [`IwCore::search`], so ranking and the memory signal stay identical.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "category"`) for a blank or
    /// over-long category, `invalid_query` for an unusable query,
    /// `validation_error` (`details["field"] = "limit"`) outside 1–100, plus
    /// storage failures.
    pub fn search_in_category(
        &self,
        query: &str,
        category: &str,
        limit: u32,
    ) -> Result<Vec<LibraryItem>> {
        let category = normalized_category(category)?;
        let filters = SearchFilters::builder()
            .category(Some(category.as_str()))?
            .build()?;
        self.search_with_filters(query, limit, &filters)
    }

    /// The one implementation behind [`IwCore::search`] and
    /// [`IwCore::search_in_category`].
    fn search_with_filters(
        &self,
        query: &str,
        limit: u32,
        filters: &SearchFilters,
    ) -> Result<Vec<LibraryItem>> {
        self.note_interactive_activity();
        // Tokenise first so an empty query is `invalid_query` even when `limit`
        // is also out of range, matching the legacy error precedence.
        let _tokens = tokenize_search_query(query)?;
        let limit = checked_limit(limit, MAX_SEARCH_LIMIT)?;
        let candidates = limit.saturating_mul(4).min(MAX_SEARCH_CANDIDATES);
        let page = usize::try_from(limit).unwrap_or(usize::MAX);

        let items = self.db.snapshot(|connection| {
            let generation = index::active_generation(connection)?;
            let hits = search_chunks(connection, query, candidates, generation, filters)?;
            let mut ordered: Vec<ItemId> = Vec::with_capacity(hits.len().min(page));
            let mut seen: HashSet<ItemId> = HashSet::with_capacity(hits.len());
            for hit in &hits {
                if ordered.len() >= page {
                    break;
                }
                if seen.insert(hit.item_id()) {
                    ordered.push(hit.item_id());
                }
            }
            if ordered.is_empty() {
                return Ok(Vec::new());
            }

            let details = repositories::item_details(connection, &ordered, false)?;
            let folder_ids: Vec<ItemId> = details
                .iter()
                .filter(|detail| detail.item().primary_type() == ItemType::Folder)
                .map(|detail| detail.item().id())
                .collect();
            let folder_snaps =
                inflow_storage::folders::latest_snapshots_for_items(connection, &folder_ids)?;
            let item_snaps =
                inflow_storage::snapshots::latest_snapshots_for_items(connection, &ordered)?;
            let summaries: HashMap<ItemId, Option<String>> = details
                .iter()
                .map(|detail| {
                    (
                        detail.item().id(),
                        detail.item().summary().map(str::to_owned),
                    )
                })
                .collect();
            let mut by_id: HashMap<ItemId, ItemDetail> = details
                .into_iter()
                .map(|detail| (detail.item().id(), detail))
                .collect();
            let with_secret = vault::items_with_secret(connection, &ordered)?;
            let mut projected: Vec<LibraryItem> = ordered
                .iter()
                .filter_map(|item_id| {
                    let detail = by_id.remove(item_id)?;
                    let mut item = library_item(&detail);
                    item.has_secret = with_secret.contains(item_id);
                    Some(item)
                })
                .collect();
            crate::folder::apply_folder_summaries(&mut projected, &folder_snaps, &summaries);
            crate::asset_preview::apply_item_snapshots(&mut projected, &item_snaps);
            apply_watch_statuses(connection, &mut projected)?;
            crate::webpage::apply_linked_webpages(connection, &mut projected)?;
            Ok(projected)
        })?;
        self.record_search_event(query, filters);
        Ok(items)
    }

    /// List one category only, newest first (`created_at DESC, id DESC`).
    ///
    /// This is the blank-query half of the desktop category view: the category
    /// is a `ListQuery` filter, so it is applied by the storage query itself and
    /// the page is never cut down afterwards. The aggregate read (items plus
    /// batched sources/assets/documents/revisions in one snapshot) is the same
    /// one [`IwCore::list`] uses, and soft-deleted items stay hidden.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "category"`) for a blank
    /// category, `validation_error` (`details["field"] = "limit"`) outside
    /// 1–200, plus storage failures.
    pub fn list_in_category(&self, category: &str, limit: u32) -> Result<Vec<LibraryItem>> {
        let category = normalized_category(category)?;
        let limit = checked_limit(limit, MAX_LIST_LIMIT)?;
        let query = ListQuery::new(limit).with_category(category);
        self.db.snapshot(|connection| {
            let items = repositories::list_items(connection, &query)?;
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let ids: Vec<ItemId> = items.iter().map(Item::id).collect();
            // `item_details` batches the child tables and keeps the
            // `created_at DESC, id DESC` order of `list_items`; the secret
            // ownership lookup is one more batched query, never one per row.
            let details = repositories::item_details(connection, &ids, false)?;
            let with_secret = vault::items_with_secret(connection, &ids)?;
            let folder_ids: Vec<ItemId> = details
                .iter()
                .filter(|detail| detail.item().primary_type() == ItemType::Folder)
                .map(|detail| detail.item().id())
                .collect();
            let folder_snaps =
                inflow_storage::folders::latest_snapshots_for_items(connection, &folder_ids)?;
            let item_snaps =
                inflow_storage::snapshots::latest_snapshots_for_items(connection, &ids)?;
            let summaries: HashMap<ItemId, Option<String>> = details
                .iter()
                .map(|detail| {
                    (
                        detail.item().id(),
                        detail.item().summary().map(str::to_owned),
                    )
                })
                .collect();
            let mut projected: Vec<LibraryItem> = details
                .iter()
                .map(|detail| {
                    let mut item = library_item(detail);
                    item.has_secret = with_secret.contains(&detail.item().id());
                    item
                })
                .collect();
            crate::folder::apply_folder_summaries(&mut projected, &folder_snaps, &summaries);
            crate::asset_preview::apply_item_snapshots(&mut projected, &item_snaps);
            apply_watch_statuses(connection, &mut projected)?;
            crate::webpage::apply_linked_webpages(connection, &mut projected)?;
            Ok(projected)
        })
    }

    /// Every category with at least one visible item, largest category first.
    ///
    /// One storage snapshot answers the whole list: the counts come from
    /// `repositories::list_category_counts`, which already excludes soft-deleted
    /// rows and empty categories and orders by `count DESC, name ASC`. No
    /// document body is read, no classification runs and no model is called, so
    /// opening the category view cannot mutate the library.
    ///
    /// # Errors
    ///
    /// Storage failures only.
    pub fn desktop_list_categories(&self) -> Result<Vec<CategorySummary>> {
        list_categories(self.db())
    }

    /// Load one item with its latest-revision text, or `Ok(None)` when absent.
    ///
    /// A malformed id is a `validation_error` (`details["field"] = "item_id"`);
    /// an item that does not exist or is soft-deleted is `Ok(None)`, never an
    /// error, so the desktop can show "not found" without treating it as a
    /// failure.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID id, plus storage failures.
    pub fn get_item(&self, item_id: &str) -> Result<Option<LibraryItem>> {
        self.get_item_including_deleted(item_id, false)
    }

    /// Load one item, optionally including soft-deleted rows.
    ///
    /// This is the additive facade behind the CLI `show --include-deleted`
    /// flag. The read stays on the storage snapshot; the caller never sees a
    /// database handle. The default [`IwCore::get_item`] keeps hiding deleted
    /// items.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID id, plus storage failures.
    pub fn get_item_including_deleted(
        &self,
        item_id: &str,
        include_deleted: bool,
    ) -> Result<Option<LibraryItem>> {
        let item_id = ItemId::parse(item_id, "item_id")?;
        let item = self.db.snapshot(|connection| {
            let Some(detail) = repositories::item_detail(connection, item_id, include_deleted)?
            else {
                return Ok(None);
            };
            let mut item = library_item(&detail);
            item.has_secret = !vault::items_with_secret(connection, &[item_id])?.is_empty();
            let item_snaps =
                inflow_storage::snapshots::latest_snapshots_for_items(connection, &[item_id])?;
            if !item_snaps.is_empty() {
                let mut slice = [item];
                crate::asset_preview::apply_item_snapshots(&mut slice, &item_snaps);
                let [enriched] = slice;
                item = enriched;
            }
            if detail.item().primary_type() == ItemType::Folder {
                let folder_snaps =
                    inflow_storage::folders::latest_snapshots_for_items(connection, &[item_id])?;
                let mut summaries = HashMap::new();
                summaries.insert(
                    detail.item().id(),
                    detail.item().summary().map(str::to_owned),
                );
                let mut slice = [item];
                crate::folder::apply_folder_summaries(&mut slice, &folder_snaps, &summaries);
                let [enriched] = slice;
                item = enriched;
            }
            let mut slice = [item];
            apply_watch_statuses(connection, &mut slice)?;
            crate::webpage::apply_linked_webpages(connection, &mut slice)?;
            let [enriched] = slice;
            Ok(Some(enriched))
        })?;
        if let Some(item) = &item {
            self.record_open_event(&item.id);
        }
        Ok(item)
    }

    /// Load one item with the Python `get` payload shape.
    ///
    /// The result is the aggregate detail object used by MCP `info_get`: the
    /// item fields (including `current_revision`, `security_level`,
    /// `cloud_policy` and timestamps), `sources`, `assets`, `documents`,
    /// `revisions` and `latest_document_id`. It composes the existing storage
    /// snapshot only; [`IwCore::get_item`] keeps its lightweight
    /// [`LibraryItem`] semantics unchanged.
    ///
    /// Unknown and soft-deleted items are `item_not_found` (the Python `get`
    /// contract); `include_deleted` exposes soft-deleted rows for explicit
    /// callers. A malformed id stays a `validation_error` and a secret item is
    /// returned like [`IwCore::get_item`] does — the MCP layer owns the secret
    /// refusal policy.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID id, `item_not_found` for a missing or
    /// soft-deleted item, plus storage failures.
    pub fn get_item_detail(&self, item_id: &str) -> Result<Value> {
        self.get_item_detail_including_deleted(item_id, false)
    }

    /// [`IwCore::get_item_detail`] with explicit soft-deletion visibility.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::get_item_detail`].
    pub fn get_item_detail_including_deleted(
        &self,
        item_id: &str,
        include_deleted: bool,
    ) -> Result<Value> {
        let parsed = ItemId::parse(item_id, "item_id")?;
        let detail = self.db.snapshot(|connection| {
            repositories::item_detail(connection, parsed, include_deleted)
        })?;
        let Some(detail) = detail else {
            return Err(IwError::item_not_found(parsed));
        };
        self.record_open_event(&detail.item().id().to_string());
        Ok(item_detail_json(&detail))
    }

    /// Soft-delete one item and clean the derived links that reference it.
    ///
    /// The row keeps its documents, chunks, revisions and object bytes: only
    /// `deleted_at` and `updated_at` change, and `current_revision` is
    /// deliberately not bumped, so a deletion is not a content revision and the
    /// row can be restored without inventing one. The existing `deleted_at IS
    /// NULL` filters in list/search/detail hide the item from then on.
    ///
    /// In the same transaction every pipeline relation touching the item is
    /// removed. Narratives written by the Agent (`origin == "agent"`) drop the
    /// membership: an emptied narrative is deleted, and a narrative that still
    /// has other members becomes `stale` with its revision incremented so the
    /// next pipeline run rebuilds it. Narratives owned by the user are left
    /// untouched: a soft deletion never rewrites what the user wrote.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID id, `item_not_found` when the item is
    /// missing or already soft-deleted, plus storage failures. Every failure
    /// rolls the whole transaction back.
    pub fn desktop_delete_item(&self, item_id: &str) -> Result<DeleteItemResult> {
        let parsed = ItemId::parse(item_id, "item_id")?;
        let canonical = parsed.to_string();
        self.db.write(|transaction| {
            let now = utc_now();
            if !soft_delete_item_in_tx(transaction, parsed, now)? {
                return Err(IwError::item_not_found(parsed));
            }
            Ok(DeleteItemResult { item_id: canonical })
        })?;
        self.refresh_watch_targets();
        Ok(DeleteItemResult {
            item_id: parsed.to_string(),
        })
    }

    /// Trigger manual re-analysis for one existing active item of any kind.
    ///
    /// * Folder items (`primary_type = folder` or a `folder` source) enqueue a
    ///   fresh `analyze_folder` job (`analyze_folder:reanalyze:*`). If the
    ///   directory changed on disk, snapshot/document/chunks refresh and chain
    ///   into embedding + pipeline; if unchanged on disk, the handler still
    ///   enqueues fresh `embed_document` + `process_pipeline` jobs so updated
    ///   models, cloud policies or pipeline settings take effect.
    /// * File items (having a `managed` or `reference` asset) enqueue a fresh
    ///   `parse_document` job (`parse_document:reanalyze:*`). `ParseHandler`
    ///   re-reads the asset (managed bytes or live reference path), commits a
    ///   new document revision atomically on success (never dropping existing
    ///   visibility while parsing or on failure), and chains into embedding +
    ///   pipeline.
    /// * Inline text, URL and password-description items enqueue fresh
    ///   `embed_document` (when a document exists) and `process_pipeline` jobs.
    ///   When an inline non-secret `note` contains only one standalone HTTP(S)
    ///   link, it is promoted in-place to `webpage` (without creating a
    ///   duplicate child item or leaving the original note behind) and
    ///   enqueues `fetch_webpage` instead.
    ///
    /// When an active (`queued` / `running` / `retry_wait`) primary job already
    /// exists for the item, it is reused and returned with `already_active =
    /// true` instead of creating a duplicate run.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID `item_id`, `item_not_found` for a
    /// missing or soft-deleted item, `secret_not_supported` for legacy
    /// `security_level = secret` rows, plus storage/queue failures.
    pub fn reanalyze_item(&self, raw_item_id: &str) -> Result<ReanalyzeItemResult> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let now = utc_now();

        let (job_id, job_type, already_active) = self.db.write(|tx| {
            let Some(item) = repositories::get_item(tx, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            if item.security_level() == SecurityLevel::Secret {
                return Err(IwError::secret_not_supported(
                    "secret items cannot be re-analyzed",
                ));
            }
            let sources = repositories::sources_for_item(tx, item_id)?;
            let assets = repositories::assets_for_item(tx, item_id)?;
            let documents = repositories::documents_for_item(tx, item_id)?;
            let revision = item.current_revision();

            let active_job_of = |kind: JobType| -> Result<Option<String>> {
                let jobs = job_repo::list(
                    tx,
                    &JobListQuery {
                        status: None,
                        item_id: Some(item_id),
                        job_type: Some(kind),
                        subject_type: None,
                        limit: 20,
                        offset: 0,
                    },
                )?;
                Ok(jobs
                    .into_iter()
                    .find(|job| {
                        matches!(
                            job.status(),
                            JobStatus::Queued | JobStatus::Running | JobStatus::RetryWait
                        )
                    })
                    .map(|job| job.id().to_string()))
            };

            let is_folder = item.primary_type() == ItemType::Folder
                || sources
                    .iter()
                    .any(|source| source.kind() == SourceKind::Folder);
            if is_folder {
                if let Some(existing_id) = active_job_of(JobType::AnalyzeFolder)? {
                    return Ok((existing_id, JobType::AnalyzeFolder, true));
                }
                if let Some(existing_id) = active_job_of(JobType::ProcessPipeline)? {
                    return Ok((existing_id, JobType::ProcessPipeline, true));
                }
                let key = format!(
                    "{REANALYZE_FOLDER_KEY_PREFIX}{item_id}:r{revision}:{}",
                    uuid::Uuid::now_v7()
                );
                let enqueued = JobQueue::enqueue_in(
                    tx,
                    item_id,
                    JobType::AnalyzeFolder,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&key),
                    now,
                )?;
                return Ok((enqueued.job.id().to_string(), JobType::AnalyzeFolder, false));
            }

            let has_managed_asset = assets
                .iter()
                .any(|asset| asset.storage_mode() == StorageMode::Managed);
            let is_webpage = item.primary_type() == ItemType::Webpage
                || (item.primary_type() != ItemType::Image
                    && !has_managed_asset
                    && sources
                        .iter()
                        .any(|source| source.kind() == SourceKind::Url));
            if is_webpage {
                if let Some(existing_id) = active_job_of(JobType::FetchWebpage)? {
                    return Ok((existing_id, JobType::FetchWebpage, true));
                }
                if let Some(existing_id) = active_job_of(JobType::ProcessPipeline)? {
                    return Ok((existing_id, JobType::ProcessPipeline, true));
                }
                let key = format!(
                    "{}{item_id}:r{revision}:{}",
                    crate::webpage::REANALYZE_WEBPAGE_KEY_PREFIX,
                    uuid::Uuid::now_v7()
                );
                let enqueued = JobQueue::enqueue_in(
                    tx,
                    item_id,
                    JobType::FetchWebpage,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&key),
                    now,
                )?;
                return Ok((enqueued.job.id().to_string(), JobType::FetchWebpage, false));
            }

            let has_file_asset = assets
                .iter()
                .any(|asset| asset.storage_mode() != StorageMode::Inline);
            if has_file_asset {
                if let Some(existing_id) = active_job_of(JobType::ParseDocument)? {
                    return Ok((existing_id, JobType::ParseDocument, true));
                }
                if let Some(existing_id) = active_job_of(JobType::ProcessPipeline)? {
                    return Ok((existing_id, JobType::ProcessPipeline, true));
                }
                let key = format!(
                    "{REANALYZE_PARSE_KEY_PREFIX}{item_id}:r{revision}:{}",
                    uuid::Uuid::now_v7()
                );
                let enqueued = JobQueue::enqueue_in(
                    tx,
                    item_id,
                    JobType::ParseDocument,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&key),
                    now,
                )?;
                return Ok((enqueued.job.id().to_string(), JobType::ParseDocument, false));
            }

            let is_inline_note = item.primary_type() == ItemType::Note
                && sources
                    .iter()
                    .all(|source| !matches!(source.kind(), SourceKind::Folder | SourceKind::Url))
                && assets
                    .iter()
                    .all(|asset| asset.storage_mode() == StorageMode::Inline)
                && vault::items_with_secret(tx, &[item_id])?.is_empty();
            if is_inline_note {
                if let Some(latest_doc) = documents.iter().max_by_key(|doc| doc.revision()) {
                    let raw_text = latest_doc.canonical_text();
                    let extracted = inflow_parsing::webpage::extract_text_links(raw_text);
                    if extracted.only_single_link && extracted.urls.len() == 1 {
                        let url = &extracted.urls[0];
                        let default_title = url_title(url);
                        let derived_en = derive_title(raw_text, untitled_note(Locale::En));
                        let derived_zh = derive_title(raw_text, untitled_note(Locale::ZhCn));
                        let trimmed_raw = raw_text.trim();
                        let keep_user_title = item.title() != derived_en
                            && item.title() != derived_zh
                            && item.title() != trimmed_raw
                            && item.title() != url
                            && item.title() != default_title;
                        let next_title = if keep_user_title {
                            item.title().to_owned()
                        } else {
                            default_title
                        };
                        let source_app = sources
                            .first()
                            .and_then(|source| source.source_app())
                            .map(str::to_owned);
                        let url_source = Source::from_parts(
                            SourceId::new_v7(),
                            item_id,
                            SourceKind::Url,
                            url,
                            now,
                            source_app.as_deref(),
                            JsonMap::new(),
                        )?;
                        repositories::promote_item_to_webpage(
                            tx,
                            item_id,
                            &next_title,
                            &url_source,
                            now,
                        )?;
                        if let Some(existing_id) = active_job_of(JobType::FetchWebpage)? {
                            return Ok((existing_id, JobType::FetchWebpage, true));
                        }
                        let key = format!(
                            "{}{item_id}:r{revision}:{}",
                            crate::webpage::REANALYZE_WEBPAGE_KEY_PREFIX,
                            uuid::Uuid::now_v7()
                        );
                        let enqueued = JobQueue::enqueue_in(
                            tx,
                            item_id,
                            JobType::FetchWebpage,
                            0,
                            limits::DEFAULT_MAX_ATTEMPTS,
                            Some(&key),
                            now,
                        )?;
                        return Ok((enqueued.job.id().to_string(), JobType::FetchWebpage, false));
                    }
                }
            }

            if let Some(existing_id) = active_job_of(JobType::ProcessPipeline)? {
                return Ok((existing_id, JobType::ProcessPipeline, true));
            }
            if documents.iter().any(|doc| doc.revision() == revision)
                && active_job_of(JobType::EmbedDocument)?.is_none()
            {
                let embed_key = format!(
                    "embed_document:reanalyze:{item_id}:r{revision}:{}",
                    uuid::Uuid::now_v7()
                );
                JobQueue::enqueue_in(
                    tx,
                    item_id,
                    JobType::EmbedDocument,
                    limits::DERIVED_JOB_PRIORITY,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    Some(&embed_key),
                    now,
                )?;
            }
            let pipeline_key = format!(
                "process_pipeline:reanalyze:{item_id}:r{revision}:{}",
                uuid::Uuid::now_v7()
            );
            let enqueued = JobQueue::enqueue_in(
                tx,
                item_id,
                JobType::ProcessPipeline,
                limits::PIPELINE_JOB_PRIORITY,
                limits::DEFAULT_MAX_ATTEMPTS,
                Some(&pipeline_key),
                now,
            )?;
            Ok((
                enqueued.job.id().to_string(),
                JobType::ProcessPipeline,
                false,
            ))
        })?;

        if job_type == JobType::ProcessPipeline {
            if let Some((sec, policy, has_secret, text)) = self.db.snapshot(|conn| {
                let Some(detail) = repositories::item_detail(conn, item_id, false)? else {
                    return Ok(None);
                };
                let item = detail.item();
                let is_inline_note = item.primary_type() != ItemType::Folder
                    && item.primary_type() != ItemType::Webpage
                    && item.primary_type() != ItemType::Email
                    && detail
                        .sources()
                        .iter()
                        .all(|s| !matches!(s.kind(), SourceKind::Folder | SourceKind::Url))
                    && detail
                        .assets()
                        .iter()
                        .all(|a| a.storage_mode() == StorageMode::Inline);
                if !is_inline_note {
                    return Ok(None);
                }
                let has_secret = !vault::items_with_secret(conn, &[item_id])?.is_empty();
                let Some(text) = detail
                    .latest_document()
                    .map(|doc| doc.canonical_text().to_owned())
                else {
                    return Ok(None);
                };
                Ok(Some((
                    item.security_level(),
                    item.cloud_policy(),
                    has_secret,
                    text,
                )))
            })? {
                if !has_secret
                    && sec != SecurityLevel::Secret
                    && !inflow_parsing::webpage::extract_text_links(&text)
                        .urls
                        .is_empty()
                {
                    let _ = crate::webpage::sync_text_links_for_item(
                        &self.db, item_id, &text, sec, policy, has_secret,
                    )?;
                }
            }
        }

        self.notify_worker();
        let item = self
            .get_item(&item_id.to_string())?
            .ok_or_else(|| IwError::item_not_found(item_id))?;
        Ok(ReanalyzeItemResult {
            item,
            job_id,
            job_type: job_type.as_str().to_owned(),
            already_active,
        })
    }
}

/// Shared inputs of every real job handler.
///
/// The values are cheap to clone and contain no `IwCore` back-reference, so the
/// desktop pool can rebuild handlers without coupling the worker threads to the
/// facade lifetime.
#[derive(Clone)]
struct WorkerHandlers {
    db: Arc<Db>,
    objects: ObjectStore,
    root: PathBuf,
    tmp: PathBuf,
    secrets: Arc<SecretFile>,
    webpage_transport: Arc<dyn crate::webpage::WebpageTransport>,
    runtime_locale: Arc<AtomicU8>,
}

impl WorkerHandlers {
    /// Build the real handler for one job type from the persisted settings.
    fn build(&self, job_type: JobType) -> Result<Arc<dyn JobHandler>> {
        match job_type {
            JobType::ParseDocument => {
                let parsing = load_settings(&self.db)?;
                let locale = Locale::from_u8(self.runtime_locale.load(Ordering::Acquire));
                let registry = build_worker_registry_for_locale(&parsing, &self.tmp, locale)?;
                let handler = ParseHandler::try_new(
                    Arc::clone(&self.db),
                    self.objects.clone(),
                    Arc::new(registry),
                )?;
                Ok(Arc::new(handler))
            }
            JobType::AnalyzeFolder => {
                let locale = Locale::from_u8(self.runtime_locale.load(Ordering::Acquire));
                let handler =
                    AnalyzeFolderHandler::try_new(Arc::clone(&self.db))?.with_locale(locale);
                Ok(Arc::new(handler))
            }
            JobType::FetchWebpage => {
                let locale = Locale::from_u8(self.runtime_locale.load(Ordering::Acquire));
                let handler = crate::webpage::FetchWebpageHandler::try_new(
                    Arc::clone(&self.db),
                    self.objects.clone(),
                    Arc::clone(&self.secrets),
                    Arc::clone(&self.webpage_transport),
                )?
                .with_locale(locale);
                Ok(Arc::new(handler))
            }
            JobType::EmbedDocument => {
                let rag = load_rag_settings(&self.db)?;
                let root = self
                    .root
                    .join("models")
                    .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR);
                let embedder =
                    inflow_rag::build_embedding_provider_with_models(&rag.embedding, Some(&root))?;
                Ok(Arc::new(EmbedHandler::new(Arc::clone(&self.db), embedder)))
            }
            JobType::ProcessPipeline => {
                // The registry is a frozen constant set; settings, the
                // pipeline-only model choice and the chat provider are re-read
                // for every job so a settings/model change applies without
                // restarting the worker. A removed or invalidated pipeline
                // selection falls back to the active Agent model. The credential
                // is read only inside `pipeline_chat_provider` and never leaves
                // it.
                let registry = PipelineRegistry::builtin()?;
                let definitions = registry.definitions();
                let settings = crate::pipeline::load_pipeline_settings(&self.db, &definitions)?;
                let rag = load_rag_settings(&self.db)?;
                let choice = crate::pipeline_model::load_pipeline_model_choice(&self.db)?;
                let pipeline_model = choice
                    .as_ref()
                    .map(|(provider_id, model)| (provider_id.as_str(), model.as_str()));
                let (provider, remote_provider) =
                    crate::rag::pipeline_chat_provider(&self.secrets, &rag, pipeline_model)?;
                // `semantic_index` derives vectors from the same configured
                // embedding provider as chunk indexing. A provider that cannot
                // be built (for example an unreachable remote endpoint) is not a
                // pipeline failure: the stage records a skip.
                let pipeline_embedder = {
                    let root = self
                        .root
                        .join("models")
                        .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR);
                    inflow_rag::build_embedding_provider_with_models(&rag.embedding, Some(&root))
                        .ok()
                };
                let ai_output_language = crate::locale::load_ai_output_language(&self.db)?;
                let ui_locale = crate::Locale::from_u8(self.runtime_locale.load(Ordering::Acquire));
                Ok(Arc::new(
                    PipelineHandler::new(
                        Arc::clone(&self.db),
                        registry,
                        settings,
                        provider,
                        remote_provider,
                    )
                    .with_embedder(pipeline_embedder)
                    .with_language(ai_output_language, ui_locale),
                ))
            }
            JobType::MemoryBootstrap => Ok(Arc::new(MemoryBootstrapHandler::new(
                Arc::clone(&self.db),
                self.root.clone(),
            ))),
            JobType::MemoryRebuild => Ok(Arc::new(MemoryRebuildHandler::new(
                Arc::clone(&self.db),
                self.root.clone(),
            ))),
            JobType::MemoryVerify => Ok(Arc::new(MemoryVerifyHandler::new(
                Arc::clone(&self.db),
                Some(self.objects.clone()),
            ))),
            JobType::MemoryCleanup => Ok(Arc::new(MemoryCleanupHandler::new(Arc::clone(&self.db)))),
        }
    }

    /// Build the complete registry used by one explicit `process_jobs` pass.
    fn registry(&self) -> Result<HandlerRegistry> {
        let mut handlers = HandlerRegistry::new();
        for job_type in worker_job_types() {
            handlers.register_shared(self.build(job_type)?)?;
        }
        Ok(handlers)
    }
}

/// Every category with at least one visible item, largest category first.
///
/// This is the free-function body of [`IwCore::desktop_list_categories`] so the
/// agent `InfoPort` adapter in [`crate::agent`] reuses the exact read: one
/// storage snapshot, the same `count DESC, name ASC` order, no classification
/// run and no model call.
///
/// # Errors
///
/// Storage failures only.
pub(crate) fn list_categories(db: &Db) -> Result<Vec<CategorySummary>> {
    let counts = db.snapshot(repositories::list_category_counts)?;
    Ok(counts
        .into_iter()
        .map(|(name, count)| CategorySummary { name, count })
        .collect())
}

/// One desktop pool handler that rebuilds its real handler for every job.
///
/// A long-running pool is started once, but parsing/RAG settings (including the
/// model provider used for embeddings) are persisted settings that must apply
/// without an app restart. Rebuilding per job keeps the per-pass semantics of
/// [`IwCore::process_jobs`] without stopping a pool that is in the middle of a
/// slow ASR job. A build failure is a transient job failure: after the setting
/// is fixed a retry can succeed.
struct ReloadingHandler {
    handlers: WorkerHandlers,
    job_type: JobType,
}

impl JobHandler for ReloadingHandler {
    fn job_type(&self) -> JobType {
        self.job_type
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        match self.handlers.build(self.job_type) {
            Ok(handler) => handler.execute(job, queue),
            Err(error) => Err(JobFailure::transient(error)),
        }
    }
}

/// Refuse to route `private` content to a remote model.
///
/// `private` means "never leaves this machine", so the only stored policy a
/// private item may have is `local_only`. Every capture entry point and the
/// metadata-update use case call this **before** their first write; the error is
/// field-scoped, stable and carries no body text, path or secret.
pub(crate) fn ensure_private_stays_local(
    security_level: SecurityLevel,
    cloud_policy: CloudPolicy,
) -> Result<()> {
    if security_level == SecurityLevel::Private && cloud_policy != CloudPolicy::LocalOnly {
        return Err(IwError::validation(
            "cloud_policy",
            "private content requires cloud_policy = local_only",
        )
        .with_detail("reason", "private_requires_local_only"));
    }
    Ok(())
}

/// Default `cloud_policy` for a newly captured item when the caller omits it.
///
/// Normal content defaults to `cloud_allowed` so remote pipeline stages can
/// process it out of the box; `private` (and legacy `secret`) content always
/// stays `local_only`.
pub(crate) fn default_cloud_policy(security_level: SecurityLevel) -> CloudPolicy {
    match security_level {
        SecurityLevel::Normal => CloudPolicy::CloudAllowed,
        SecurityLevel::Private | SecurityLevel::Secret => CloudPolicy::LocalOnly,
    }
}

/// Persist one inline text note; the single write transaction of
/// [`IwCore::capture_text`].
///
/// Extracted so the `InfoPort` adapter in [`crate::agent`] reuses the exact
/// same use case (validation, classification, index and outbox enqueue) instead
/// of writing its own copy. The caller supplies the shared database handle and
/// the structural chunker; the agent port has both.
///
/// # Errors
///
/// The same errors as [`IwCore::capture_text`].
pub(crate) fn capture_text_use_case(
    db: &Db,
    chunker: &TextChunker,
    input: CaptureTextInput,
    locale: Locale,
) -> Result<CaptureTextResult> {
    capture_text_and_secret(db, chunker, input, None, locale)
}

/// Shared body of [`capture_text_use_case`] and [`IwCore::capture_secret`].
///
/// `secret` is `Some` only for a password capture. In that case the seal and the
/// `secrets` row are written by the same `db.write` transaction that stores the
/// item, source, document, chunks, revision and jobs, so the description and its
/// key are always present or absent together. Nothing secret-bearing is ever put
/// into a row, revision patch or job argument.
fn capture_text_and_secret(
    db: &Db,
    chunker: &TextChunker,
    input: CaptureTextInput,
    secret: Option<(&Vault, &[u8])>,
    locale: Locale,
) -> Result<CaptureTextResult> {
    let CaptureTextInput {
        text,
        title,
        item_type,
        security_level,
        cloud_policy,
        source_app,
        metadata,
    } = input;
    validate_capture_text(&text)?;
    let title = match title {
        Some(title) => normalize_title(&title)?,
        None => derive_title(&text, untitled_note(locale)),
    };
    // Defaults preserve the M1.5 behaviour: a plain note with no source app and
    // no source metadata. The classification follows the requested type, like
    // the legacy `capture_text`.
    let item_type = item_type.unwrap_or(ItemType::Note);
    let security_level = security_level.unwrap_or(SecurityLevel::Normal);
    if security_level == SecurityLevel::Secret {
        return Err(IwError::secret_not_supported(
            "secret content must not be stored in the M1 main database",
        )
        .with_detail("field", "security_level"));
    }
    // Normal captures default to `cloud_allowed`; private captures default to
    // `local_only` and can never be routed to a remote model.
    let cloud_policy = cloud_policy.unwrap_or_else(|| default_cloud_policy(security_level));
    ensure_private_stays_local(security_level, cloud_policy)?;
    // `JsonMap` is already an object map, so `None` and a provided map are the
    // only shapes; the default keeps the source metadata empty.
    let metadata = metadata.unwrap_or_default();
    let has_secret = secret.is_some();

    let classification = classify_item(
        Some(&title),
        item_type,
        "",
        None,
        Some(&text),
        Some(SourceKind::Text),
    );
    let now = utc_now();
    let item_id = ItemId::new_v7();
    let content_hash = sha256_hex(&text);
    let document_id = DocumentId::new_v7();

    let item = Item::from_parts(
        item_id,
        &title,
        item_type,
        security_level,
        cloud_policy,
        1,
        now,
        now,
        None,
        None,
        Some(classification.category),
        &classification.tags,
        classification.format.map(|format| format.as_str()),
    )?;
    let source = Source::from_parts(
        SourceId::new_v7(),
        item_id,
        SourceKind::Text,
        &format!("inline:{item_id}"),
        now,
        source_app.as_deref(),
        metadata,
    )?;
    let document = Document::from_parts(
        document_id,
        item_id,
        1,
        &text,
        PARSER_ID,
        PARSER_VERSION,
        &content_hash,
        now,
        None,
    )?;
    let revision = Revision::from_parts(
        RevisionId::new_v7(),
        item_id,
        1,
        capture_patch(document_id, &content_hash, &title),
        ActorKind::User,
        now,
    )?;

    let job_id = db.write(|transaction| {
        repositories::insert_item(transaction, &item)?;
        repositories::add_source(transaction, &source)?;
        repositories::add_document(transaction, &document, item.title())?;
        // The active generation is read in this same transaction, and the
        // chunks join the item/document/revision writes (plan §9.2, §9.4).
        let generation = index::active_generation(transaction)?;
        index::index_document_in_transaction(transaction, chunker, &document, generation)?;
        repositories::add_revision(transaction, &revision)?;
        // Outbox-style enqueue: the derived embedding job commits with the
        // content it describes, and the worker pass is the only executor
        // (M4 T7; the M1.5 "text never enqueues" limitation is lifted). The
        // semantic pipeline job joins the same transaction, so a captured text
        // is either fully visible with its pipeline entry or not stored at all.
        let enqueued = JobQueue::enqueue_in(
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
        // Password capture: the sealed secret commits with its description. A
        // vault failure here propagates and rolls every row above back.
        if let Some((vault, secret)) = secret {
            let canonical = item_id.to_string();
            let sealed = vault.seal(&canonical, secret)?;
            // Any UUIDv7 is a valid row id; on an upsert an existing row keeps
            // its own id, so this one is only used by the first write.
            vault::upsert_secret(
                transaction,
                &DocumentId::new_v7().to_string(),
                &canonical,
                &sealed,
            )?;
        }
        Ok(Some(enqueued.job.id().to_string()))
    })?;

    let detail = ItemDetail::new(
        item,
        vec![source],
        Vec::new(),
        vec![document],
        vec![revision],
    );
    let mut item = library_item(&detail);
    item.has_secret = has_secret;
    Ok(CaptureTextResult { item, job_id })
}

/// Validate the text of a text/secret capture exactly like [`IwCore::capture_text`].
fn validate_capture_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(IwError::validation("text", "text must not be empty"));
    }
    if text.chars().count() > limits::MAX_TEXT_CHARS {
        return Err(IwError::validation(
            "text",
            format!("text must be at most {} characters", limits::MAX_TEXT_CHARS),
        )
        .with_detail("max_length", limits::MAX_TEXT_CHARS));
    }
    Ok(())
}

/// Validate one vault plaintext before any database work.
///
/// The blank check is on the trimmed form; the bytes that get sealed are always
/// the caller's original string (never a trimmed copy), and the size limit
/// counts UTF-8 bytes like [`Vault::seal`] does.
fn validate_secret(secret: &str) -> Result<()> {
    if secret.trim().is_empty() {
        return Err(IwError::validation("secret", "secret must not be empty"));
    }
    if secret.len() > vault::MAX_SECRET_PLAINTEXT_BYTES {
        return Err(IwError::validation(
            "secret",
            format!(
                "secret must be at most {} bytes",
                vault::MAX_SECRET_PLAINTEXT_BYTES
            ),
        ));
    }
    Ok(())
}

/// The same optimistic-concurrency error shape as
/// `inflow_storage::repositories::update_item_with_revision_guard`.
fn revision_conflict(item_id: ItemId, expected_revision: u32, actual_revision: u32) -> IwError {
    IwError::new(
        ErrorCode::RevisionConflict,
        format!(
            "item revision conflict: expected revision {expected_revision}, \
             database holds revision {actual_revision}"
        ),
    )
    .with_detail("item_id", item_id.to_string())
    .with_detail("expected_revision", expected_revision)
    .with_detail("actual_revision", actual_revision)
}

/// The revision patch of the first revision of a captured text.
fn capture_patch(document_id: DocumentId, content_hash: &str, title: &str) -> JsonMap {
    let mut details = JsonMap::new();
    details.insert(
        "document_id".to_owned(),
        Value::String(document_id.to_string()),
    );
    details.insert(
        "content_hash".to_owned(),
        Value::String(content_hash.to_owned()),
    );
    details.insert("title".to_owned(), Value::String(title.to_owned()));

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_text".to_owned()),
    );
    patch.insert("details".to_owned(), Value::Object(details));
    patch
}

/// Derive the default title of a URL capture, mirroring `_title_from_url`.
///
/// The title is `host + path` (without the trailing slash, query or fragment)
/// and never contains a port or credentials. A long candidate is truncated to
/// [`limits::MAX_TITLE_LENGTH`] characters with a trailing ellipsis before the
/// domain title normalisation runs.
pub(crate) fn url_title(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let after_authority = &rest[authority_end..];
    let path_end = after_authority
        .find(['?', '#'])
        .unwrap_or(after_authority.len());
    let path = after_authority[..path_end].trim_end_matches('/');

    // The hostname of `urlsplit` excludes the userinfo (already refused by the
    // validator) and the port, and is ASCII/lower-cased.
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(bracketed)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    let host = host.to_lowercase();
    let decoded_path = percent_decode_path(path);
    let mut candidate = if decoded_path.is_empty() {
        host
    } else {
        format!("{host}{decoded_path}")
    };
    if candidate.is_empty() {
        candidate = url.to_owned();
    }
    if candidate.chars().count() > limits::MAX_TITLE_LENGTH {
        let prefix: String = candidate
            .chars()
            .take(limits::MAX_TITLE_LENGTH - 1)
            .collect();
        candidate = format!("{}…", prefix.trim_end());
    }
    // `Source::from_parts` and `Item::from_parts` re-validate; the derived title
    // is bounded, so this mirrors the legacy normalisation without failing.
    normalize_title(&candidate).unwrap_or(candidate)
}

fn decode_hex_byte(hi: u8, lo: u8) -> Option<u8> {
    let hex_val = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    Some((hex_val(hi)? << 4) | hex_val(lo)?)
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut pending = Vec::new();
    let mut pending_raw = String::new();
    let mut i = 0usize;

    let flush_pending = |out: &mut String, pending: &mut Vec<u8>, pending_raw: &mut String| {
        if pending.is_empty() {
            return;
        }
        match std::str::from_utf8(pending) {
            Ok(decoded) if !decoded.chars().any(char::is_control) => out.push_str(decoded),
            _ => out.push_str(pending_raw),
        }
        pending.clear();
        pending_raw.clear();
    };

    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(byte) = decode_hex_byte(bytes[i + 1], bytes[i + 2]) {
                pending.push(byte);
                pending_raw.push_str(&raw[i..i + 3]);
                i += 3;
                continue;
            }
        }
        flush_pending(&mut out, &mut pending, &mut pending_raw);
        let ch = raw[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    flush_pending(&mut out, &mut pending, &mut pending_raw);
    out
}

/// The revision patch of the first revision of a captured URL.
pub(crate) fn capture_url_patch(url: &str, title: &str) -> JsonMap {
    let mut details = JsonMap::new();
    details.insert("url".to_owned(), Value::String(url.to_owned()));
    details.insert("title".to_owned(), Value::String(title.to_owned()));

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_url".to_owned()),
    );
    patch.insert("details".to_owned(), Value::Object(details));
    patch
}

/// The revision patch of the first revision of a captured file.
///
/// The absolute path is not duplicated here — the source row owns it — so the
/// patch only records derived, path-safe metadata.
pub(crate) fn capture_file_patch(
    storage_mode: StorageMode,
    sha256: &str,
    object_key: Option<&str>,
    original_name: &str,
) -> JsonMap {
    let mut details = JsonMap::new();
    details.insert(
        "storage_mode".to_owned(),
        Value::String(storage_mode.as_str().to_owned()),
    );
    details.insert("sha256".to_owned(), Value::String(sha256.to_owned()));
    details.insert(
        "original_name".to_owned(),
        Value::String(original_name.to_owned()),
    );
    if let Some(key) = object_key {
        details.insert("object_key".to_owned(), Value::String(key.to_owned()));
    }

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_file".to_owned()),
    );
    patch.insert("details".to_owned(), Value::Object(details));
    patch
}

/// Resolve a caller path to a canonical existing regular file.
///
/// Relative paths resolve against the working directory and `~` expands to the
/// home directory. Error messages never contain the path itself: callers only
/// learn the field and the reason class.
fn resolve_capture_path(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() {
        return Err(IwError::validation("path", "path must be non-empty text"));
    }
    if raw.contains('\0') {
        return Err(IwError::validation(
            "path",
            "path must be text without NUL bytes",
        ));
    }
    let candidate = expand_home(raw);
    let absolute = if candidate.is_absolute() {
        candidate
    } else {
        std::env::current_dir()
            .map_err(|_| IwError::validation("path", "file path cannot be resolved"))?
            .join(&candidate)
    };
    let metadata = std::fs::metadata(&absolute).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => IwError::validation("path", "file does not exist"),
        _ => IwError::validation("path", "file path cannot be inspected"),
    })?;
    if metadata.is_dir() {
        return Err(IwError::new(
            ErrorCode::DirectoryCaptureUnsupported,
            "directory capture is not supported in this milestone",
        ));
    }
    if !metadata.is_file() {
        return Err(IwError::validation(
            "path",
            "path must point to a regular file",
        ));
    }
    std::fs::canonicalize(&absolute)
        .map_err(|_| IwError::validation("path", "file path cannot be resolved"))
}

/// Expand a leading `~` against the home directory (Windows or POSIX).
fn expand_home(raw: &str) -> PathBuf {
    let is_tilde = raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\");
    if !is_tilde {
        return PathBuf::from(raw);
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let rest = raw[1..].trim_start_matches(['/', '\\']);
        let mut path = PathBuf::from(home);
        if !rest.is_empty() {
            path.push(rest);
        }
        return path;
    }
    PathBuf::from(raw)
}

/// The canonical path without a Windows verbatim (`\\?\`) prefix.
///
/// Rust's `canonicalize` returns extended-length paths on Windows; persisted
/// source URIs must keep the normal absolute form the rest of the application
/// (and the file-open path in the parse handler) expects.
fn recorded_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    text.into_owned()
}

/// The final path segment used as the default title and asset original name.
fn capture_file_name(path: &Path) -> Result<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| IwError::validation("path", "file path has no file name"))
}

/// Resolve the effective MIME type from an explicit value or an extension guess.
fn resolve_mime_type(explicit: Option<&str>, file_name: &str) -> Result<String> {
    let guessed = guess_mime_type(file_name).unwrap_or("application/octet-stream");
    normalize_mime_type(explicit, guessed)
}

/// A small local extension → MIME guess (no network and no system configuration).
fn guess_mime_type(file_name: &str) -> Option<&'static str> {
    let extension = Path::new(file_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)?
        .to_ascii_lowercase();
    Some(match extension.as_str() {
        "txt" | "text" | "log" => "text/plain",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "fbx" => "model/vnd.autodesk.fbx",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "obj" => "model/obj",
        "stl" => "model/stl",
        "3mf" => "model/3mf",
        _ => return None,
    })
}

/// Infer the semantic item type from the MIME type, mirroring the legacy helper.
pub(crate) fn infer_item_type(mime_type: &str) -> ItemType {
    if mime_type.starts_with("image/") {
        return ItemType::Image;
    }
    if mime_type.starts_with("audio/") {
        return ItemType::Audio;
    }
    if mime_type.starts_with("video/") {
        return ItemType::Video;
    }
    if mime_type.starts_with("model/")
        || mime_type == "application/vnd.ms-package.3dmanufacturing-3dmodel+xml"
    {
        return ItemType::Model3d;
    }
    if mime_type.starts_with("text/")
        || mime_type == "application/pdf"
        || mime_type == "application/rtf"
        || mime_type.starts_with("application/vnd.openxmlformats-officedocument.")
        || mime_type.starts_with("application/vnd.oasis.opendocument.")
        || matches!(
            mime_type,
            "application/msword" | "application/vnd.ms-excel" | "application/vnd.ms-powerpoint"
        )
    {
        return ItemType::Document;
    }
    ItemType::File
}

/// Stream one file through SHA-256 without loading it whole.
///
/// Errors never contain the path; a file that disappears between validation and
/// hashing is reported as `filesystem_error`.
fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let mut reader = std::fs::File::open(path)
        .map_err(|_| IwError::new(ErrorCode::FilesystemError, "file cannot be read"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; READ_CHUNK];
    let mut size_bytes: u64 = 0;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "file cannot be read"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size_bytes = size_bytes.saturating_add(read as u64);
    }
    Ok((hex_digest(&hasher.finalize()), size_bytes))
}

/// Trim an optional free-form text value; NUL is rejected, blank becomes `None`.
pub(crate) fn clean_optional(value: Option<String>, field: &str) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.contains('\0') {
        return Err(IwError::validation(
            field,
            format!("{field} must not contain NUL bytes"),
        ));
    }
    let trimmed = value.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

pub(crate) fn project_library_item(detail: &ItemDetail) -> LibraryItem {
    library_item(detail)
}

/// Project one persisted `watch_targets` row into the desktop `ItemWatchStatus` DTO.
pub(crate) fn project_item_watch_status(
    record: &WatchTargetRecord,
    storage_mode: StorageMode,
    settings: &WatchSettings,
) -> ItemWatchStatus {
    let effective_enabled = settings.is_record_enabled(record, storage_mode)
        && (settings.watch_network_drives || record.drive_kind != WatchDriveKind::Network);
    ItemWatchStatus {
        watch_mode: record.watch_mode.as_str().to_owned(),
        status: record.status.as_str().to_owned(),
        drive_kind: record.drive_kind.as_str().to_owned(),
        effective_enabled,
        last_synced_at: record.last_synced_at,
        deferred_reason: record.deferred_reason.clone(),
        last_error_code: record.last_error_code.clone(),
    }
}

/// Batch-hydrate `watch_status` onto projected `LibraryItem`s inside one read snapshot.
pub(crate) fn apply_watch_statuses(
    conn: &inflow_storage::db::Connection,
    items: &mut [LibraryItem],
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let ids: Vec<ItemId> = items
        .iter()
        .filter_map(|item| ItemId::parse(&item.id, "item_id").ok())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let targets = watch_store::watch_targets_for_items(conn, &ids)?;
    if targets.is_empty() {
        return Ok(());
    }
    let settings = load_watch_settings_in(conn)?;
    for item in items.iter_mut() {
        let Ok(id) = ItemId::parse(&item.id, "item_id") else {
            continue;
        };
        if let Some(record) = targets.get(&id) {
            item.watch_status = Some(project_item_watch_status(record, item.save_mode, &settings));
        }
    }
    Ok(())
}

/// Map one aggregate detail to the wire DTO shared with the desktop.
///
/// The mapping mirrors the legacy desktop bridge: `content` is the
/// latest-revision canonical text (or `""` when no document exists), the first
/// source decides `kind`/`label`/`location`, and the first asset decides
/// `saveMode` (`inline` when there is none, `reference` for folder sources).
fn library_item(detail: &ItemDetail) -> LibraryItem {
    let item = detail.item();
    LibraryItem {
        id: item.id().to_string(),
        title: item.title().to_owned(),
        primary_type: item.primary_type(),
        content: detail
            .latest_document()
            .map_or_else(String::new, |document| document.canonical_text().to_owned()),
        summary: item.summary().map(str::to_owned),
        tags: item.tags().to_vec(),
        category: item.category().map(str::to_owned),
        format: item.format(),
        source: item_source(detail),
        security_level: item.security_level(),
        cloud_policy: item.cloud_policy(),
        has_secret: false,
        save_mode: save_mode(detail),
        asset_preview: crate::asset_preview::best_asset_preview_for_item(
            item.primary_type(),
            detail.assets(),
        ),
        media_assets: if item.primary_type() == ItemType::Webpage {
            crate::asset_preview::media_assets_for_item(detail.assets())
        } else {
            None
        },
        snapshot_preview: None,
        snapshots: None,
        model_summary: None,
        folder_summary: None,
        watch_status: None,
        linked_webpages: None,
        email_meta: extract_email_item_meta(detail),
        digest_meta: extract_digest_item_meta(detail),
        created_at: item.created_at(),
        updated_at: item.updated_at(),
        revision: item.current_revision(),
        deleted_at: item.deleted_at(),
    }
}

fn extract_email_item_meta(detail: &ItemDetail) -> Option<crate::dto::EmailItemMetaDto> {
    if detail.item().primary_type() != ItemType::Email {
        return None;
    }
    let source = detail.sources().first()?;
    let email_val = source.metadata().get("email")?;
    let mut parsed: crate::dto::EmailItemMetaDto =
        serde_json::from_value(email_val.clone()).ok()?;
    if parsed.subscription_name.is_none() {
        parsed.subscription_name = source
            .metadata()
            .get("subscriptionName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    Some(parsed)
}

fn extract_digest_item_meta(detail: &ItemDetail) -> Option<crate::dto::SubscriptionDigestMetaDto> {
    let source = detail.sources().first()?;
    if source.source_app() != Some(crate::subscriptions::SUBSCRIPTION_DIGEST_SOURCE_APP) {
        return None;
    }
    let val = source.metadata().get("digest")?;
    serde_json::from_value(val.clone()).ok()
}

/// The Python `get`/`info_get` item field shape.
pub(crate) fn item_fields_json(item: &Item) -> Value {
    serde_json::json!({
        "id": item.id().to_string(),
        "title": item.title(),
        "primary_type": item.primary_type().as_str(),
        "category": item.category(),
        "format": item.format().map(|format| format.as_str()),
        "tags": item.tags(),
        "summary": item.summary(),
        "current_revision": item.current_revision(),
        "security_level": item.security_level().as_str(),
        "cloud_policy": item.cloud_policy().as_str(),
        "created_at": item.created_at().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        "updated_at": item.updated_at().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        "deleted_at": item
            .deleted_at()
            .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Micros, false)),
    })
}

/// The Python `get` aggregate detail shape used by `info_get` and the MCP
/// detail facade: item fields plus every source/asset/document/revision row and
/// the latest document id.
pub(crate) fn item_detail_json(detail: &ItemDetail) -> Value {
    let mut fields = match item_fields_json(detail.item()) {
        Value::Object(fields) => fields,
        _other => serde_json::Map::new(),
    };
    let timestamp = |value: chrono::DateTime<chrono::Utc>| {
        value.to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
    };
    fields.insert(
        "sources".to_owned(),
        Value::Array(
            detail
                .sources()
                .iter()
                .map(|source| {
                    serde_json::json!({
                        "id": source.id().to_string(),
                        "kind": source.kind().as_str(),
                        "uri": source.uri(),
                        "captured_at": timestamp(source.captured_at()),
                        "source_app": source.source_app(),
                    })
                })
                .collect(),
        ),
    );
    fields.insert(
        "assets".to_owned(),
        Value::Array(
            detail
                .assets()
                .iter()
                .map(|asset| {
                    serde_json::json!({
                        "id": asset.id().to_string(),
                        "storage_mode": asset.storage_mode().as_str(),
                        "original_name": asset.original_name(),
                        "mime_type": asset.mime_type(),
                        "size_bytes": asset.size_bytes(),
                        "sha256": asset.sha256(),
                        "created_at": timestamp(asset.created_at()),
                        "object_key": asset.object_key(),
                    })
                })
                .collect(),
        ),
    );
    fields.insert(
        "documents".to_owned(),
        Value::Array(
            detail
                .documents()
                .iter()
                .map(|document| {
                    serde_json::json!({
                        "id": document.id().to_string(),
                        "item_id": document.item_id().to_string(),
                        "revision": document.revision(),
                        "canonical_text": document.canonical_text(),
                        "parser_id": document.parser_id(),
                        "parser_version": document.parser_version(),
                        "content_hash": document.content_hash(),
                        "created_at": timestamp(document.created_at()),
                        "source_locator": document.source_locator(),
                    })
                })
                .collect(),
        ),
    );
    fields.insert(
        "latest_document_id".to_owned(),
        detail.latest_document().map_or(Value::Null, |document| {
            Value::String(document.id().to_string())
        }),
    );
    fields.insert(
        "revisions".to_owned(),
        Value::Array(
            detail
                .revisions()
                .iter()
                .map(|revision| {
                    serde_json::json!({
                        "id": revision.id().to_string(),
                        "item_id": revision.item_id().to_string(),
                        "revision": revision.revision(),
                        "patch": Value::Object(revision.patch().clone()),
                        "actor": revision.actor().as_str(),
                        "created_at": timestamp(revision.created_at()),
                    })
                })
                .collect(),
        ),
    );
    Value::Object(fields)
}

pub(crate) fn soft_delete_item_in_tx(
    transaction: &inflow_storage::vectors::WriteTransaction<'_>,
    parsed: ItemId,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<bool> {
    let Some(item) = repositories::get_item(transaction, parsed, false)? else {
        return Ok(false);
    };
    let created_at = item.created_at();
    let deleted = item
        .with_timestamps(created_at, now.max(created_at))?
        .with_deleted_at(Some(now));
    if !repositories::update_item(transaction, &deleted)? {
        return Ok(false);
    }
    let canonical = parsed.to_string();
    watch_store::disable_watch_target(transaction, parsed, now)?;
    sub_store::mark_subscription_items_deleted_for_item(transaction, parsed, now)?;
    store::delete_pipeline_relations_for_item(transaction, parsed)?;
    for mut narrative in store::narratives_for_item(transaction, parsed)? {
        if narrative.origin != NARRATIVE_ORIGIN_AGENT {
            continue;
        }
        narrative.item_ids.retain(|id| id != &canonical);
        if narrative.item_ids.is_empty() {
            store::delete_narrative(transaction, &narrative.id)?;
        } else {
            narrative.status = NARRATIVE_STATUS_STALE.to_owned();
            narrative.revision = narrative.revision.saturating_add(1);
            narrative.updated_at = now;
            store::update_narrative(transaction, &narrative)?;
        }
    }
    Ok(true)
}

/// Describe where the item came from, exactly like the legacy desktop mapping.
///
/// `label_kind` is populated only for built-in placeholder labels and known
/// capture channels so callers can localize them without colliding with real
/// file names, directory names, or hosts.
fn item_source(detail: &ItemDetail) -> ItemSource {
    let Some(source) = detail.sources().first() else {
        return ItemSource {
            kind: SourceKind::Text,
            label: UNKNOWN_SOURCE_LABEL.to_owned(),
            label_kind: Some("unknown".to_owned()),
            location: None,
        };
    };

    let location = Some(source.uri().to_owned()).filter(|uri| {
        !uri.is_empty()
            && !uri.starts_with("inline-image:")
            && !uri.starts_with("email:")
            && !uri.starts_with("subscription:")
            && !uri.starts_with("subscription-digest:")
    });
    let sub_name = source
        .metadata()
        .get("subscriptionName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (label, label_kind) = match source.source_app() {
        Some("subscription_feed") => (
            sub_name
                .map(str::to_owned)
                .or_else(|| location.as_deref().and_then(url_host))
                .unwrap_or_else(|| "RSS 订阅".to_owned()),
            Some("subscription_feed".to_owned()),
        ),
        Some("subscription_email") => (
            sub_name
                .map(str::to_owned)
                .unwrap_or_else(|| "邮件订阅".to_owned()),
            Some("subscription_email".to_owned()),
        ),
        Some("subscription_webpage") => (
            sub_name
                .map(str::to_owned)
                .or_else(|| location.as_deref().and_then(url_host))
                .unwrap_or_else(|| "网页监控".to_owned()),
            Some("subscription_webpage".to_owned()),
        ),
        Some("subscription_digest") => (
            sub_name
                .map(str::to_owned)
                .unwrap_or_else(|| "订阅简报".to_owned()),
            Some("subscription_digest".to_owned()),
        ),
        _ => match source.kind() {
            SourceKind::File => match detail
                .assets()
                .first()
                .map(|asset| asset.original_name().to_owned())
                .or_else(|| location.as_deref().and_then(file_name))
            {
                Some(name) => (name, None),
                None => (FILE_SOURCE_LABEL.to_owned(), Some("file".to_owned())),
            },
            SourceKind::Folder => match location.as_deref().and_then(file_name) {
                Some(name) => (name, None),
                None => (FOLDER_SOURCE_LABEL.to_owned(), Some("folder".to_owned())),
            },
            SourceKind::Url => match location.as_deref().and_then(url_host) {
                Some(host) => (host, None),
                None => (URL_SOURCE_LABEL.to_owned(), Some("url".to_owned())),
            },
            SourceKind::Text => match source.source_app() {
                Some("selection_popup") => {
                    ("划词添加".to_owned(), Some("selection_popup".to_owned()))
                }
                Some("browser_extension") => (
                    "浏览器扩展".to_owned(),
                    Some("browser_extension".to_owned()),
                ),
                Some("os_context_menu") => (
                    "系统右键菜单".to_owned(),
                    Some("os_context_menu".to_owned()),
                ),
                Some("macos_service") => ("系统服务".to_owned(), Some("macos_service".to_owned())),
                _ => (TEXT_SOURCE_LABEL.to_owned(), Some("manual".to_owned())),
            },
        },
    };
    ItemSource {
        kind: source.kind(),
        label,
        label_kind,
        location,
    }
}

/// How the original bytes are retained; folder sources stay `reference`, and
/// items without an asset are `inline`.
fn save_mode(detail: &ItemDetail) -> StorageMode {
    if let Some(asset) = detail.assets().first() {
        return asset.storage_mode();
    }
    if detail
        .sources()
        .first()
        .is_some_and(|source| source.kind() == SourceKind::Folder)
    {
        return StorageMode::Reference;
    }
    StorageMode::Inline
}

/// The last non-empty path segment of `uri`.
fn file_name(uri: &str) -> Option<String> {
    uri.rsplit(['\\', '/'])
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
}

/// The non-empty host part of a URL, if present.
fn url_host(uri: &str) -> Option<String> {
    let without_scheme = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    (!host.is_empty()).then(|| host.to_owned())
}

/// Validate one page size and attach the same details the legacy service used.
fn checked_limit(value: u32, maximum: u32) -> Result<u32> {
    if value < 1 || value > maximum {
        return Err(
            IwError::validation("limit", format!("limit must be between 1 and {maximum}"))
                .with_detail("max", maximum),
        );
    }
    Ok(value)
}

/// Trim one explicit category filter, rejecting a blank one.
///
/// The category filter is opt-in: callers omit it (or send `null`) to keep the
/// unfiltered behaviour. An explicitly supplied blank string is a caller bug, so
/// it is a `validation_error` instead of being silently treated as "no filter" —
/// otherwise a stale selection in the UI would quietly widen the page.
fn normalized_category(category: &str) -> Result<String> {
    let trimmed = category.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            "category",
            "category must not be blank",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Lower-case SHA-256 hex digest of the exact text bytes.
fn sha256_hex(value: &str) -> String {
    hex_digest(&Sha256::digest(value.as_bytes()))
}

/// Lower-case hex encoding of a digest.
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

    /// The desktop worker registers exactly the worker-tagged rows of the domain
    /// table, in declaration order: the seven known types and nothing else.
    ///
    /// A new `JobType` needs a `worker = true` row *and* an arm in
    /// [`WorkerHandlers::build`]'s exhaustive match; this test pins the set the
    /// registry and the pool see.
    #[test]
    fn worker_job_types_come_from_the_domain_table() {
        let from_table: Vec<JobType> = JOB_TYPE_SPECS
            .iter()
            .filter(|spec| spec.worker)
            .map(|spec| spec.job_type)
            .collect();
        let worker = worker_job_types();
        assert_eq!(
            worker, from_table,
            "the set must come from the domain table"
        );
        assert_eq!(
            worker,
            vec![
                JobType::ParseDocument,
                JobType::AnalyzeFolder,
                JobType::FetchWebpage,
                JobType::EmbedDocument,
                JobType::ProcessPipeline,
                JobType::MemoryBootstrap,
                JobType::MemoryRebuild,
                JobType::MemoryVerify,
                JobType::MemoryCleanup,
            ],
            "the registered set and order must stay stable"
        );
        assert_eq!(worker.len(), 9);
        assert_eq!(
            worker.len(),
            JobType::ALL.len(),
            "every known job type must be worker-executable while the table says so"
        );
    }

    #[test]
    fn url_title_decodes_utf8_percent_encoding_without_altering_ascii_urls() {
        assert_eq!(
            url_title("https://baike.baidu.com/item/%E8%8B%B1%E5%9B%BD/15529659"),
            "baike.baidu.com/item/英国/15529659"
        );
        assert_eq!(
            url_title("https://example.com/articles/intro/"),
            "example.com/articles/intro"
        );
        assert_eq!(
            url_title("https://example.com/bad%FF%00path"),
            "example.com/bad%FF%00path"
        );
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn worker_file_lock_enforces_single_owner_and_persists_prev_owner() {
        let temp = inflow_testkit::TempDataDir::new();
        let tmp_dir = temp.join("tmp");
        let owner_id = "11111111-1111-4111-8111-111111111111";

        let mut first = WorkerFileLock::acquire(&tmp_dir)
            .expect("first lock attempt succeeds")
            .expect("worker file lock must be acquired");
        assert_eq!(first.prev_owner_id, None);
        first.record_owner(owner_id);

        let err = match WorkerFileLock::acquire(&tmp_dir) {
            Ok(_) => panic!("concurrent lock must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.code(), ErrorCode::JobStateError);
        assert_eq!(err.details()["name"], WORKER_LOCK_NAME);
        assert_eq!(err.details()["reason"], "already_running");

        // Simulating crash without clear(): next acquire recovers previous owner ID.
        drop(first);
        let mut second = WorkerFileLock::acquire(&tmp_dir)
            .expect("re-acquire after drop")
            .expect("worker file lock available after release");
        assert_eq!(second.prev_owner_id.as_deref(), Some(owner_id));

        second.clear();
        drop(second);
        let third = WorkerFileLock::acquire(&tmp_dir)
            .expect("re-acquire after clear")
            .expect("worker file lock available after clear");
        assert_eq!(third.prev_owner_id, None);
    }

    #[test]
    fn untitled_note_matches_runtime_locale() {
        assert_eq!(untitled_note(Locale::ZhCn), "未命名笔记");
        assert_eq!(untitled_note(Locale::En), "Untitled note");
    }

    #[test]
    fn url_host_returns_none_when_missing_and_extracts_host_otherwise() {
        assert_eq!(
            url_host("https://example.com/a?b=1").as_deref(),
            Some("example.com")
        );
        assert_eq!(url_host("https://"), None);
        assert_eq!(url_host(""), None);
    }

    #[test]
    fn item_source_sets_label_kind_only_for_builtin_placeholders() {
        let now = utc_now();
        let make_item = || Item::new(ItemId::new_v7(), "Demo").expect("item");

        let no_source =
            ItemDetail::new(make_item(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let src = item_source(&no_source);
        assert_eq!(src.label, UNKNOWN_SOURCE_LABEL);
        assert_eq!(src.label_kind.as_deref(), Some("unknown"));

        for (app, expected_label, expected_kind) in [
            (None, TEXT_SOURCE_LABEL, "manual"),
            (Some("selection_popup"), "划词添加", "selection_popup"),
            (Some("browser_extension"), "浏览器扩展", "browser_extension"),
            (Some("os_context_menu"), "系统右键菜单", "os_context_menu"),
            (Some("macos_service"), "系统服务", "macos_service"),
        ] {
            let item = make_item();
            let source = Source::from_parts(
                SourceId::new_v7(),
                item.id(),
                SourceKind::Text,
                "inline:demo",
                now,
                app,
                JsonMap::new(),
            )
            .expect("text source");
            let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), Vec::new());
            let projected = item_source(&detail);
            assert_eq!(projected.label, expected_label);
            assert_eq!(projected.label_kind.as_deref(), Some(expected_kind));
        }

        // Subscription synthetic URIs hide internal locators and preserve label_kind placeholders.
        for (uri, app, expected_label, expected_kind) in [
            (
                "subscription:sub1:item1",
                "subscription_feed",
                "RSS 订阅",
                "subscription_feed",
            ),
            (
                "email:msg-1",
                "subscription_email",
                "邮件订阅",
                "subscription_email",
            ),
            (
                "subscription:sub1:item1",
                "subscription_webpage",
                "网页监控",
                "subscription_webpage",
            ),
            (
                "subscription-digest:dig1/run1",
                "subscription_digest",
                "订阅简报",
                "subscription_digest",
            ),
        ] {
            let item = make_item();
            let source = Source::from_parts(
                SourceId::new_v7(),
                item.id(),
                SourceKind::Text,
                uri,
                now,
                Some(app),
                JsonMap::new(),
            )
            .expect("subscription source");
            let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), Vec::new());
            let projected = item_source(&detail);
            assert_eq!(projected.label, expected_label);
            assert_eq!(projected.label_kind.as_deref(), Some(expected_kind));
            assert_eq!(projected.location, None);
        }

        // Synthetic/root/hostless uris fall back to placeholder + label_kind.
        for (kind, uri, expected_label, expected_kind) in [
            (
                SourceKind::File,
                "inline-image:1",
                FILE_SOURCE_LABEL,
                "file",
            ),
            (SourceKind::Folder, "/", FOLDER_SOURCE_LABEL, "folder"),
            (SourceKind::Url, "https://", URL_SOURCE_LABEL, "url"),
        ] {
            let item = make_item();
            let source = Source::from_parts(
                SourceId::new_v7(),
                item.id(),
                kind,
                uri,
                now,
                None,
                JsonMap::new(),
            )
            .expect("placeholder source");
            let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), Vec::new());
            let projected = item_source(&detail);
            assert_eq!(projected.label, expected_label);
            assert_eq!(projected.label_kind.as_deref(), Some(expected_kind));
        }

        // Real filename even literally named "本地文件" must NOT set label_kind.
        for (kind, uri, expected_label) in [
            (SourceKind::File, "C:\\docs\\本地文件", "本地文件"),
            (SourceKind::Folder, "/Users/demo/notes", "notes"),
            (
                SourceKind::Url,
                "https://docs.example.com/guide",
                "docs.example.com",
            ),
        ] {
            let item = make_item();
            let source = Source::from_parts(
                SourceId::new_v7(),
                item.id(),
                kind,
                uri,
                now,
                None,
                JsonMap::new(),
            )
            .expect("real source");
            let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), Vec::new());
            let projected = item_source(&detail);
            assert_eq!(projected.label, expected_label);
            assert_eq!(projected.label_kind, None);
            let json = serde_json::to_value(&projected).expect("serialize source");
            assert!(json.get("labelKind").is_none());
        }
    }
}
