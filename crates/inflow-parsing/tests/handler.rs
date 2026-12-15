//! Real `parse_document` handler integration tests.
//!
//! Every test uses a real SQLite database, real object-store files, real source
//! files and the real `JobQueue`/`Worker`; there is no mock persistence. The
//! concurrency tests use a deliberately blocking parser to hold the parse phase
//! open while a second thread mutates the database, which is the only way to
//! exercise "commit re-checks the job and revision" against a real ledger.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use sha2::{Digest, Sha256};

use inflow_domain::enums::{
    CloudPolicy, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{AssetId, ItemId, SourceId};
use inflow_domain::models::{Asset, Document, Item, JsonMap, Source};
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Result as IWResult};
use inflow_jobs::models::{Job, JobListQuery};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::worker::{HandlerRegistry, JobHandler};
use inflow_jobs::Worker;
#[cfg(windows)]
use inflow_parsing::build_worker_registry;
use inflow_parsing::{
    build_default_registry, ParseHandler, ParseInput, ParsedDocument, Parser, ParserCapabilities,
    ParserRegistry, ParsingSettings, TextChunker,
};
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_storage::search::search_chunks;
use inflow_testkit::TempDataDir;

const LEASE_SECONDS: u32 = 300;

fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// A test world with one real database, object store and job queue.
struct Fixture {
    dir: TempDataDir,
    db: Arc<Db>,
    objects: ObjectStore,
    queue: JobQueue,
}

/// One seeded item with its persisted asset (the source row is persisted too).
struct Seeded {
    item: Item,
    asset: Asset,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open the test database"));
        index::ensure_current(&db, &TextChunker::new()).expect("prepare the chunk index");
        let objects = ObjectStore::new(dir.join("objects"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            dir,
            db,
            objects,
            queue,
        }
    }

    fn seed_item(&self, title: &str, item_type: ItemType) -> Item {
        let now = utc_now();
        let item = Item::from_parts(
            ItemId::new_v7(),
            title,
            item_type,
            SecurityLevel::Normal,
            CloudPolicy::LocalOnly,
            1,
            now,
            now,
            None,
            None,
            None,
            &[],
            None,
        )
        .expect("valid item");
        self.db
            .write(|tx| repositories::insert_item(tx, &item))
            .expect("insert the item");
        item
    }

    fn seed_managed(
        &self,
        title: &str,
        original_name: &str,
        mime_type: &str,
        data: &[u8],
        recorded_source: &str,
    ) -> Seeded {
        let item = self.seed_item(title, ItemType::Document);
        let stored = self.objects.put_bytes(data).expect("store the object");
        let now = utc_now();
        let asset = Asset::from_parts(
            AssetId::new_v7(),
            item.id(),
            StorageMode::Managed,
            original_name,
            mime_type,
            stored.size_bytes(),
            stored.sha256(),
            now,
            Some(stored.key()),
        )
        .expect("valid managed asset");
        let source = self.seed_source(&item, SourceKind::File, recorded_source, JsonMap::new());
        self.db
            .write(|tx| {
                repositories::add_source(tx, &source)?;
                repositories::add_asset(tx, &asset)
            })
            .expect("persist the managed source and asset");
        Seeded { item, asset }
    }

    fn seed_reference(
        &self,
        title: &str,
        path: &std::path::Path,
        recorded_uri: Option<&str>,
    ) -> Seeded {
        let item = self.seed_item(title, ItemType::Document);
        let data = std::fs::read(path).expect("read the reference file");
        let original_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .expect("reference file name");
        let now = utc_now();
        let asset = Asset::from_parts(
            AssetId::new_v7(),
            item.id(),
            StorageMode::Reference,
            &original_name,
            mime_type_for(&original_name),
            u64::try_from(data.len()).expect("fixture size"),
            &sha256_hex(&data),
            now,
            None,
        )
        .expect("valid reference asset");
        let uri = recorded_uri.map_or_else(|| path.to_string_lossy().into_owned(), str::to_owned);
        let source = self.seed_source(&item, SourceKind::File, &uri, JsonMap::new());
        self.db
            .write(|tx| {
                repositories::add_source(tx, &source)?;
                repositories::add_asset(tx, &asset)
            })
            .expect("persist the reference source and asset");
        Seeded { item, asset }
    }

    fn seed_source(&self, item: &Item, kind: SourceKind, uri: &str, metadata: JsonMap) -> Source {
        Source::from_parts(
            SourceId::new_v7(),
            item.id(),
            kind,
            uri,
            utc_now(),
            None,
            metadata,
        )
        .expect("valid source")
    }

    fn write_file(&self, name: &str, data: &[u8]) -> PathBuf {
        let sources = self.dir.join("sources");
        std::fs::create_dir_all(&sources).expect("create the source directory");
        let path = sources.join(name);
        std::fs::write(&path, data).expect("write the source file");
        path
    }

    fn enqueue(&self, item_id: ItemId) -> Job {
        self.queue
            .enqueue_item(item_id, 0, Utc::now())
            .expect("enqueue the parse job")
    }

    fn worker(&self, registry: ParserRegistry) -> Worker {
        let handler = ParseHandler::try_new(
            Arc::clone(&self.db),
            self.objects.clone(),
            Arc::new(registry),
        )
        .expect("build the parse handler");
        let mut handlers = HandlerRegistry::new();
        handlers.register(handler).expect("register the handler");
        Worker::new(self.queue.clone(), handlers)
    }

    fn run(&self, registry: ParserRegistry) -> Vec<Job> {
        let worker = self.worker(registry);
        let mut processed = Vec::new();
        // Only parse jobs are claimed here. A successful parse also enqueues an
        // embed_document job, which is deliberately left queued: the real
        // embedding handler and the two-handler worker pass are covered by the
        // inflow-core integration tests.
        for _ in 0..10 {
            let now = Utc::now();
            let Some(job) = self
                .queue
                .claim_next(now, LEASE_SECONDS, Some(JobType::ParseDocument))
                .expect("claim the next parse job")
            else {
                break;
            };
            processed.push(
                worker
                    .process_job(&job, now)
                    .expect("process the parse job"),
            );
        }
        processed
    }

    /// Every persisted job of one type, newest first.
    fn jobs_of_type(&self, job_type: JobType) -> Vec<Job> {
        self.queue
            .list(&JobListQuery::default().with_job_type(job_type))
            .expect("list jobs of one type")
    }

    fn documents(&self, item_id: ItemId) -> Vec<Document> {
        self.db
            .read(|connection| repositories::documents_for_item(connection, item_id))
            .expect("read documents")
    }

    fn stored_item(&self, item_id: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item_id, true))
            .expect("read item")
            .expect("item exists")
    }

    fn chunks(
        &self,
        document_id: inflow_domain::ids::DocumentId,
    ) -> Vec<inflow_domain::models::DocumentChunk> {
        let generation = self
            .db
            .read(index::active_generation)
            .expect("active generation");
        self.db
            .read(|connection| {
                repositories::chunks_for_document(connection, document_id, generation)
            })
            .expect("read chunks")
    }

    fn search(&self, query: &str) -> Vec<inflow_domain::retrieval::ChunkSearchHit> {
        let generation = self
            .db
            .read(index::active_generation)
            .expect("active generation");
        self.db
            .read(|connection| {
                search_chunks(connection, query, 10, generation, &SearchFilters::none())
            })
            .expect("search the chunk index")
    }

    fn count(&self, table: &str) -> i64 {
        self.db
            .read(|connection| {
                Ok(connection
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .expect("count rows"))
            })
            .expect("read a count")
    }

    fn job(&self, job_id: inflow_domain::ids::JobId) -> Job {
        self.queue.get(job_id).expect("read the job")
    }

    /// Fail if a persisted job error contains a path or a marker secret.
    fn assert_job_error_is_safe(&self, job: &Job) {
        let message = job.error_message().unwrap_or_default();
        assert!(!message.is_empty(), "a failed job must record an error");
        for forbidden in [
            self.dir.path().to_string_lossy().into_owned(),
            "secret-marker".to_owned(),
            String::from("iw-should-never-appear"),
        ] {
            assert!(
                !message.contains(&forbidden),
                "job error leaked {forbidden:?}: {message}"
            );
        }
        for forbidden in ["C:\\", "\\\\?\\", "/tmp/", "/home/"] {
            assert!(
                !message.contains(forbidden),
                "job error leaked a filesystem path: {message}"
            );
        }
    }
}

fn mime_type_for(name: &str) -> &'static str {
    if name.ends_with(".txt") {
        "text/plain"
    } else if name.ends_with(".md") {
        "text/markdown"
    } else if name.ends_with(".wav") {
        "audio/wav"
    } else {
        "application/octet-stream"
    }
}

fn default_registry() -> ParserRegistry {
    build_default_registry(&ParsingSettings::default()).expect("default registry")
}

fn custom_registry(parser: Arc<dyn Parser>) -> ParserRegistry {
    let mut registry = ParserRegistry::new();
    registry.register(parser).expect("register the parser");
    registry
}

#[test]
fn managed_text_commits_document_fts_chunks_and_classification_in_one_job() {
    let fixture = Fixture::new();
    let text = "# 会议纪要\n\nmanaged needle 内容。\n\n第二段。";
    let seeded = fixture.seed_managed(
        "用户自定义标题",
        "report.txt",
        "text/plain",
        text.as_bytes(),
        r"C:\recorded\report.txt",
    );
    let job = fixture.enqueue(seeded.item.id());
    assert_eq!(job.status(), JobStatus::Queued);
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    let finished = &jobs[0];
    assert_eq!(finished.id(), job.id());
    assert_eq!(finished.status(), JobStatus::Succeeded);
    assert_eq!(finished.progress(), 100);
    assert_eq!(finished.attempts(), 1);
    assert_eq!(finished.error_code(), None);
    assert_eq!(finished.lease_expires_at(), None);

    let documents = fixture.documents(seeded.item.id());
    assert_eq!(documents.len(), 1);
    let document = &documents[0];
    assert_eq!(document.revision(), 1);
    assert_eq!(document.canonical_text(), text);
    assert_eq!(document.parser_id(), "builtin.text");
    assert_eq!(document.parser_version(), "1");
    assert_eq!(document.content_hash(), sha256_hex(text.as_bytes()));
    assert!(
        document
            .source_locator()
            .is_some_and(|locator| locator.starts_with("object:")),
        "managed locator must come from the object key: {:?}",
        document.source_locator()
    );

    // No new item revision is fabricated by the derived commit.
    let revisions = fixture
        .db
        .read(|connection| repositories::revisions_for_item(connection, seeded.item.id()))
        .expect("revisions");
    assert_eq!(revisions.len(), 0, "the M3 handler writes no revision row");

    // The chunk index holds one chunk with the frozen chunker version, and the
    // FTS body is searchable.
    let chunks = fixture.chunks(document.id());
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].ordinal(), 0);
    assert_eq!(chunks[0].chunker_version(), "1");
    assert!(chunks[0].content().contains("managed needle"));
    assert_eq!(chunks[0].heading(), Some("会议纪要"));
    let hits = fixture.search("managed needle");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id(), seeded.item.id());

    // Classification is derived from the parsed text, while the user title is
    // never rewritten.
    let stored = fixture.stored_item(seeded.item.id());
    assert_eq!(stored.title(), "用户自定义标题");
    assert_eq!(stored.category(), Some("文档"));
    assert_eq!(stored.format(), Some(ItemFormat::Text));
    assert!(
        stored.tags().contains(&"会议".to_owned()),
        "keyword tags: {:?}",
        stored.tags()
    );
    assert_eq!(stored.current_revision(), 1);
    assert_eq!(stored.security_level(), SecurityLevel::Normal);

    // Persisted asset/source rows are untouched by the commit.
    let assets = fixture
        .db
        .read(|connection| repositories::assets_for_item(connection, seeded.item.id()))
        .expect("assets");
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].sha256(), sha256_hex(text.as_bytes()));
    let sources = fixture
        .db
        .read(|connection| repositories::sources_for_item(connection, seeded.item.id()))
        .expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].uri(), r"C:\recorded\report.txt");

    // The parse success enqueued exactly one derived embedding job and one
    // semantic pipeline job for this item/revision; they stay queued because
    // this harness only claims parse jobs (the core pass registers all three).
    let embeds = fixture.jobs_of_type(JobType::EmbedDocument);
    assert_eq!(embeds.len(), 1);
    assert_eq!(embeds[0].status(), JobStatus::Queued);
    assert_eq!(embeds[0].item_id(), Some(seeded.item.id()));
    assert_eq!(embeds[0].item_revision(), Some(1));
    let pipelines = fixture.jobs_of_type(JobType::ProcessPipeline);
    assert_eq!(pipelines.len(), 1);
    assert_eq!(pipelines[0].status(), JobStatus::Queued);
    assert_eq!(pipelines[0].item_id(), Some(seeded.item.id()));
    assert_eq!(pipelines[0].item_revision(), Some(1));
}

#[test]
fn current_revision_with_a_document_succeeds_without_parsing_again() {
    let fixture = Fixture::new();
    let item = fixture.seed_item("早已解析的条目", ItemType::Document);
    let existing_text = "already committed canonical text";
    let document = Document::from_parts(
        inflow_domain::ids::DocumentId::new_v7(),
        item.id(),
        1,
        existing_text,
        "core.text",
        "1",
        &sha256_hex(existing_text.as_bytes()),
        utc_now(),
        None,
    )
    .expect("valid document");
    fixture
        .db
        .write(|tx| repositories::add_document(tx, &document, item.title()))
        .expect("seed the existing document");

    let first = fixture.enqueue(item.id());
    let jobs = fixture.run(ParserRegistry::new());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(jobs[0].id(), first.id());

    let documents = fixture.documents(item.id());
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id(), document.id());
    assert_eq!(documents[0].canonical_text(), existing_text);
    assert!(fixture.chunks(document.id()).is_empty());

    // A second explicit job for the same item is idempotent as well.
    fixture
        .queue
        .enqueue(
            item.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("handler-idempotent-second"),
            Utc::now(),
        )
        .expect("enqueue the second job");
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(fixture.documents(item.id()).len(), 1);

    // Both idempotent paths ensure one and the same embed + pipeline job: the
    // second parse deduplicates onto the first jobs' idempotency keys.
    let embeds = fixture.jobs_of_type(JobType::EmbedDocument);
    assert_eq!(embeds.len(), 1);
    assert_eq!(embeds[0].status(), JobStatus::Queued);
    assert_eq!(embeds[0].item_id(), Some(item.id()));
    assert_eq!(embeds[0].item_revision(), Some(1));
    assert_eq!(fixture.jobs_of_type(JobType::ProcessPipeline).len(), 1);
}

#[test]
fn managed_object_must_exist_and_match_its_recorded_digest_and_size() {
    let fixture = Fixture::new();
    let seeded = fixture.seed_managed(
        "对象校验",
        "report.txt",
        "text/plain",
        b"managed object bytes",
        r"C:\recorded\report.txt",
    );
    let object_path = fixture
        .objects
        .path_for(seeded.asset.object_key().expect("managed key"))
        .expect("object path");

    // Missing object: stable failure, original metadata preserved.
    std::fs::remove_file(&object_path).expect("remove the object");
    let job = fixture.enqueue(seeded.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("object_store_error"));
    fixture.assert_job_error_is_safe(&jobs[0]);
    assert!(fixture.documents(seeded.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "a failed parse must not enqueue an embedding"
    );
    let stored = fixture.stored_item(seeded.item.id());
    assert_eq!(stored.current_revision(), 1);

    // Corrupt object with different bytes: digest/size mismatch is fatal.
    std::fs::write(&object_path, b"tampered bytes!").expect("corrupt the object");
    let corrupt = fixture
        .queue
        .enqueue(
            seeded.item.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("handler-corrupt-object"),
            Utc::now(),
        )
        .expect("enqueue the second job")
        .job;
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), corrupt.id());
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("object_store_error"));
    fixture.assert_job_error_is_safe(&jobs[0]);
    assert!(fixture.documents(seeded.item.id()).is_empty());

    // A manifest that exceeds the 5 MiB document input budget is fatal before
    // any parser sees the bytes.
    let oversized = vec![b'a'; inflow_domain::limits::MAX_INPUT_BYTES + 1];
    let big = fixture.seed_managed(
        "超大对象",
        "big.txt",
        "text/plain",
        &oversized,
        r"C:\recorded\big.txt",
    );
    fixture.enqueue(big.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("input_too_large"));
    assert!(fixture.documents(big.item.id()).is_empty());
}

#[test]
fn reference_items_read_only_their_own_recorded_source_and_fail_stably() {
    let fixture = Fixture::new();
    let path = fixture.write_file("linked.txt", b"reference needle content\n");
    let seeded = fixture.seed_reference("引用文件", &path, None);
    let job = fixture.enqueue(seeded.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);

    let documents = fixture.documents(seeded.item.id());
    assert_eq!(documents.len(), 1);
    let document = &documents[0];
    assert_eq!(document.canonical_text(), "reference needle content\n");
    assert_eq!(document.parser_id(), "builtin.text");
    assert_eq!(
        document.source_locator(),
        Some("reference:linked.txt"),
        "the locator is the recorded file name, not the full path"
    );
    assert!(!document
        .source_locator()
        .unwrap_or_default()
        .contains(&fixture.dir.path().to_string_lossy().into_owned()));
    assert_eq!(fixture.search("reference needle").len(), 1);
    // The source file was only read.
    assert_eq!(
        std::fs::read(&path).expect("read the source"),
        b"reference needle content\n"
    );

    // A deleted reference file is a stable fatal failure; the item/asset/source
    // rows and the recorded URI survive.
    let gone = fixture.write_file("gone.txt", b"temporary reference\n");
    let gone_item = fixture.seed_reference("已删除引用", &gone, None);
    std::fs::remove_file(&gone).expect("delete the reference");
    fixture.enqueue(gone_item.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("filesystem_error"));
    assert!(jobs[0]
        .error_message()
        .unwrap_or_default()
        .contains("no longer exists"));
    fixture.assert_job_error_is_safe(&jobs[0]);
    assert!(fixture.documents(gone_item.item.id()).is_empty());
    let assets = fixture
        .db
        .read(|connection| repositories::assets_for_item(connection, gone_item.item.id()))
        .expect("assets");
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].storage_mode(), StorageMode::Reference);
    let sources = fixture
        .db
        .read(|connection| repositories::sources_for_item(connection, gone_item.item.id()))
        .expect("sources");
    assert_eq!(sources[0].uri(), gone.to_string_lossy().as_ref());

    // A non-absolute recorded URI is rejected instead of being resolved against
    // the process working directory.
    let relative = fixture.write_file("relative.txt", b"relative reference\n");
    let relative_item = fixture.seed_reference("相对路径", &relative, Some("relative.txt"));
    fixture.enqueue(relative_item.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("invalid_input"));
    assert!(fixture.documents(relative_item.item.id()).is_empty());
}

#[test]
fn reference_without_a_file_source_fails_without_reading_the_asset() {
    let fixture = Fixture::new();
    let item = fixture.seed_item("无文件来源", ItemType::Document);
    let now = utc_now();
    let asset = Asset::from_parts(
        AssetId::new_v7(),
        item.id(),
        StorageMode::Reference,
        "missing.txt",
        "text/plain",
        3,
        &"a".repeat(64),
        now,
        None,
    )
    .expect("valid reference asset");
    let source = fixture.seed_source(
        &item,
        SourceKind::Url,
        "https://example.com/article",
        JsonMap::new(),
    );
    fixture
        .db
        .write(|tx| {
            repositories::add_source(tx, &source)?;
            repositories::add_asset(tx, &asset)
        })
        .expect("persist rows");

    fixture.enqueue(item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("invalid_input"));
    assert!(jobs[0]
        .error_message()
        .unwrap_or_default()
        .contains("no recorded file source"));
    assert!(fixture.documents(item.id()).is_empty());
}

#[test]
fn inline_deleted_secret_and_assetless_items_fail_without_derived_data() {
    let fixture = Fixture::new();

    // 1. Inline-only item (`capture_text` shape): no parseable asset.
    let inline_item = fixture.seed_item("内联笔记", ItemType::Note);
    let inline_source = fixture.seed_source(
        &inline_item,
        SourceKind::Text,
        &format!("inline:{}", inline_item.id()),
        JsonMap::new(),
    );
    fixture
        .db
        .write(|tx| repositories::add_source(tx, &inline_source))
        .expect("persist inline source");
    let inline_job = fixture.enqueue(inline_item.id());

    // 2. Job queued while the item existed, item soft-deleted before the pass.
    let deleted = fixture.seed_managed(
        "将被软删除",
        "deleted.txt",
        "text/plain",
        b"deleted bytes",
        r"C:\recorded\deleted.txt",
    );
    let deleted_job = fixture.enqueue(deleted.item.id());
    fixture
        .db
        .write(|tx| {
            let stored =
                repositories::get_item(tx, deleted.item.id(), false)?.expect("stored item");
            let removed = stored.with_deleted_at(Some(utc_now()));
            repositories::update_item(tx, &removed)?;
            Ok(())
        })
        .expect("soft delete the item");

    // 3. Secret item.
    let secret = fixture.seed_managed(
        "秘密条目",
        "secret.txt",
        "text/plain",
        b"secret-marker bytes",
        r"C:\recorded\secret.txt",
    );
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE items SET security_level = 'secret' WHERE id = ?1",
                [secret.item.id().to_string()],
            )
            .map_err(|error| IwError::storage(format!("update security level: {error}")))?;
            Ok(())
        })
        .expect("mark the item secret");
    let secret_job = fixture.enqueue(secret.item.id());

    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 3);
    for job in &jobs {
        assert_eq!(job.status(), JobStatus::Failed, "{job:?}");
        fixture.assert_job_error_is_safe(job);
    }
    let inline_result = fixture.job(inline_job.id());
    assert_eq!(inline_result.error_code(), Some("invalid_input"));
    assert!(inline_result
        .error_message()
        .unwrap_or_default()
        .contains("no managed or reference file asset"));
    let deleted_result = fixture.job(deleted_job.id());
    assert_eq!(deleted_result.error_code(), Some("item_not_found"));
    let secret_result = fixture.job(secret_job.id());
    assert_eq!(secret_result.error_code(), Some("secret_not_supported"));
    assert_eq!(
        fixture.documents(inline_item.id()).len(),
        0,
        "inline items must not gain a parsed document"
    );
    assert_eq!(fixture.documents(deleted.item.id()).len(), 0);
    assert_eq!(fixture.documents(secret.item.id()).len(), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert_eq!(fixture.count("documents_fts"), 0);

    // The original metadata is preserved for every failure.
    assert_eq!(
        fixture.stored_item(secret.item.id()).security_level(),
        SecurityLevel::Secret
    );
    let secret_objects = fixture
        .objects
        .exists(secret.asset.object_key().expect("managed key"));
    assert!(secret_objects, "the managed object must be left intact");
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "inline/deleted/secret parse failures must not enqueue embeddings"
    );
}

#[test]
fn unsupported_format_and_invalid_text_fail_permanently_and_keep_byte_metadata() {
    let fixture = Fixture::new();
    let binary = b"\x00\x01\x02binary-needle\xff".to_vec();
    let blob = fixture.seed_managed(
        "未知格式",
        "blob.bin",
        "application/octet-stream",
        &binary,
        r"C:\recorded\blob.bin",
    );
    let blob_job = fixture.enqueue(blob.item.id());

    let invalid_utf8 = b"valid prefix \xc3\x28 broken";
    let broken = fixture.seed_managed(
        "坏文本",
        "broken.txt",
        "text/plain",
        invalid_utf8,
        r"C:\recorded\broken.txt",
    );
    let broken_job = fixture.enqueue(broken.item.id());

    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 2);
    let blob_result = fixture.job(blob_job.id());
    assert_eq!(blob_result.status(), JobStatus::Failed);
    assert_eq!(blob_result.error_code(), Some("unsupported_format"));
    assert_eq!(
        blob_result.attempts(),
        1,
        "deterministic errors never retry"
    );
    fixture.assert_job_error_is_safe(&blob_result);
    let broken_result = fixture.job(broken_job.id());
    assert_eq!(broken_result.status(), JobStatus::Failed);
    assert_eq!(broken_result.error_code(), Some("text_encoding_error"));
    fixture.assert_job_error_is_safe(&broken_result);

    // Neither failure may create an empty document or derived index rows.
    for item in [blob.item.id(), broken.item.id()] {
        assert!(fixture.documents(item).is_empty());
    }
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert_eq!(fixture.count("chunks_fts"), 0);
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "rejected input must not enqueue an embedding"
    );

    // Original bytes and asset metadata are untouched.
    for (seeded, expected, expected_hash) in [
        (&blob, binary.as_slice(), sha256_hex(&binary)),
        (&broken, invalid_utf8.as_slice(), sha256_hex(invalid_utf8)),
    ] {
        let object_path = fixture
            .objects
            .path_for(seeded.asset.object_key().expect("managed key"))
            .expect("object path");
        assert_eq!(std::fs::read(object_path).expect("read object"), expected);
        let assets = fixture
            .db
            .read(|connection| repositories::assets_for_item(connection, seeded.item.id()))
            .expect("assets");
        assert_eq!(
            assets[0].size_bytes(),
            u64::try_from(expected.len()).expect("len")
        );
        assert_eq!(assets[0].sha256(), expected_hash);
        assert_eq!(fixture.stored_item(seeded.item.id()).current_revision(), 1);
    }
}

#[test]
fn parser_panic_is_retryable_and_commit_failure_rolls_back_every_derived_row() {
    let fixture = Fixture::new();

    // A panicking plugin is isolated by the registry and mapped to retryable
    // `parse_failed`, so the job waits for another attempt instead of failing.
    struct PanicParser {
        capabilities: ParserCapabilities,
    }
    impl Parser for PanicParser {
        fn id(&self) -> &str {
            "test.panic"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn capabilities(&self) -> &ParserCapabilities {
            &self.capabilities
        }
        fn parse(&self, _input: &ParseInput) -> IWResult<ParsedDocument> {
            panic!("deliberate parser panic");
        }
    }
    let capabilities = ParserCapabilities::new(100)
        .with_extensions([".txt"])
        .expect("valid capabilities");
    let panic_registry = custom_registry(Arc::new(PanicParser { capabilities }));
    let panicking = fixture.seed_managed(
        "解析器崩溃",
        "panic.txt",
        "text/plain",
        b"panic input",
        r"C:\recorded\panic.txt",
    );
    fixture.enqueue(panicking.item.id());
    let jobs = fixture.run(panic_registry);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::RetryWait);
    assert_eq!(jobs[0].error_code(), Some("parse_failed"));
    assert_eq!(jobs[0].attempts(), 1);
    assert!(fixture.documents(panicking.item.id()).is_empty());
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "a parser panic must not enqueue an embedding"
    );

    // A genuine write failure at the classification step must roll back the
    // document, its FTS row and the chunks as one unit.
    let committed = fixture.seed_managed(
        "提交回滚",
        "commit.txt",
        "text/plain",
        b"commit needle",
        r"C:\recorded\commit.txt",
    );
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "CREATE TRIGGER iw_test_fail_classification \
                 BEFORE UPDATE OF category ON items \
                 BEGIN SELECT RAISE(ABORT, 'injected classification failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
            Ok(())
        })
        .expect("install the failure trigger");
    let failing = fixture.enqueue(committed.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), failing.id());
    assert_eq!(jobs[0].status(), JobStatus::RetryWait);
    assert_eq!(jobs[0].error_code(), Some("storage_error"));
    assert!(fixture.documents(committed.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert_eq!(fixture.count("chunks_fts"), 0);
    assert_eq!(
        fixture.stored_item(committed.item.id()).category(),
        None,
        "the classification update must roll back with the rest"
    );
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "a rolled-back commit must not leave an embedding job behind"
    );

    // Remove the fault, requeue explicitly and let the next pass succeed.
    fixture
        .db
        .write(|tx| {
            tx.execute("DROP TRIGGER iw_test_fail_classification", [])
                .map_err(|error| IwError::storage(format!("drop trigger: {error}")))?;
            Ok(())
        })
        .expect("remove the failure trigger");
    fixture
        .queue
        .retry(failing.id(), false, Utc::now())
        .expect("requeue the failed job");
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(fixture.documents(committed.item.id()).len(), 1);
    assert_eq!(fixture.search("commit needle").len(), 1);
    assert_eq!(
        fixture.stored_item(committed.item.id()).category(),
        Some("文档")
    );
    let embeds = fixture.jobs_of_type(JobType::EmbedDocument);
    assert_eq!(
        embeds.len(),
        1,
        "the recovered parse enqueues its embedding"
    );
    assert_eq!(embeds[0].item_id(), Some(committed.item.id()));
    assert_eq!(embeds[0].item_revision(), Some(1));
}

#[test]
fn embed_enqueue_failure_rolls_back_the_parse_commit_and_retries() {
    let fixture = Fixture::new();
    let seeded = fixture.seed_managed(
        "入队失败回滚",
        "enqueue.txt",
        "text/plain",
        b"enqueue needle",
        r"C:\recorded\enqueue.txt",
    );
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "CREATE TRIGGER iw_test_fail_embed_job BEFORE INSERT ON jobs \
                 WHEN NEW.type = 'embed_document' \
                 BEGIN SELECT RAISE(ABORT, 'injected embed enqueue failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
            Ok(())
        })
        .expect("install the embed-enqueue failure trigger");
    let job = fixture.enqueue(seeded.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::RetryWait);
    assert_eq!(jobs[0].error_code(), Some("storage_error"));
    // The document/chunks and the failed outbox enqueue are one transaction.
    assert!(fixture.documents(seeded.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert!(fixture.jobs_of_type(JobType::EmbedDocument).is_empty());

    // Removing the fault and retrying the same parse job succeeds as one unit.
    fixture
        .db
        .write(|tx| {
            tx.execute("DROP TRIGGER iw_test_fail_embed_job", [])
                .map_err(|error| IwError::storage(format!("drop trigger: {error}")))?;
            Ok(())
        })
        .expect("remove the failure trigger");
    fixture
        .queue
        .retry(job.id(), false, Utc::now())
        .expect("requeue the failed parse");
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(fixture.documents(seeded.item.id()).len(), 1);
    assert_eq!(fixture.search("enqueue needle").len(), 1);
    let embeds = fixture.jobs_of_type(JobType::EmbedDocument);
    assert_eq!(embeds.len(), 1);
    assert_eq!(embeds[0].item_id(), Some(seeded.item.id()));
    assert_eq!(embeds[0].item_revision(), Some(1));
    assert_eq!(fixture.jobs_of_type(JobType::ProcessPipeline).len(), 1);
}

#[test]
fn pipeline_enqueue_failure_rolls_back_the_parse_commit_and_embed_job() {
    let fixture = Fixture::new();
    let seeded = fixture.seed_managed(
        "流水线入队失败回滚",
        "pipeline-enqueue.txt",
        "text/plain",
        b"pipeline enqueue needle",
        r"C:\recorded\pipeline-enqueue.txt",
    );
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "CREATE TRIGGER iw_test_fail_pipeline_job BEFORE INSERT ON jobs \
                 WHEN NEW.type = 'process_pipeline' \
                 BEGIN SELECT RAISE(ABORT, 'injected pipeline enqueue failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
            Ok(())
        })
        .expect("install the pipeline-enqueue failure trigger");
    let job = fixture.enqueue(seeded.item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::RetryWait);
    assert_eq!(jobs[0].error_code(), Some("storage_error"));
    // The document, chunks, embedding and pipeline entries are one transaction:
    // a failed pipeline enqueue must roll the earlier embed enqueue back too.
    assert!(fixture.documents(seeded.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert!(fixture.jobs_of_type(JobType::EmbedDocument).is_empty());
    assert!(fixture.jobs_of_type(JobType::ProcessPipeline).is_empty());

    // Removing the fault and retrying the same parse succeeds as one unit.
    fixture
        .db
        .write(|tx| {
            tx.execute("DROP TRIGGER iw_test_fail_pipeline_job", [])
                .map_err(|error| IwError::storage(format!("drop trigger: {error}")))?;
            Ok(())
        })
        .expect("remove the failure trigger");
    fixture
        .queue
        .retry(job.id(), false, Utc::now())
        .expect("requeue the failed parse");
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(fixture.documents(seeded.item.id()).len(), 1);
    assert_eq!(fixture.search("pipeline enqueue needle").len(), 1);
    assert_eq!(fixture.jobs_of_type(JobType::EmbedDocument).len(), 1);
    let pipelines = fixture.jobs_of_type(JobType::ProcessPipeline);
    assert_eq!(pipelines.len(), 1);
    assert_eq!(pipelines[0].status(), JobStatus::Queued);
    assert_eq!(pipelines[0].item_id(), Some(seeded.item.id()));
    assert_eq!(pipelines[0].item_revision(), Some(1));
}

#[test]
fn pipeline_enqueue_failure_on_the_idempotent_path_keeps_the_document() {
    let fixture = Fixture::new();
    let item = fixture.seed_item("已有文档的条目", ItemType::Document);
    let existing_text = "already committed canonical text";
    let document = Document::from_parts(
        inflow_domain::ids::DocumentId::new_v7(),
        item.id(),
        1,
        existing_text,
        "core.text",
        "1",
        &sha256_hex(existing_text.as_bytes()),
        utc_now(),
        None,
    )
    .expect("valid document");
    fixture
        .db
        .write(|tx| repositories::add_document(tx, &document, item.title()))
        .expect("seed the existing document");
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "CREATE TRIGGER iw_test_fail_pipeline_job BEFORE INSERT ON jobs \
                 WHEN NEW.type = 'process_pipeline' \
                 BEGIN SELECT RAISE(ABORT, 'injected pipeline enqueue failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
            Ok(())
        })
        .expect("install the pipeline-enqueue failure trigger");
    let job = fixture.enqueue(item.id());
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::RetryWait);
    assert_eq!(jobs[0].error_code(), Some("storage_error"));
    assert_eq!(fixture.documents(item.id()).len(), 1);
    assert!(fixture.jobs_of_type(JobType::EmbedDocument).is_empty());
    assert!(fixture.jobs_of_type(JobType::ProcessPipeline).is_empty());

    fixture
        .db
        .write(|tx| {
            tx.execute("DROP TRIGGER iw_test_fail_pipeline_job", [])
                .map_err(|error| IwError::storage(format!("drop trigger: {error}")))?;
            Ok(())
        })
        .expect("remove the failure trigger");
    fixture
        .queue
        .retry(job.id(), false, Utc::now())
        .expect("requeue the failed idempotent parse");
    let jobs = fixture.run(default_registry());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    assert_eq!(fixture.documents(item.id()).len(), 1);
    assert_eq!(fixture.jobs_of_type(JobType::EmbedDocument).len(), 1);
    assert_eq!(fixture.jobs_of_type(JobType::ProcessPipeline).len(), 1);
}

#[test]
fn handler_only_accepts_parse_document_jobs() {
    let fixture = Fixture::new();
    let item = fixture.seed_item("非解析任务", ItemType::Document);
    let handler = ParseHandler::try_new(
        Arc::clone(&fixture.db),
        fixture.objects.clone(),
        Arc::new(default_registry()),
    )
    .expect("handler");
    assert_eq!(handler.job_type(), JobType::ParseDocument);
    let embed_job = Job::new(
        Some(item.id()),
        JobType::EmbedDocument,
        &item.id().to_string(),
        "embed:test",
        0,
        3,
        Some(1),
        Utc::now(),
    )
    .expect("valid embed job");
    let failure = handler
        .execute(&embed_job, &fixture.queue)
        .expect_err("the parse handler must refuse other job types");
    assert_eq!(failure.code(), ErrorCode::UnsupportedOperation);
    assert!(!failure.retryable);
    assert!(fixture.documents(item.id()).is_empty());
}

/// A parser that signals when it starts and then blocks until released.
struct BlockingParser {
    capabilities: ParserCapabilities,
    started: Mutex<Option<Sender<()>>>,
    proceed: Mutex<Option<Receiver<()>>>,
}

impl Parser for BlockingParser {
    fn id(&self) -> &str {
        "test.blocking"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, _input: &ParseInput) -> IWResult<ParsedDocument> {
        if let Some(started) = self.started.lock().expect("started gate").take() {
            let _ = started.send(());
        }
        if let Some(proceed) = self.proceed.lock().expect("proceed gate").take() {
            let _ = proceed.recv();
        }
        ParsedDocument::new("blocking parser output", "test.blocking", "1")
    }
}

fn blocking_registry(started: Sender<()>, proceed: Receiver<()>) -> ParserRegistry {
    let capabilities = ParserCapabilities::new(100)
        .with_extensions([".txt"])
        .expect("valid capabilities");
    custom_registry(Arc::new(BlockingParser {
        capabilities,
        started: Mutex::new(Some(started)),
        proceed: Mutex::new(Some(proceed)),
    }))
}

/// Claim one job, run it on a thread with the blocking parser and return the
/// thread handle plus the synchronization channels.
fn start_blocked_job(
    fixture: &Fixture,
    item_id: ItemId,
) -> (
    Job,
    mpsc::Receiver<()>,
    Sender<()>,
    std::thread::JoinHandle<IWResult<Job>>,
) {
    let (started_tx, started_rx) = mpsc::channel();
    let (proceed_tx, proceed_rx) = mpsc::channel();
    let worker = fixture.worker(blocking_registry(started_tx, proceed_rx));
    let job = fixture.enqueue(item_id);
    let claimed = fixture
        .queue
        .claim_next(Utc::now(), LEASE_SECONDS, None)
        .expect("claim the job")
        .expect("a job must be ready");
    assert_eq!(claimed.id(), job.id());
    let handle = std::thread::spawn(move || worker.process_job(&claimed, Utc::now()));
    (job, started_rx, proceed_tx, handle)
}

#[test]
fn revision_change_during_parse_does_not_write_derived_data() {
    let fixture = Fixture::new();
    let seeded = fixture.seed_managed(
        "版本竞争",
        "race.txt",
        "text/plain",
        b"race bytes",
        r"C:\recorded\race.txt",
    );
    let (job, started, proceed, handle) = start_blocked_job(&fixture, seeded.item.id());
    started
        .recv_timeout(Duration::from_secs(10))
        .expect("the parser must enter its parse phase");

    // A user edit bumps the item revision while the parse is in flight.
    fixture
        .db
        .write(|tx| {
            repositories::update_item_with_revision_guard(tx, seeded.item.id(), 1, |current| {
                current.clone().with_current_revision(2)
            })
        })
        .expect("bump the item revision");
    proceed.send(()).expect("release the parser");
    let finished = handle.join().expect("worker thread").expect("job result");

    assert_eq!(finished.id(), job.id());
    assert_eq!(finished.status(), JobStatus::Failed);
    assert_eq!(finished.error_code(), Some("revision_conflict"));
    fixture.assert_job_error_is_safe(&finished);
    assert!(fixture.documents(seeded.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert_eq!(fixture.count("chunks_fts"), 0);
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "a stale revision must not enqueue an embedding"
    );
    let stored = fixture.stored_item(seeded.item.id());
    assert_eq!(
        stored.current_revision(),
        2,
        "the new revision must survive"
    );
    assert_eq!(stored.title(), "版本竞争");
}

#[test]
fn cancellation_during_parse_keeps_the_cancelled_state_without_derived_data() {
    let fixture = Fixture::new();
    let seeded = fixture.seed_managed(
        "取消竞争",
        "cancel.txt",
        "text/plain",
        b"cancel bytes",
        r"C:\recorded\cancel.txt",
    );
    let (job, started, proceed, handle) = start_blocked_job(&fixture, seeded.item.id());
    started
        .recv_timeout(Duration::from_secs(10))
        .expect("the parser must enter its parse phase");
    fixture
        .queue
        .cancel(job.id(), Utc::now())
        .expect("cancel the running job");
    proceed.send(()).expect("release the parser");
    let finished = handle.join().expect("worker thread").expect("job result");

    assert_eq!(finished.id(), job.id());
    assert_eq!(finished.status(), JobStatus::Cancelled);
    assert_eq!(finished.error_code(), None);
    assert!(fixture.documents(seeded.item.id()).is_empty());
    assert_eq!(fixture.count("documents_fts"), 0);
    assert_eq!(fixture.count("chunks"), 0);
    assert_eq!(fixture.count("chunks_fts"), 0);
    assert_eq!(fixture.stored_item(seeded.item.id()).current_revision(), 1);
    assert!(
        fixture.jobs_of_type(JobType::EmbedDocument).is_empty(),
        "a cancelled parse must not enqueue an embedding"
    );
}

/// The production worker pass pins the ASR scratch root below `<data>/tmp`.
///
/// A real batch shim stands in for `whisper-cli` (the machine has no whisper
/// model); it records the `-of` path it received, which proves the media parser
/// spooled its work under the injected scratch root rather than the OS temp
/// directory. The shim must be ASCII because `cmd.exe` reads the console code
/// page, so this lives under the build tree like the media tests.
#[cfg(windows)]
#[test]
fn worker_registry_pins_the_asr_scratch_root() {
    use std::io::Write as _;

    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).expect("create the build target directory");
    let workspace = tempfile::Builder::new()
        .prefix("iw-handler-asr-")
        .tempdir_in(&target)
        .expect("temporary ASR workspace");
    let scratch_root = workspace.path().join("data-tmp");
    std::fs::create_dir_all(&scratch_root).expect("create the production scratch root");
    let marker = workspace.path().join("scratch-marker.txt");
    let model = workspace.path().join("ggml-tiny.bin");
    std::fs::write(&model, b"fake ggml model").expect("write the fake model");
    let whisper = workspace.path().join("whisper-fake.cmd");
    let script = format!(
        "@echo off\r\n\
         setlocal enableextensions enabledelayedexpansion\r\n\
         set \"MARKER={}\"\r\n\
         set \"PREV=\"\r\n\
         set \"OUT=\"\r\n\
         :loop\r\n\
         if \"%~1\"==\"\" goto done\r\n\
         if /i \"!PREV!\"==\"-of\" set \"OUT=%~1\"\r\n\
         set \"PREV=%~1\"\r\n\
         shift\r\n\
         goto loop\r\n\
         :done\r\n\
         if not defined OUT exit /b 3\r\n\
         >\"%MARKER%\" echo %OUT%\r\n\
         >\"%OUT%.txt\" echo scratch-pinned-transcript\r\n\
         exit /b 0\r\n",
        marker.display()
    );
    assert!(
        script.is_ascii(),
        "the batch shim must stay ASCII for cmd.exe: {script}"
    );
    let mut file = std::fs::File::create(&whisper).expect("create the shim");
    file.write_all(script.as_bytes()).expect("write the shim");
    file.sync_all().expect("flush the shim");

    let mut patch = serde_json::Map::new();
    patch.insert("asr_engine".to_owned(), serde_json::json!("whisper_cpp"));
    patch.insert(
        "asr_command".to_owned(),
        serde_json::Value::String(whisper.to_string_lossy().into_owned()),
    );
    patch.insert(
        "asr_model".to_owned(),
        serde_json::Value::String(model.to_string_lossy().into_owned()),
    );
    patch.insert("asr_language".to_owned(), serde_json::json!("en"));
    let settings = ParsingSettings::default()
        .merge(&patch)
        .expect("valid ASR settings");
    let registry = build_worker_registry(&settings, &scratch_root).expect("worker registry");
    assert_eq!(
        registry.parser_ids(),
        [
            "builtin.text",
            "builtin.markdown",
            "builtin.json",
            "builtin.html",
            "builtin.pdf",
            "builtin.docx",
            "builtin.xlsx",
            "builtin.pptx",
            "builtin.image_ocr",
            "builtin.media_asr",
            "builtin.model_3d",
        ]
    );

    let fixture = Fixture::new();
    let wav = include_bytes!("fixtures/media/tone_16k_mono.wav");
    let seeded = fixture.seed_managed(
        "语音转写",
        "tone_16k_mono.wav",
        "audio/wav",
        wav,
        r"C:\recorded\tone_16k_mono.wav",
    );
    let job = fixture.enqueue(seeded.item.id());
    let jobs = fixture.run(registry);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id(), job.id());
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);

    let documents = fixture.documents(seeded.item.id());
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].parser_id(), "builtin.media_asr");
    assert_eq!(documents[0].canonical_text(), "scratch-pinned-transcript");

    let recorded = std::fs::read_to_string(&marker).expect("read the marker");
    let received = std::path::PathBuf::from(recorded.trim());
    assert!(
        received.starts_with(&scratch_root),
        "the transcript must be spooled below the injected scratch root: {}",
        received.display()
    );
    let leftovers: Vec<String> = std::fs::read_dir(&scratch_root)
        .expect("read the scratch root")
        .map(|entry| {
            entry
                .expect("scratch entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "per-run ASR scratch directories must be cleaned up: {leftovers:?}"
    );
}
