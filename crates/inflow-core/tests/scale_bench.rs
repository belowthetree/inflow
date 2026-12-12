//! Scale benchmark for the M0 validation infrastructure (T0.2).
//!
//! Two entry points share one pipeline:
//!
//! * [`lightweight_self_check`] is **not** ignored: it generates a small corpus
//!   (well under 200 items), inserts it through the public `inflow-storage` /
//!   `inflow-pipeline` APIs, runs the real [`PipelineRunner`] with no chat provider
//!   (classification and narrative skip, relations and `semantic_index` run),
//!   then exercises hybrid / full-text / vector retrieval and
//!   `semantic_entity_search`. It asserts the whole chain is wired, so a broken
//!   benchmark setup fails the normal test gate instead of silently producing an
//!   empty report.
//! * [`scale_benchmark`] is the `#[ignore]`d measured run. It reads
//!   `INFOWORLD_SCALE_ITEMS` (default 1 000), `INFOWORLD_SCALE_QUERIES`
//!   (default 200), `INFOWORLD_SCALE_PIPELINE_ITEMS` (default: every item) and
//!   `INFOWORLD_SCALE_OUT` (default `target/scale-bench/report.json`), and
//!   writes the JSON report the `scripts/scale-bench.cmd` wrapper completes with
//!   a process RSS sample.
//!
//! Everything happens inside an `inflow_testkit::TempDataDir`: no test touches the
//! real user data directory, and the database is only ever written through the
//! same public repositories, index manager, vector store and pipeline stages
//! production uses. No table is created by hand and no raw SQL is executed —
//! every count in the report comes from a public API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use inflow_core::{ErrorCode, IwCore, SearchFilters, SearchMode};
use inflow_domain::enums::{CloudPolicy, JobType};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item};
use inflow_jobs::queue::JobQueue;
use inflow_parsing::chunking::TextChunker;
use inflow_pipeline::classification::SemanticClassificationStage;
use inflow_pipeline::contracts::{
    ItemRelation, Narrative, PipelineStage, StageContext, StageDefinition, StageFailure,
    StageOutcome,
};
use inflow_pipeline::narrative::NarrativeUpdateStage;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::relation::RelationBuildStage;
use inflow_pipeline::runner::PipelineRunner;
use inflow_pipeline::semantic_index::SemanticIndexStage;
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store;
use inflow_rag::embeddings::HashingEmbedding;
use inflow_storage::db::{ts_from_micros, Db};
use inflow_storage::index;
use inflow_storage::repositories;
use inflow_storage::vectors;
use inflow_testkit::corpus::{generate, CorpusItem, CorpusSpec};
use inflow_testkit::TempDataDir;

/// Items one write transaction inserts (matches the batch size a worker uses).
const WRITE_BATCH: usize = 100;

/// Corpus size of the non-ignored self-check.
const SELF_CHECK_ITEMS: usize = 80;

/// Items the self-check runs through the pipeline.
const SELF_CHECK_PIPELINE_ITEMS: usize = 8;

/// Queries the self-check measures.
const SELF_CHECK_QUERIES: usize = 6;

/// Retrieval limits the benchmark reports.
const LIMITS: [u32; 2] = [10, 20];

/// Semantic entity kinds the benchmark reports.
const ENTITY_KINDS: [&str; 3] = ["category", "tag", "narrative"];

/// Process-wide default of `INFOWORLD_SCALE_ITEMS`.
const DEFAULT_ITEMS: usize = 1_000;

/// Process-wide default of `INFOWORLD_SCALE_QUERIES`.
const DEFAULT_QUERIES: usize = 200;

/// Default report location, relative to the workspace root.
const DEFAULT_REPORT: &str = "target/scale-bench/report.json";

// ---------------------------------------------------------------------------
// lightweight self-check (runs on every `cargo test`)
// ---------------------------------------------------------------------------

#[test]
fn lightweight_self_check() {
    ensure_writable_sqlite_temp();
    let spec = CorpusSpec {
        items: SELF_CHECK_ITEMS,
        min_body_chars: 200,
        max_body_chars: 1_200,
        ..CorpusSpec::default()
    };
    let corpus = generate(&spec);
    assert_eq!(
        corpus.len(),
        SELF_CHECK_ITEMS,
        "corpus size follows the spec"
    );

    let (dataset, build) = build_dataset(corpus);
    assert_eq!(
        dataset.count_items().expect("count items"),
        SELF_CHECK_ITEMS as u64,
        "every generated item is stored"
    );
    assert!(
        build.chunks > 0 && build.vectors == build.chunks,
        "every chunk is embedded: {} chunks / {} vectors",
        build.chunks,
        build.vectors
    );

    // The pipeline runs against the real runner: classification and narrative
    // skip for the missing chat provider, relations and the semantic index run.
    let pipeline = run_pipeline(&dataset, &dataset.items[..SELF_CHECK_PIPELINE_ITEMS]);
    assert_eq!(pipeline.items, SELF_CHECK_PIPELINE_ITEMS);
    assert_eq!(
        pipeline
            .outcomes
            .get("Completed")
            .copied()
            .unwrap_or_default(),
        SELF_CHECK_PIPELINE_ITEMS,
        "every pipeline run completes: {:?}",
        pipeline.outcomes
    );
    assert_eq!(
        pipeline.samples.get("relation_build").map(Vec::len),
        Some(SELF_CHECK_PIPELINE_ITEMS),
        "relation_build runs for every item"
    );
    assert_eq!(
        pipeline.samples.get("semantic_index").map(Vec::len),
        Some(SELF_CHECK_PIPELINE_ITEMS),
        "semantic_index runs for every item"
    );
    assert_stage_outcomes(&dataset, &pipeline.last_job_id);
    let relations = dataset
        .db
        .read(|connection| {
            inflow_pipeline::store::relations_for_item(connection, dataset.first_id())
        })
        .expect("read relations");
    assert!(
        !relations.is_empty(),
        "relation_build must write at least one edge for the first item"
    );

    // Retrieval: every filter/limit/mode cell must actually answer.
    let queries = build_queries(&dataset.items, SELF_CHECK_QUERIES);
    let retrieval = measure_retrieval(&dataset.core, &queries, &dataset.filters());
    assert_eq!(retrieval.samples, SELF_CHECK_QUERIES);
    assert_retrieval_matrix(&retrieval, true);

    // Semantic entity search over the vectors the pipeline just wrote.
    let entities = measure_entity_search(&dataset.core, &queries);
    for (kind, cell) in &entities.cells {
        assert_eq!(cell.stats.samples, SELF_CHECK_QUERIES, "kind {kind}");
        assert_eq!(cell.empty, 0, "kind {kind} must return hits");
    }
    let totals = entities
        .json
        .get("totals")
        .and_then(Value::as_object)
        .expect("entity totals");
    for kind in ENTITY_KINDS {
        assert!(
            totals.get(kind).and_then(Value::as_u64).unwrap_or_default() > 0,
            "kind {kind} has live entities: {totals:?}"
        );
    }

    // The report itself must be buildable from the same measurements.
    let report = build_report(
        &spec,
        SELF_CHECK_QUERIES,
        &dataset,
        &build,
        &pipeline,
        &retrieval,
        &entities,
    );
    assert_eq!(report["scale"]["items"], SELF_CHECK_ITEMS);
    assert_eq!(
        report["database"]["integrity_check"]["ok"],
        Value::Bool(true),
        "a fresh database passes PRAGMA integrity_check"
    );
    assert!(
        report["database"]["db_bytes"].as_u64().unwrap_or_default() > 0,
        "the database file has content"
    );
}

/// The pipeline stages must report the contract outcomes of a provider-less run.
fn assert_stage_outcomes(dataset: &Dataset, job_id: &str) {
    let snapshot = dataset
        .db
        .read(|connection| store::load_snapshot(connection, job_id))
        .expect("load the pipeline snapshot")
        .expect("the run snapshot exists");
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    let by_stage: BTreeMap<&str, &inflow_pipeline::contracts::PipelineStageRun> = snapshot
        .stage_runs
        .iter()
        .map(|run| (run.stage_id.as_str(), run))
        .collect();
    let classification = by_stage.get("semantic_classification").expect("stage run");
    assert_eq!(classification.status, "skipped");
    assert_eq!(classification.result["reason"], "model_unavailable");
    let narrative = by_stage.get("narrative_update").expect("stage run");
    assert_eq!(narrative.status, "skipped");
    assert_eq!(narrative.result["reason"], "model_unavailable");
    let relation = by_stage.get("relation_build").expect("stage run");
    assert_eq!(relation.status, "succeeded");
    assert!(relation.result["relation_count"].is_number());
    let semantic = by_stage.get("semantic_index").expect("stage run");
    assert_eq!(semantic.status, "succeeded");
    assert!(
        semantic.result["total"].as_u64().unwrap_or_default() > 0,
        "semantic_index indexes the item's entities: {:?}",
        semantic.result
    );
    assert_eq!(snapshot.run.input_revision, 1);
}

// ---------------------------------------------------------------------------
// the measured benchmark
// ---------------------------------------------------------------------------

#[test]
#[ignore = "scale benchmark: run with --ignored (see scripts/scale-bench.cmd)"]
fn scale_benchmark() {
    ensure_writable_sqlite_temp();
    let items = env_usize("INFOWORLD_SCALE_ITEMS", DEFAULT_ITEMS);
    let queries = env_usize("INFOWORLD_SCALE_QUERIES", DEFAULT_QUERIES);
    assert!(items > 0, "INFOWORLD_SCALE_ITEMS must be positive");
    assert!(queries > 0, "INFOWORLD_SCALE_QUERIES must be positive");

    let spec = CorpusSpec {
        items,
        ..CorpusSpec::preset_1k()
    };
    let corpus = generate(&spec);
    let (dataset, build) = build_dataset(corpus);
    assert_eq!(
        dataset.count_items().expect("count items"),
        items as u64,
        "every generated item is stored"
    );
    println!(
        "write: {} items in {:.1} ms ({:.1} items/s), {} chunks, {} vectors",
        items,
        build.total_ms(),
        build.items_per_second(items),
        build.chunks,
        build.vectors
    );

    let pipeline_items =
        env_usize("INFOWORLD_SCALE_PIPELINE_ITEMS", items).min(dataset.items.len());
    assert!(
        pipeline_items > 0,
        "INFOWORLD_SCALE_PIPELINE_ITEMS must be positive"
    );
    let pipeline = run_pipeline(&dataset, &dataset.items[..pipeline_items]);
    let relation = pipeline.stats("relation_build");
    let semantic = pipeline.stats("semantic_index");
    println!(
        "pipeline: {} of {} items in {:.1} ms; relation_build p95 {:.3} ms; \
         semantic_index p95 {:.3} ms",
        pipeline.items, pipeline.sampled_from, pipeline.pass_ms, relation.p95_ms, semantic.p95_ms
    );
    assert_eq!(
        pipeline
            .outcomes
            .get("Completed")
            .copied()
            .unwrap_or_default(),
        pipeline_items,
        "every pipeline run completes: {:?}",
        pipeline.outcomes
    );

    let generated_queries = build_queries(&dataset.items, queries);
    let retrieval = measure_retrieval(&dataset.core, &generated_queries, &dataset.filters());
    for cell in &retrieval.cells {
        println!(
            "retrieval {:<15} limit {:<2} {:<6} p50 {:>8.3} p95 {:>8.3} p99 {:>8.3} ms",
            cell.filter,
            cell.limit,
            cell.mode,
            cell.stats.p50_ms,
            cell.stats.p95_ms,
            cell.stats.p99_ms
        );
    }
    let vectors_ready = build.vector_error.is_none();
    if !vectors_ready {
        println!(
            "WARNING: the vector index could not be built ({}); \
             hybrid and vector retrieval are degraded",
            build.vector_error.as_deref().unwrap_or("unknown")
        );
    }
    assert_retrieval_matrix(&retrieval, vectors_ready);

    let entities = measure_entity_search(&dataset.core, &generated_queries);
    for (kind, cell) in &entities.cells {
        println!(
            "semantic_entity_search {:<10} p50 {:>8.3} p95 {:>8.3} p99 {:>8.3} ms",
            kind, cell.stats.p50_ms, cell.stats.p95_ms, cell.stats.p99_ms
        );
    }
    let overall = entities.json["overall"]["p95_ms"]
        .as_f64()
        .unwrap_or_default();
    println!("semantic_entity_search overall p95 {overall:.3} ms");

    let report = build_report(
        &spec, queries, &dataset, &build, &pipeline, &retrieval, &entities,
    );
    assert_eq!(
        report["database"]["integrity_check"]["ok"],
        Value::Bool(true),
        "PRAGMA integrity_check must be clean"
    );
    let path = report_path();
    write_report(&path, &report);
    println!("wrote {}", path.display());
}

// ---------------------------------------------------------------------------
// dataset construction through public APIs only
// ---------------------------------------------------------------------------

/// One throw-away data directory with a core, a second database handle and the
/// generated corpus already written, indexed and embedded.
struct Dataset {
    _dir: TempDataDir,
    core: IwCore,
    db: Arc<Db>,
    queue: JobQueue,
    items: Vec<CorpusItem>,
}

impl Dataset {
    fn first_id(&self) -> ItemId {
        ItemId::parse(&self.items[0].id, "item_id").expect("a valid generated id")
    }

    fn count_items(&self) -> inflow_core::Result<u64> {
        self.db.read(repositories::count_items)
    }

    /// The three filter shapes the retrieval matrix reports.
    fn filters(&self) -> Vec<(&'static str, SearchFilters)> {
        let category = self.items[0].category.clone();
        let tag = self.items[0]
            .tags
            .first()
            .cloned()
            .expect("the corpus always tags the first item");
        let category_filter = SearchFilters::builder()
            .category(Some(category.as_str()))
            .expect("a valid category filter")
            .build()
            .expect("valid filters");
        let tag_filter = SearchFilters::builder()
            .tags(std::slice::from_ref(&tag))
            .expect("a valid tag filter")
            .build()
            .expect("valid filters");
        vec![
            ("no_filter", SearchFilters::none()),
            ("category_filter", category_filter),
            ("tag_filter", tag_filter),
        ]
    }
}

/// Wall-clock cost of the write phases, in milliseconds.
struct BuildTimings {
    items_ms: f64,
    relations_narratives_ms: f64,
    index_build_ms: f64,
    vector_build_ms: f64,
    chunks: u64,
    vectors: u64,
    /// Stable error code when the embedding generation could not be built.
    vector_error: Option<String>,
}

impl BuildTimings {
    fn total_ms(&self) -> f64 {
        self.items_ms + self.relations_narratives_ms + self.index_build_ms + self.vector_build_ms
    }

    fn items_per_second(&self, items: usize) -> f64 {
        let seconds = self.total_ms() / 1_000.0;
        if seconds <= 0.0 {
            return 0.0;
        }
        round2(items as f64 / seconds)
    }
}

/// Insert the corpus through `inflow-storage`, build both index generations and time
/// every phase.
fn build_dataset(corpus: Vec<CorpusItem>) -> (Dataset, BuildTimings) {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open the core");
    let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open a second storage handle"));
    let queue = JobQueue::new(Arc::clone(&db));

    let started = Instant::now();
    write_items_and_documents(&db, &corpus);
    let items_ms = millis(started.elapsed());

    let started = Instant::now();
    write_relations_and_narratives(&db, &corpus);
    let relations_narratives_ms = millis(started.elapsed());

    let started = Instant::now();
    let index_status = index::rebuild(&db, &TextChunker::new()).expect("build the chunk index");
    let index_build_ms = millis(started.elapsed());

    let started = Instant::now();
    // `rebuild` refuses to embed more than `MAX_REBUILD_CHUNKS` chunks in one
    // synchronous pass. That is the production limit, so the benchmark records
    // it as a measured fact instead of panicking: retrieval then degrades to
    // full text and the report says which layer refused.
    let (vector_status, vector_error) = match vectors::rebuild(&db, &HashingEmbedding::new()) {
        Ok(status) => (Some(status), None),
        Err(error) if error.code() == ErrorCode::VectorIndexTooLarge => {
            (None, Some(error.code().as_str().to_owned()))
        }
        Err(error) => panic!("build the embedding generation: {error}"),
    };
    let vector_build_ms = millis(started.elapsed());

    assert_eq!(
        index_status.status,
        inflow_storage::schema::GenerationStatus::Ready
    );
    if let Some(vector_status) = &vector_status {
        assert_eq!(
            vector_status.status,
            inflow_storage::schema::GenerationStatus::Ready
        );
        assert!(
            vector_status.chunk_count == index_status.chunk_count,
            "one vector per chunk: {} vectors / {} chunks",
            vector_status.chunk_count,
            index_status.chunk_count
        );
    }

    let dataset = Dataset {
        _dir: dir,
        core,
        db,
        queue,
        items: corpus,
    };
    let timings = BuildTimings {
        items_ms,
        relations_narratives_ms,
        index_build_ms,
        vector_build_ms,
        chunks: index_status.chunk_count,
        vectors: vector_status
            .map(|status| status.chunk_count)
            .unwrap_or_default(),
        vector_error,
    };
    (dataset, timings)
}

/// Insert every item and its canonical document in batched transactions.
fn write_items_and_documents(db: &Db, corpus: &[CorpusItem]) {
    for batch in corpus.chunks(WRITE_BATCH) {
        db.write(|transaction| -> inflow_core::Result<()> {
            for entry in batch {
                let created = ts_from_micros(entry.created_at_micros)?;
                let item = Item::new(ItemId::parse(&entry.id, "item_id")?, &entry.title)?
                    .with_cloud_policy(CloudPolicy::CloudAllowed)
                    .with_category(Some(&entry.category))?
                    .with_tags(&entry.tags)?
                    .with_timestamps(created, created)?;
                repositories::insert_item(transaction, &item)?;
                let document = Document::from_parts(
                    DocumentId::new_v7(),
                    item.id(),
                    1,
                    &entry.body,
                    "scale-bench",
                    "1",
                    &content_hash(&entry.body),
                    created,
                    None,
                )?;
                repositories::add_document(transaction, &document, item.title())?;
            }
            Ok(())
        })
        .expect("write the corpus");
    }
}

/// Insert one pipeline-shaped relation per adjacent pair plus one narrative per
/// used category, so the benchmark reads a realistic graph and narrative set.
fn write_relations_and_narratives(db: &Db, corpus: &[CorpusItem]) {
    let now = Utc::now();
    db.write(|transaction| -> inflow_core::Result<()> {
        for pair in corpus.windows(2) {
            let (left, right) = (pair[0].id.as_str(), pair[1].id.as_str());
            let (from, to) = if left < right {
                (left, right)
            } else {
                (right, left)
            };
            let mut evidence = Map::new();
            evidence.insert(
                "shared_category".to_owned(),
                Value::String(pair[0].category.clone()),
            );
            evidence.insert("shared_tags".to_owned(), json!([]));
            evidence.insert(
                "score_parts".to_owned(),
                json!({ "category": 0.4, "tags": 0.0 }),
            );
            store::insert_relation(
                transaction,
                &ItemRelation {
                    id: DocumentId::new_v7().to_string(),
                    from_item_id: from.to_owned(),
                    to_item_id: to.to_owned(),
                    kind: "related_to".to_owned(),
                    origin: "pipeline".to_owned(),
                    score: 0.4,
                    evidence,
                    source_revision: 1,
                    created_at: now,
                    updated_at: now,
                },
            )?;
        }

        let mut members: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for entry in corpus {
            members
                .entry(entry.category.as_str())
                .or_default()
                .push(entry.id.clone());
        }
        for (category, item_ids) in members {
            store::insert_narrative(
                transaction,
                &Narrative {
                    id: DocumentId::new_v7().to_string(),
                    title: format!("{category} 的使用记录"),
                    purpose_key: category.to_owned(),
                    purpose: format!("{category} 相关的整理与复盘"),
                    summary: format!("汇总 {category} 下的 {} 条信息", item_ids.len()),
                    status: "active".to_owned(),
                    origin: "agent".to_owned(),
                    algorithm_version: 1,
                    revision: 1,
                    item_ids,
                    created_at: now,
                    updated_at: now,
                },
            )?;
        }
        Ok(())
    })
    .expect("write relations and narratives");
}

/// SHA-256 hex digest of the canonical text.
fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// pipeline measurement
// ---------------------------------------------------------------------------

/// A built-in stage wrapped so a benchmark run records how long it took.
///
/// The wrapper delegates the definition unchanged, so the registry ordinals and
/// settings stay the production ones; only the timing is added.
struct TimedStage<S> {
    inner: S,
    samples: Arc<Mutex<BTreeMap<String, Vec<u64>>>>,
}

impl<S: PipelineStage> PipelineStage for TimedStage<S> {
    fn definition(&self) -> &StageDefinition {
        self.inner.definition()
    }

    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        let started = Instant::now();
        let outcome = self.inner.execute(context);
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        if let Ok(mut samples) = self.samples.lock() {
            samples
                .entry(self.inner.definition().id.clone())
                .or_default()
                .push(micros);
        }
        outcome
    }
}

/// Per-item pipeline outcome: wall time and the per-stage samples.
struct PipelineReport {
    items: usize,
    sampled_from: usize,
    pass_ms: f64,
    samples: BTreeMap<String, Vec<u64>>,
    outcomes: BTreeMap<String, usize>,
    /// The last executed pipeline job, used by the self-check's row assertions.
    last_job_id: String,
}

impl PipelineReport {
    fn stats(&self, stage: &str) -> LatencyStats {
        LatencyStats::from_micros(self.samples.get(stage).cloned().unwrap_or_default())
    }

    fn to_json(&self) -> Value {
        let mut stages = Map::new();
        for (stage, samples) in &self.samples {
            stages.insert(
                stage.clone(),
                LatencyStats::from_micros(samples.clone()).to_json(),
            );
        }
        json!({
            "items": self.items,
            "sampled_from": self.sampled_from,
            "pass_ms": self.pass_ms,
            "items_per_second": if self.pass_ms > 0.0 {
                round2(self.items as f64 / (self.pass_ms / 1_000.0))
            } else {
                0.0
            },
            "per_item_stage_ms": stages,
            "outcomes": self.outcomes,
        })
    }
}

/// Run one `process_pipeline` job per item through the real runner.
///
/// `provider = None` is the deliberate benchmark shape: classification and
/// `narrative_update` skip with `model_unavailable`, while `relation_build` and
/// `semantic_index` do real work against the local hashing embedder.
fn run_pipeline(dataset: &Dataset, corpus: &[CorpusItem]) -> PipelineReport {
    let samples = Arc::new(Mutex::new(BTreeMap::new()));
    let mut registry = PipelineRegistry::new();
    registry
        .register(TimedStage {
            inner: SemanticClassificationStage::new(),
            samples: Arc::clone(&samples),
        })
        .expect("register semantic_classification");
    registry
        .register(TimedStage {
            inner: RelationBuildStage::new(),
            samples: Arc::clone(&samples),
        })
        .expect("register relation_build");
    registry
        .register(TimedStage {
            inner: NarrativeUpdateStage::new(),
            samples: Arc::clone(&samples),
        })
        .expect("register narrative_update");
    registry
        .register(TimedStage {
            inner: SemanticIndexStage::new(),
            samples: Arc::clone(&samples),
        })
        .expect("register semantic_index");
    let definitions = registry.definitions();
    let settings = default_settings(&definitions);
    let runner = PipelineRunner::new(Arc::clone(&dataset.db), registry, settings, None, false)
        .with_embedder(Some(Arc::new(HashingEmbedding::new())));

    let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_job_id = String::new();
    let started = Instant::now();
    for (index, entry) in corpus.iter().enumerate() {
        if corpus.len() > 5_000 && index > 0 && index % 1_000 == 0 {
            println!("  pipeline: {index}/{} items", corpus.len());
        }
        let item_id = ItemId::parse(&entry.id, "item_id").expect("a valid generated id");
        let enqueued = dataset
            .queue
            .enqueue(item_id, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue a pipeline job");
        assert!(enqueued.created, "the first enqueue creates the job");
        let job = dataset
            .queue
            .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
            .expect("claim the pipeline job")
            .expect("the enqueued job is ready");
        let outcome = runner.execute(&job).expect("the pipeline run succeeds");
        last_job_id = job.id().to_string();
        dataset
            .queue
            .succeed(job.id(), 100, Utc::now())
            .expect("complete the pipeline job");
        *outcomes.entry(format!("{outcome:?}")).or_default() += 1;
    }
    let pass_ms = millis(started.elapsed());
    let samples = samples
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    PipelineReport {
        items: corpus.len(),
        sampled_from: dataset.items.len(),
        pass_ms,
        samples,
        outcomes,
        last_job_id,
    }
}

// ---------------------------------------------------------------------------
// retrieval measurement
// ---------------------------------------------------------------------------

/// One retrieval matrix cell: one filter shape, one limit, one mode.
struct RetrievalCell {
    filter: &'static str,
    limit: u32,
    mode: SearchMode,
    stats: LatencyStats,
    /// Queries that returned no hit (a benchmark of a broken index).
    empty: usize,
    /// Queries whose payload reported a degraded channel.
    degraded: usize,
    /// The first degradation reason seen in this cell.
    degraded_reason: Option<String>,
}

/// The whole filter × limit × mode matrix.
struct RetrievalReport {
    samples: usize,
    cells: Vec<RetrievalCell>,
}

impl RetrievalReport {
    fn to_json(&self) -> Value {
        let mut root = json!({ "queries_per_cell": self.samples });
        for cell in &self.cells {
            let mut payload = cell.stats.to_json();
            if let Some(object) = payload.as_object_mut() {
                object.insert("empty_results".to_owned(), json!(cell.empty));
                object.insert("degraded_results".to_owned(), json!(cell.degraded));
                object.insert("degraded_reason".to_owned(), json!(cell.degraded_reason));
            }
            root[cell.filter][format!("limit_{}", cell.limit)][cell.mode.as_str()] = payload;
        }
        root
    }
}

/// Run every retrieval cell, warming each query up once before it is measured.
fn measure_retrieval(
    core: &IwCore,
    queries: &[String],
    filters: &[(&'static str, SearchFilters)],
) -> RetrievalReport {
    let mut cells = Vec::with_capacity(filters.len() * LIMITS.len() * 3);
    for (filter_name, filter) in filters {
        for limit in LIMITS {
            for mode in [SearchMode::Hybrid, SearchMode::Fts, SearchMode::Vector] {
                let mut micros = Vec::with_capacity(queries.len());
                let mut empty = 0_usize;
                let mut degraded = 0_usize;
                let mut degraded_reason: Option<String> = None;
                for query in queries {
                    core.search_hybrid(query, limit, mode, filter)
                        .expect("a warm-up retrieval");
                    let started = Instant::now();
                    let payload = core
                        .search_hybrid(query, limit, mode, filter)
                        .expect("a measured retrieval");
                    micros.push(micros_of(started.elapsed()));
                    if payload["count"].as_u64().unwrap_or_default() == 0 {
                        empty += 1;
                    }
                    if payload["degraded"] == Value::Bool(true) {
                        degraded += 1;
                        if degraded_reason.is_none() {
                            degraded_reason =
                                payload["degraded_reason"].as_str().map(str::to_owned);
                        }
                    }
                }
                cells.push(RetrievalCell {
                    filter: filter_name,
                    limit,
                    mode,
                    stats: LatencyStats::from_micros(micros),
                    empty,
                    degraded,
                    degraded_reason,
                });
            }
        }
    }
    RetrievalReport {
        samples: queries.len(),
        cells,
    }
}

/// Assert one measured matrix: no channel degrades unexpectedly, and every query
/// matches something (an empty result would mean the index is broken).
fn assert_retrieval_matrix(retrieval: &RetrievalReport, require_vectors: bool) {
    for cell in &retrieval.cells {
        assert_eq!(
            cell.stats.samples, retrieval.samples,
            "cell {} / limit {} / {}",
            cell.filter, cell.limit, cell.mode
        );
        if cell.mode == SearchMode::Fts {
            // `fts` mode always reports the `mode_fts` degradation of its own
            // design; that is not a broken vector index.
            assert_eq!(
                cell.degraded, retrieval.samples,
                "fts mode reports its own mode_fts degradation"
            );
        } else if require_vectors {
            assert_eq!(
                cell.degraded, 0,
                "no retrieval cell may degrade ({} / limit {} / {}): {:?}",
                cell.filter, cell.limit, cell.mode, cell.degraded_reason
            );
        }
        // A vector-only cell can only answer when a vector generation exists;
        // full-text and hybrid (which keeps its full-text channel) must always
        // match something, otherwise the index itself is broken.
        if require_vectors || cell.mode != SearchMode::Vector {
            assert_eq!(
                cell.empty, 0,
                "every query must match something in {} / limit {} / {}",
                cell.filter, cell.limit, cell.mode
            );
        }
    }
}

// ---------------------------------------------------------------------------
// semantic entity search measurement
// ---------------------------------------------------------------------------

/// One entity kind's measured latency.
struct EntityCell {
    stats: LatencyStats,
    empty: usize,
}

/// Semantic entity search over categories, tags and narratives.
struct EntityReport {
    json: Value,
    cells: Vec<(String, EntityCell)>,
}

/// Measure `semantic_entity_search` for every kind, also recording live totals.
fn measure_entity_search(core: &IwCore, queries: &[String]) -> EntityReport {
    let mut json = json!({ "queries_per_kind": queries.len(), "kinds": {}, "totals": {} });
    let mut cells = Vec::with_capacity(ENTITY_KINDS.len());
    let mut overall = Vec::with_capacity(queries.len() * ENTITY_KINDS.len());
    for kind in ENTITY_KINDS {
        let mut micros = Vec::with_capacity(queries.len());
        let mut empty = 0_usize;
        let mut total = 0_u64;
        for query in queries {
            core.semantic_entity_search(query, kind, 10)
                .expect("a warm-up entity search");
            let started = Instant::now();
            let payload = core
                .semantic_entity_search(query, kind, 10)
                .expect("a measured entity search");
            micros.push(micros_of(started.elapsed()));
            if payload["hits"].as_array().map(Vec::len).unwrap_or_default() == 0 {
                empty += 1;
            }
            total = payload["total"].as_u64().unwrap_or_default();
        }
        overall.extend(micros.iter().copied());
        let stats = LatencyStats::from_micros(micros);
        json["kinds"][kind] = stats.to_json();
        json["totals"][kind] = json!(total);
        cells.push((kind.to_owned(), EntityCell { stats, empty }));
    }
    json["overall"] = LatencyStats::from_micros(overall).to_json();
    EntityReport { json, cells }
}

// ---------------------------------------------------------------------------
// latency statistics
// ---------------------------------------------------------------------------

/// A latency distribution in milliseconds.
#[derive(Debug, Clone, Default)]
struct LatencyStats {
    samples: usize,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

impl LatencyStats {
    fn from_micros(mut micros: Vec<u64>) -> Self {
        if micros.is_empty() {
            return Self::default();
        }
        let samples = micros.len();
        let total: u64 = micros.iter().copied().sum();
        micros.sort_unstable();
        Self {
            samples,
            mean_ms: round3(total as f64 / samples as f64 / 1_000.0),
            p50_ms: percentile_ms(&micros, 50.0),
            p95_ms: percentile_ms(&micros, 95.0),
            p99_ms: percentile_ms(&micros, 99.0),
            max_ms: round3(micros[samples - 1] as f64 / 1_000.0),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "samples": self.samples,
            "mean_ms": self.mean_ms,
            "p50_ms": self.p50_ms,
            "p95_ms": self.p95_ms,
            "p99_ms": self.p99_ms,
            "max_ms": self.max_ms,
        })
    }
}

/// Nearest-rank percentile of sorted microsecond samples, in milliseconds.
fn percentile_ms(sorted: &[u64], percent: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((percent / 100.0) * sorted.len() as f64).ceil().max(1.0);
    let index = usize::try_from(rank as u64)
        .unwrap_or(sorted.len())
        .min(sorted.len())
        - 1;
    round3(sorted[index] as f64 / 1_000.0)
}

// ---------------------------------------------------------------------------
// the report
// ---------------------------------------------------------------------------

/// Assemble the JSON report from the measurements.
fn build_report(
    spec: &CorpusSpec,
    queries: usize,
    dataset: &Dataset,
    build: &BuildTimings,
    pipeline: &PipelineReport,
    retrieval: &RetrievalReport,
    entities: &EntityReport,
) -> Value {
    json!({
        "schema_version": 1,
        "generated_at_unix_ms": generated_at_ms(),
        "scale": {
            "items": spec.items,
            "queries": queries,
            "seed": spec.seed,
            "categories": spec.categories,
            "tags": spec.tags,
            "min_body_chars": spec.min_body_chars,
            "max_body_chars": spec.max_body_chars,
        },
        "write": {
            "items_ms": build.items_ms,
            "relations_narratives_ms": build.relations_narratives_ms,
            "index_build_ms": build.index_build_ms,
            "vector_build_ms": build.vector_build_ms,
            "total_ms": round3(build.total_ms()),
            "items_per_second": build.items_per_second(spec.items),
            "chunks": build.chunks,
            "vectors": build.vectors,
            "vector_error": build.vector_error,
        },
        "pipeline": pipeline.to_json(),
        "retrieval": retrieval.to_json(),
        "semantic_entity_search": entities.json,
        "database": database_report(dataset, build),
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "process": {
                "rss_peak_bytes": Value::Null,
                "sampled_by": "scripts/scale-bench.cmd",
            },
        },
    })
}

/// Volumes, counts and integrity results of the written database.
fn database_report(dataset: &Dataset, build: &BuildTimings) -> Value {
    let db = &dataset.db;
    let path = db.path().to_path_buf();
    let integrity = db.integrity_check().expect("PRAGMA integrity_check");
    let foreign_keys = db
        .foreign_key_violations()
        .expect("PRAGMA foreign_key_check");
    let index_status =
        index::status(db, inflow_parsing::chunking::CHUNKER_VERSION).expect("chunk index status");
    let vector_status = vectors::status(db).expect("embedding status");
    let counts = db
        .read(|connection| {
            let chunks = repositories::count_chunks_for_generation(
                connection,
                index_status.active_generation,
            )?;
            let embeddings = vectors::count_embeddings(connection, vector_status.generation)?;
            Ok((chunks, embeddings))
        })
        .expect("storage counts");
    json!({
        "path": "<temporary data dir>/infoworld.db",
        "db_bytes": file_len(&path),
        "wal_bytes": file_len(&wal_path(&path)),
        "shm_bytes": file_len(&shm_path(&path)),
        "chunks": counts.0,
        "vectors": counts.1,
        "index": {
            "generation": index_status.active_generation,
            "status": index_status.status.as_str(),
            "chunker_version": index_status.chunker_version,
            "document_count": index_status.document_count,
            "chunk_count": index_status.chunk_count,
        },
        "vector_index": {
            "generation": vector_status.generation,
            "status": vector_status.status.as_str(),
            "provider_id": vector_status.provider_id,
            "model": vector_status.model,
            "dimensions": vector_status.dimensions,
            "chunk_count": vector_status.chunk_count,
        },
        "integrity_check": {
            "ok": integrity.is_empty(),
            "problems": integrity,
        },
        "foreign_key_violations": foreign_keys,
        "built_chunks": build.chunks,
    })
}

/// Where the report goes: `INFOWORLD_SCALE_OUT`, else the workspace default.
fn report_path() -> PathBuf {
    let configured =
        std::env::var("INFOWORLD_SCALE_OUT").unwrap_or_else(|_| DEFAULT_REPORT.to_owned());
    let path = PathBuf::from(configured);
    if path.is_absolute() {
        path
    } else {
        workspace_root().join(path)
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .expect("the workspace root above crates/inflow-core")
}

fn write_report(path: &Path, report: &Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the report directory");
    }
    let mut text = serde_json::to_string_pretty(report).expect("serialise the report");
    text.push('\n');
    std::fs::write(path, text).expect("write the report");
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Keep SQLite's spill files inside the build tree when `%TEMP%` is not writable.
///
/// The vector rebuild and the vector search sort a few megabytes of rows, which
/// SQLite spills into `GetTempPath()`. A restricted shell (sandboxed agent, CI
/// job, locked-down machine) may refuse those writes, and SQLite then fails the
/// statement with `unable to open database file` — a benchmark failure that has
/// nothing to do with the code under test. When the process temp root is not
/// writable, both Windows temp variables are pointed at the (writable) build
/// tree instead; a normal developer shell keeps its default temp location.
fn ensure_writable_sqlite_temp() {
    let probe = std::env::temp_dir().join("infoworld-scale-temp-probe");
    if std::fs::write(&probe, b"probe").is_ok() {
        let _ = std::fs::remove_file(&probe);
        return;
    }
    let fallback = workspace_root().join("target").join("testkit-tmp");
    if std::fs::create_dir_all(&fallback).is_err() {
        return;
    }
    std::env::set_var("TMP", &fallback);
    std::env::set_var("TEMP", &fallback);
}

/// Build one query per stride position from the corpus titles.
///
/// Every query is two distinct words taken from one generated title, so both
/// terms exist in the indexed text and the trigram full-text channel has a real
/// match to rank: an empty result means a broken index, not an unlucky query.
fn build_queries(corpus: &[CorpusItem], count: usize) -> Vec<String> {
    assert!(!corpus.is_empty(), "queries need a non-empty corpus");
    let mut queries = Vec::with_capacity(count);
    for index in 0..count {
        let position = index.wrapping_mul(7_919).wrapping_add(13) % corpus.len();
        let entry = &corpus[position];
        let words: Vec<&str> = entry
            .title
            .split_whitespace()
            .filter(|word| word.chars().count() >= 3)
            .collect();
        let query = match words.as_slice() {
            [first, second, ..] => format!("{first} {second}"),
            [only] => (*only).to_owned(),
            [] => "project".to_owned(),
        };
        queries.push(query);
    }
    queries
}

fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => raw.trim().parse::<usize>().unwrap_or_else(|error| {
            panic!("{name} must be a positive integer, got {raw:?}: {error}")
        }),
        Err(_) => default,
    }
}

fn millis(duration: Duration) -> f64 {
    round3(duration.as_secs_f64() * 1_000.0)
}

fn micros_of(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round3(value: f64) -> f64 {
    (value * 1_000.0).round() / 1_000.0
}

fn generated_at_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default()
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or_default()
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut raw = path.as_os_str().to_owned();
    raw.push(suffix);
    PathBuf::from(raw)
}

fn wal_path(path: &Path) -> PathBuf {
    sibling(path, "-wal")
}

fn shm_path(path: &Path) -> PathBuf {
    sibling(path, "-shm")
}
