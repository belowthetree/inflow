//! Retrieval-only evaluation with a large distractor corpus (M1 T1.4).
//!
//! T1.3 scored retrieval inside `quality_eval.rs`, but that run has two
//! structural limits: its corpus is only the 73 fixture items (so `recall@10`
//! is pinned at 1.0 and cannot show a difference) and it always uses the
//! `local_hashing` embedder (so every entity cosine stays below the 0.5
//! expansion cutoff and entity expansion is a no-op).
//!
//! This file measures retrieval **only**, on a corpus large enough to make the
//! metric move:
//!
//! * the 73 fixture items are captured and their category / tags are rewritten
//!   to the fixture's expected labels (through `IwCore::update_item`), so a
//!   retrieval filtered by an expected label can actually hit them;
//! * `INFOWORLD_RETRIEVAL_DISTRACTORS` deterministic items from
//!   [`inflow_testkit::corpus::generate`] (default 300 here, 2 000 in the runner,
//!   fixed seed) are captured as retrieval noise and never scored;
//! * the five model-driven pipeline stages are disabled through the real
//!   pipeline-settings facade, so a worker pass only parses and embeds — 2 000
//!   distractors must never reach a chat model;
//! * the expected categories / tags are written as entity vectors from a
//!   second `Db` handle with the same embedder identity as the core, so
//!   `semantic_entity_search` has something to score even though the pipeline
//!   never ran.
//!
//! Scoring is read-only. For each of the thirty answerable questions:
//!
//! * `baseline` is the deduplicated hit order of
//!   `search_hybrid(question, 10, Hybrid, SearchFilters::none())`;
//! * `expanded` keeps every `category` / `tag` entity hit whose score reaches
//!   `INFOWORLD_RETRIEVAL_MIN_SCORE` (default 0.5), runs one filtered hybrid
//!   search per label, interleaves those lists by rank, de-duplicates, stops at
//!   ten and fills the remaining slots from `baseline`;
//! * `entity_hit` asks whether an expected category or tag is one of the top
//!   five category / tag entity hits.
//!
//! The six unanswerable questions only record whether retrieval returned
//! anything; they are an information item, not part of the recall aggregate.
//!
//! ```text
//! # non-ignored self-check: structure and invariants only
//! cargo test -p inflow-core --test retrieval_eval
//!
//! # the opt-in runner prints its usage and exits 0 without the env var
//! cargo test -p inflow-core --test retrieval_eval -- --ignored
//!
//! # local hashing, 2 000 distractors, writes target/retrieval-eval/report.{json,md}
//! $env:INFOWORLD_RETRIEVAL_EVAL = "1"
//! cargo test -p inflow-core --test retrieval_eval -- --ignored --nocapture
//!
//! # built-in ONNX model (needs an installed model directory)
//! $env:INFOWORLD_RETRIEVAL_EMBEDDING = "builtin_onnx"
//! $env:INFOWORLD_RETRIEVAL_MODELS_DIR = "$env:USERPROFILE\.infoworld\models\embeddings"
//! cargo test -p inflow-core --test retrieval_eval -- --ignored --nocapture
//! ```
//!
//! Every run uses its own [`TempDataDir`]; no test touches the real user data
//! directory. The self-check is pinned to `local_hashing` so it needs no model
//! and stays deterministic; the runner honours `INFOWORLD_RETRIEVAL_EMBEDDING`.
//!
//! Report shape (stable keys, `report.json`):
//!
//! ```json
//! {"schema_version":1,"generated_at":"...","corpus":{...},"embedding":{...},
//!  "thresholds":{...},"questions":[{...,"labels":[],"label_scores":[]}],
//!  "aggregate":{"retrieval_recall_at_10":...,"expanded_recall_at_10":...,
//!  "expansion_gain":...,"entity_hit_rate":...,"questions_below_baseline":...,
//!  "average_elapsed_ms":...},"skipped":null,"notes":[...]}
//! ```

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use inflow_core::dto::{
    CaptureTextInput, EmbeddingSettingsInput, JobStatus,
    PipelineSettingValue as PipelineSettingValueDto, PipelineSettings as PipelineSettingsDto,
    PipelineStageSetting as PipelineStageSettingDto,
};
use inflow_core::{CloudPolicy, IwCore, SearchFilters, SearchMode};
use inflow_pipeline::contracts::PipelineSettingValue;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::settings::default_settings;
use inflow_rag::settings::load_rag_settings;
use inflow_storage::db::Db;
use inflow_storage::entity_vectors::{
    entity_count, index_entities, live_entity_count, EntityEntry, EntityKind,
};
use inflow_storage::repositories;
use inflow_testkit::corpus::{generate, CorpusSpec};
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const ITEMS_JSON: &str = include_str!("fixtures/quality/items.json");
const CLUSTERS_JSON: &str = include_str!("fixtures/quality/clusters.json");
const QUESTIONS_JSON: &str = include_str!("fixtures/quality/questions.json");

/// Report directory relative to the workspace root.
const REPORT_DIR: &str = "target/retrieval-eval";
/// Distractors captured by the non-ignored self-check.
const SELF_CHECK_DISTRACTORS: usize = 300;
/// Distractors captured by the opt-in runner.
const RUNNER_DISTRACTORS: usize = 2_000;
/// Fixed seed of the deterministic distractor corpus.
const DISTRACTOR_SEED: u64 = 0x7A11_5EED;
/// Default minimum entity similarity for a label to drive query expansion.
const DEFAULT_MIN_SCORE: f64 = 0.5;
/// Hits requested per retrieval call (`recall@10`).
const RETRIEVAL_LIMIT: u32 = 10;
/// Entity candidates requested per kind.
const ENTITY_LIMIT: u32 = 5;
/// Entity kinds that can drive expansion (a narrative has no search filter).
const EXPANSION_KINDS: [&str; 2] = ["category", "tag"];
/// Page size of `list_jobs` (its documented maximum).
const JOB_PAGE_LIMIT: u32 = 500;
/// Pipeline jobs whose stage rows are inspected for the no-op assertion.
const PIPELINE_SAMPLES: usize = 3;

/// One fixture item (only the fields retrieval scoring needs).
#[derive(Debug, Clone, Deserialize)]
struct FixtureItem {
    id: String,
    #[serde(default)]
    cluster: Option<String>,
    title: String,
    text: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    cloud_policy: Option<String>,
}

/// One expected narrative cluster, used only as the category / tag default.
#[derive(Debug, Clone, Deserialize)]
struct Cluster {
    id: String,
    category: String,
    tags: Vec<String>,
}

/// `items.json`.
#[derive(Debug, Deserialize)]
struct CorpusFile {
    version: u32,
    items: Vec<FixtureItem>,
}

/// `clusters.json`.
#[derive(Debug, Deserialize)]
struct ClusterFile {
    version: u32,
    clusters: Vec<Cluster>,
}

/// One evaluation question.
#[derive(Debug, Clone, Deserialize)]
struct Question {
    id: String,
    #[serde(default = "default_answerable")]
    answerable: bool,
    question: String,
    #[serde(default)]
    expected_item_ids: Vec<String>,
}

/// The `answerable` default of [`Question`] (`true` when the fixture omits it).
fn default_answerable() -> bool {
    true
}

/// `questions.json`.
#[derive(Debug, Deserialize)]
struct QuestionFile {
    version: u32,
    questions: Vec<Question>,
}

/// The validated fixture set.
struct Dataset {
    items: Vec<FixtureItem>,
    clusters: BTreeMap<String, Cluster>,
    questions: Vec<Question>,
}

impl Dataset {
    /// Parse and cross-check the fixtures.
    ///
    /// A broken fixture is a test-authoring error, so this panics with the exact
    /// mismatch instead of quietly scoring nothing.
    fn load() -> Self {
        let corpus: CorpusFile = serde_json::from_str(ITEMS_JSON).expect("items.json must parse");
        let clusters: ClusterFile =
            serde_json::from_str(CLUSTERS_JSON).expect("clusters.json must parse");
        let questions: QuestionFile =
            serde_json::from_str(QUESTIONS_JSON).expect("questions.json must parse");
        assert_eq!(corpus.version, 1, "unsupported items.json version");
        assert_eq!(clusters.version, 1, "unsupported clusters.json version");
        assert_eq!(questions.version, 1, "unsupported questions.json version");
        assert_eq!(corpus.items.len(), 73, "the fixture corpus has 73 items");
        assert_eq!(questions.questions.len(), 36, "the corpus has 36 questions");
        assert_eq!(
            questions
                .questions
                .iter()
                .filter(|question| question.answerable)
                .count(),
            30,
            "thirty of the questions are answerable"
        );

        let mut item_ids = BTreeSet::new();
        for item in &corpus.items {
            assert!(
                item_ids.insert(item.id.clone()),
                "duplicate fixture item id {}",
                item.id
            );
            assert!(!item.title.trim().is_empty(), "{} has no title", item.id);
            assert!(!item.text.trim().is_empty(), "{} has no text", item.id);
        }
        let mut by_id = BTreeMap::new();
        for cluster in clusters.clusters {
            assert!(
                by_id.insert(cluster.id.clone(), cluster).is_none(),
                "duplicate cluster id"
            );
        }
        for item in &corpus.items {
            if let Some(cluster) = &item.cluster {
                assert!(
                    by_id.contains_key(cluster),
                    "{} references unknown cluster {cluster}",
                    item.id
                );
            }
        }
        for question in &questions.questions {
            assert!(
                !question.question.trim().is_empty(),
                "{} has no question text",
                question.id
            );
            for expected in &question.expected_item_ids {
                assert!(
                    item_ids.contains(expected),
                    "{} references unknown item {expected}",
                    question.id
                );
            }
            if question.answerable {
                assert!(
                    !question.expected_item_ids.is_empty(),
                    "{} must expect at least one item",
                    question.id
                );
            } else {
                assert!(
                    question.expected_item_ids.is_empty(),
                    "{} is unanswerable and must not expect items",
                    question.id
                );
            }
        }

        Self {
            items: corpus.items,
            clusters: by_id,
            questions: questions.questions,
        }
    }

    /// The expected category of one item (item override or cluster default).
    fn expected_category(&self, item: &FixtureItem) -> Option<String> {
        item.category.clone().or_else(|| {
            item.cluster
                .as_ref()
                .and_then(|cluster| self.clusters.get(cluster))
                .map(|cluster| cluster.category.clone())
        })
    }

    /// The expected tags of one item (item override or cluster default).
    fn expected_tags(&self, item: &FixtureItem) -> Vec<String> {
        item.tags.clone().unwrap_or_else(|| {
            item.cluster
                .as_ref()
                .and_then(|cluster| self.clusters.get(cluster))
                .map_or_else(Vec::new, |cluster| cluster.tags.clone())
        })
    }

    /// Every expected category label, de-duplicated and sorted.
    fn expected_categories(&self) -> BTreeSet<String> {
        self.items
            .iter()
            .filter_map(|item| self.expected_category(item))
            .collect()
    }

    /// Every expected tag label, de-duplicated and sorted.
    fn expected_tag_labels(&self) -> BTreeSet<String> {
        self.items
            .iter()
            .flat_map(|item| self.expected_tags(item))
            .collect()
    }

    /// The normalised expected category / tag labels of one question.
    fn expected_entity_labels(&self, expected_item_ids: &[String]) -> BTreeSet<String> {
        let mut labels = BTreeSet::new();
        for fixture_id in expected_item_ids {
            let Some(item) = self.items.iter().find(|item| &item.id == fixture_id) else {
                continue;
            };
            if let Some(category) = self.expected_category(item) {
                labels.insert(normalize_label(&category));
            }
            for tag in self.expected_tags(item) {
                labels.insert(normalize_label(&tag));
            }
        }
        labels
    }
}

// ---------------------------------------------------------------------------
// Run configuration
// ---------------------------------------------------------------------------

/// Which embedding provider the run pins before it captures anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmbeddingChoice {
    LocalHashing,
    BuiltinOnnx,
}

impl EmbeddingChoice {
    /// The stable wire name of the provider.
    fn as_str(self) -> &'static str {
        match self {
            Self::LocalHashing => "local_hashing",
            Self::BuiltinOnnx => "builtin_onnx",
        }
    }
}

/// Everything one run needs.
#[derive(Debug, Clone)]
struct Config {
    distractors: usize,
    embedding: EmbeddingChoice,
    min_score: f64,
    models_dir: Option<PathBuf>,
    require_model: bool,
    out_dir: PathBuf,
}

/// The scripted, deterministic self-check configuration.
fn self_check_config() -> Config {
    Config {
        distractors: env_usize("INFOWORLD_RETRIEVAL_DISTRACTORS", SELF_CHECK_DISTRACTORS),
        // Pinned on purpose: the self-check must not need a model and must not
        // change what it measures when the shell has an embedding env var set.
        embedding: EmbeddingChoice::LocalHashing,
        min_score: env_min_score(DEFAULT_MIN_SCORE),
        models_dir: None,
        require_model: false,
        out_dir: default_report_dir(),
    }
}

/// Resolve the environment-driven runner configuration.
fn env_config() -> Result<Config, String> {
    let distractors = env_usize("INFOWORLD_RETRIEVAL_DISTRACTORS", RUNNER_DISTRACTORS);
    let embedding = match std::env::var("INFOWORLD_RETRIEVAL_EMBEDDING") {
        Ok(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "local_hashing" => EmbeddingChoice::LocalHashing,
            "builtin_onnx" => EmbeddingChoice::BuiltinOnnx,
            other => {
                return Err(format!(
                    "INFOWORLD_RETRIEVAL_EMBEDDING must be local_hashing or builtin_onnx, got {other:?}"
                ))
            }
        },
        Err(_) => EmbeddingChoice::LocalHashing,
    };
    let models_dir = std::env::var_os("INFOWORLD_RETRIEVAL_MODELS_DIR")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty());
    let require_model = std::env::var("INFOWORLD_RETRIEVAL_REQUIRE_MODEL").as_deref() == Ok("1");
    let min_score = env_min_score(DEFAULT_MIN_SCORE);
    let out_dir = match std::env::var_os("INFOWORLD_RETRIEVAL_OUT") {
        Some(raw) => {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else {
                // A relative override is resolved against the workspace root, so
                // `INFOWORLD_RETRIEVAL_OUT=target/foo` means the same thing from
                // any test binary.
                workspace_root().join(path)
            }
        }
        None => default_report_dir(),
    };
    Ok(Config {
        distractors,
        embedding,
        min_score,
        models_dir,
        require_model,
        out_dir,
    })
}

/// One environment-driven count (`0` is allowed: fixtures only).
fn env_usize(key: &str, default: usize) -> usize {
    match std::env::var(key) {
        Ok(raw) => raw.trim().parse::<usize>().unwrap_or_else(|_| {
            panic!("{key} must be a non-negative integer, got {raw:?}");
        }),
        Err(_) => default,
    }
}

/// One environment-driven expansion threshold in `0..=1`.
fn env_min_score(default: f64) -> f64 {
    match std::env::var("INFOWORLD_RETRIEVAL_MIN_SCORE") {
        Ok(raw) => {
            let value: f64 = raw.trim().parse().unwrap_or_else(|_| {
                panic!("INFOWORLD_RETRIEVAL_MIN_SCORE must be a number in 0..=1, got {raw:?}");
            });
            assert!(
                value.is_finite() && (0.0..=1.0).contains(&value),
                "INFOWORLD_RETRIEVAL_MIN_SCORE must be in 0..=1, got {raw:?}"
            );
            value
        }
        Err(_) => default,
    }
}

/// The repository root, with Windows' verbatim prefix removed.
fn workspace_root() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let resolved = std::fs::canonicalize(&root).unwrap_or(root);
    let display = resolved.to_string_lossy();
    let cleaned = display.strip_prefix(r"\\?\").unwrap_or(&display);
    PathBuf::from(cleaned)
}

/// Default report directory under the workspace `target/`.
fn default_report_dir() -> PathBuf {
    // `REPORT_DIR` is "target/retrieval-eval"; join the two segments so a
    // Windows path never mixes separators.
    workspace_root().join("target").join("retrieval-eval")
}

// ---------------------------------------------------------------------------
// Corpus construction (shared by the self-check and the runner)
// ---------------------------------------------------------------------------

/// Counts the report needs about the corpus the run built.
#[derive(Debug, Clone)]
struct CorpusStats {
    fixture_items: usize,
    distractor_items: usize,
    total_items: u64,
    chunks: u64,
    expected_categories: usize,
    expected_tags: usize,
    entity_rows: usize,
    embed_jobs: usize,
    pipeline_jobs: usize,
    job_total: usize,
    elapsed_ms: u64,
}

/// One throw-away data directory, the core over it and the fixture id map.
struct BuiltCorpus {
    core: IwCore,
    fixture_of_item: BTreeMap<String, String>,
    embedding: Value,
    stats: CorpusStats,
    // Declared last so the directory is removed after the core and every
    // connection it owns have been dropped.
    _dir: TempDataDir,
}

/// Build the corpus: disable the pipeline, capture everything, embed, index the
/// expected entities. `None` means the run was skipped (a missing model).
fn build_corpus(dataset: &Dataset, config: &Config) -> Option<BuiltCorpus> {
    ensure_writable_sqlite_temp();
    let started = Instant::now();
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open the retrieval-eval core");

    // The model-driven stages must not run: every captured item (2 000
    // distractors included) enqueues a pipeline job, and those stages would try
    // to reach a chat model. Disabling the pipeline through the real settings
    // facade keeps `process_jobs` on parse / embed only.
    disable_pipeline(&core);
    assert!(
        !core
            .desktop_pipeline_settings()
            .expect("read the pipeline settings")
            .settings
            .enabled,
        "the pipeline must stay disabled for the whole run"
    );

    if config.embedding == EmbeddingChoice::BuiltinOnnx
        && !install_builtin_model(&core, &dir, config)
    {
        return None;
    }
    if config.embedding == EmbeddingChoice::LocalHashing {
        core.update_rag_settings(&json!({"embedding": {"provider": "local_hashing"}}))
            .expect("the local hashing embedder must be pinnable");
    }

    let mut fixture_of_item: BTreeMap<String, String> = BTreeMap::new();
    let mut captured_fixtures: Vec<(String, u32)> = Vec::with_capacity(dataset.items.len());
    let mut expected_pipeline_jobs = 0usize;
    for item in &dataset.items {
        let captured = core
            .capture_text(capture_input(item))
            .unwrap_or_else(|error| panic!("capture {} failed: {error}", item.id));
        fixture_of_item.insert(captured.item.id.clone(), item.id.clone());
        captured_fixtures.push((captured.item.id.clone(), captured.item.revision));
        expected_pipeline_jobs += 1;
    }

    // Deterministic distractors: generated categories / tags are kept as-is and
    // they are never scored, only retrieved against.
    let generated = generate(&distractor_spec(config.distractors));
    assert_eq!(
        generated.len(),
        config.distractors,
        "the generator produces the requested number of distractors"
    );
    for item in &generated {
        core.capture_text(CaptureTextInput {
            text: item.body.clone(),
            title: Some(item.title.clone()),
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .unwrap_or_else(|error| panic!("capture a distractor failed: {error}"));
        expected_pipeline_jobs += 1;
    }

    let processed = core
        .process_jobs(usize::MAX)
        .expect("one explicit worker pass over the corpus");
    assert!(
        !processed.is_empty(),
        "the worker pass must claim the queued jobs"
    );

    // Retrieval filtered by an expected label can only hit an item whose stored
    // label is the expected one, and the rule-based capture label is not. The
    // rewrite bumps the item revision, so it must run *after* the capture's
    // embedding job drained: an update before the first pass would turn that
    // embed job into a `revision_conflict`.
    for (item, (item_id, revision)) in dataset.items.iter().zip(&captured_fixtures) {
        let Some(patch) = expected_metadata_patch(dataset, item) else {
            continue;
        };
        core.update_item(item_id, *revision, &patch)
            .unwrap_or_else(|error| panic!("update {} failed: {error}", item.id));
        expected_pipeline_jobs += 1;
    }
    let processed = core
        .process_jobs(usize::MAX)
        .expect("one explicit worker pass over the metadata jobs");
    assert!(
        !processed.is_empty(),
        "the metadata rewrite must enqueue embedding and pipeline jobs"
    );

    if config.embedding == EmbeddingChoice::BuiltinOnnx {
        // The settings switch leaves the previous generation untouched; make the
        // vector generation current explicitly, as the settings page does.
        core.rebuild_vector_index()
            .expect("rebuild the built-in embedding generation");
    }

    let db = Db::open(dir.join("infoworld.db")).expect("open a second storage handle");
    let total_items = db
        .read(repositories::count_items)
        .expect("count the stored items");
    assert_eq!(
        total_items as usize,
        dataset.items.len() + config.distractors,
        "every fixture item and every distractor must be stored"
    );

    // The entity vectors the `semantic_index` stage would normally write. The
    // second handle uses the persisted RAG settings, so the identity
    // (provider / model / width) matches what the core's searches use.
    let settings = load_rag_settings(&db).expect("load the persisted RAG settings");
    let models_root = dir.join("models").join("embeddings");
    let embedder =
        inflow_rag::build_embedding_provider_with_models(&settings.embedding, Some(&models_root))
            .expect("build the same embedder identity as the core");
    let storage_embedder: &dyn inflow_storage::vectors::Embedder = embedder.as_ref();
    let entries = entity_entries(dataset);
    let written = index_entities(&db, storage_embedder, &entries).expect("write entity vectors");
    assert_eq!(
        written,
        entries.len(),
        "every expected category and tag must be indexed"
    );
    let categories = dataset.expected_categories();
    let tags = dataset.expected_tag_labels();
    for (kind, expected) in [
        (EntityKind::Category, categories.len()),
        (EntityKind::Tag, tags.len()),
    ] {
        let stored = entity_count(&db, storage_embedder, kind).expect("count the entity vectors");
        assert_eq!(
            stored as usize, expected,
            "the entity vector rows of {kind} must equal the expected labels"
        );
        let live =
            live_entity_count(&db, storage_embedder, kind).expect("count the live entity vectors");
        assert_eq!(
            live, stored,
            "every expected {kind} label must still be used by a visible item"
        );
    }

    let rag = core.rag_status().expect("read the RAG status");
    let embedding = json!({
        "provider": rag["embedding"]["provider"],
        "model": rag["embedding"]["model"],
        "dimensions": rag["embedding"]["dimensions"],
    });
    assert_eq!(
        embedding["provider"].as_str(),
        Some(config.embedding.as_str()),
        "the run must use the embedding provider it selected"
    );
    let chunks = rag["index"]["chunk_count"]
        .as_u64()
        .expect("the index status has a chunk count");
    assert!(chunks > 0, "the corpus must produce at least one chunk");

    let jobs = collect_jobs(&core);
    let mut embed_jobs = 0usize;
    let mut pipeline_jobs = 0usize;
    let mut pipeline_ids: Vec<String> = Vec::new();
    for job in &jobs {
        let job_id = job["id"].as_str().unwrap_or("-");
        assert_eq!(
            job["status"],
            JobStatus::Succeeded.as_str(),
            "job {job_id} (type {}, error {:?} / {:?}) must end succeeded",
            job["type"].as_str().unwrap_or("-"),
            job["error_code"],
            job["error_message"]
        );
        match job["type"].as_str() {
            Some("embed_document") => embed_jobs += 1,
            Some("process_pipeline") => {
                pipeline_jobs += 1;
                if let Some(id) = job["id"].as_str() {
                    pipeline_ids.push(id.to_owned());
                }
            }
            other => panic!("unexpected job type {other:?}"),
        }
    }
    assert_eq!(
        pipeline_jobs, expected_pipeline_jobs,
        "every capture and every metadata update enqueues exactly one pipeline job"
    );
    assert_eq!(
        embed_jobs, expected_pipeline_jobs,
        "every capture and every metadata update enqueues exactly one embedding job"
    );
    assert_pipeline_did_not_run(&core, &pipeline_ids, &fixture_of_item);

    Some(BuiltCorpus {
        core,
        fixture_of_item,
        embedding,
        stats: CorpusStats {
            fixture_items: dataset.items.len(),
            distractor_items: config.distractors,
            total_items,
            chunks,
            expected_categories: categories.len(),
            expected_tags: tags.len(),
            entity_rows: written,
            embed_jobs,
            pipeline_jobs,
            job_total: jobs.len(),
            elapsed_ms: elapsed_ms(started),
        },
        _dir: dir,
    })
}

/// Disable the pipeline globally through the real settings facade.
///
/// Built from the built-in registry's definitions and `default_settings`, so the
/// persisted payload is exactly the default with the global switch off: stages
/// keep their declared options and the runner skips every one of them.
fn disable_pipeline(core: &IwCore) {
    let registry = PipelineRegistry::builtin().expect("the built-in pipeline registry");
    let definitions = registry.definitions();
    let mut settings = default_settings(&definitions);
    settings.enabled = false;
    let dto = PipelineSettingsDto {
        version: settings.version,
        enabled: settings.enabled,
        stages: settings
            .stages
            .iter()
            .map(|stage| PipelineStageSettingDto {
                id: stage.id.clone(),
                enabled: stage.enabled,
                options: stage
                    .options
                    .iter()
                    .map(|(key, value)| (key.clone(), setting_value_dto(value)))
                    .collect(),
            })
            .collect(),
    };
    let saved = core
        .desktop_update_pipeline_settings(&dto)
        .expect("persist the disabled pipeline settings");
    assert!(
        !saved.settings.enabled,
        "the disabled pipeline settings must be persisted"
    );
    assert_eq!(
        saved.settings.stages.len(),
        5,
        "five pipeline stages stay declared"
    );
}

/// Map one pipeline option value onto the wire DTO.
fn setting_value_dto(value: &PipelineSettingValue) -> PipelineSettingValueDto {
    match value {
        PipelineSettingValue::Bool(value) => PipelineSettingValueDto::Bool(*value),
        PipelineSettingValue::Number(value) => PipelineSettingValueDto::Number(*value),
        PipelineSettingValue::Text(value) => PipelineSettingValueDto::Text(value.clone()),
    }
}

/// Keep SQLite's spill files inside the build tree when `%TEMP%` is not writable.
///
/// `list_jobs` sorts up to a few thousand job rows and SQLite spills that sort
/// into `GetTempPath()`; a restricted shell refuses those writes, and SQLite then
/// fails the statement with `unable to open database file`. Mirrors the
/// `scale_bench` private helper: when the process temp root is not writable, both
/// Windows temp variables point at the (writable) build tree instead. A normal
/// developer shell keeps its default temp location.
fn ensure_writable_sqlite_temp() {
    let probe = std::env::temp_dir().join("infoworld-retrieval-temp-probe");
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

/// Copy one installed built-in model into the temporary data directory and pin
/// it. Returns `false` (after printing why) when the run must be skipped.
fn install_builtin_model(core: &IwCore, dir: &TempDataDir, config: &Config) -> bool {
    let spec = inflow_rag::builtin::default_model();
    let Some(models_dir) = config.models_dir.as_deref() else {
        return skip_run(
            "builtin_onnx 需要 INFOWORLD_RETRIEVAL_MODELS_DIR 指向已安装的模型目录（其下应有 <model_id>/）",
            config.require_model,
        );
    };
    let source = models_dir.join(spec.id);
    if !source.is_dir() {
        return skip_run(
            &format!(
                "模型目录 {} 下没有 catalog 默认模型 {}（目录内容不在预期位置）",
                models_dir.display(),
                spec.id
            ),
            config.require_model,
        );
    }
    let target = dir.join("models").join("embeddings").join(spec.id);
    copy_dir(&source, &target).expect("copy the built-in model into the temporary data directory");
    let page = core.embedding_page().expect("read the embedding page");
    let installed = page
        .models
        .models
        .iter()
        .any(|model| model.id == spec.id && model.installed);
    if !installed {
        return skip_run(
            &format!(
                "复制的 {} 缺少 manifest.json 或文件大小与 catalog 不一致，无法确认已安装",
                target.display()
            ),
            config.require_model,
        );
    }
    core.save_embedding_settings(&EmbeddingSettingsInput {
        provider: EmbeddingChoice::BuiltinOnnx.as_str().to_owned(),
        model: Some(spec.id.to_owned()),
        dimensions: Some(spec.dimensions),
        base_url: None,
        api_key_env: None,
        device: None,
    })
    .expect("select the built-in embedding model");
    println!(
        "embedding: builtin_onnx / {} / {} dimensions",
        spec.id, spec.dimensions
    );
    true
}

/// Print why a run cannot proceed and either panic (required) or return `false`.
fn skip_run(reason: &str, required: bool) -> bool {
    if required {
        panic!(
            "builtin_onnx was required (INFOWORLD_RETRIEVAL_REQUIRE_MODEL=1) but skipped: {reason}"
        );
    }
    println!("skipped: {reason}");
    println!("skipped: 未写入报告；设置 INFOWORLD_RETRIEVAL_REQUIRE_MODEL=1 可把跳过变成失败。");
    false
}

/// Recursively copy one model directory (no extra dependency).
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The deterministic distractor spec (fixed seed, default text bounds).
fn distractor_spec(items: usize) -> CorpusSpec {
    CorpusSpec {
        items,
        seed: DISTRACTOR_SEED,
        ..CorpusSpec::default()
    }
}

/// The capture input of one fixture item.
fn capture_input(item: &FixtureItem) -> CaptureTextInput {
    let cloud_policy = match item.cloud_policy.as_deref() {
        Some("local_only") => Some(CloudPolicy::LocalOnly),
        Some("cloud_allowed") => Some(CloudPolicy::CloudAllowed),
        None => None,
        Some(other) => panic!("{} has an unknown cloud_policy {other}", item.id),
    };
    CaptureTextInput {
        text: item.text.clone(),
        title: Some(item.title.clone()),
        item_type: None,
        security_level: None,
        cloud_policy,
        source_app: None,
        metadata: None,
    }
}

/// The metadata patch that rewrites one item's category / tags to the fixture's
/// expected values (`None` when the item has no expectations, e.g. the probe).
fn expected_metadata_patch(dataset: &Dataset, item: &FixtureItem) -> Option<Map<String, Value>> {
    let category = dataset.expected_category(item);
    let tags = dataset.expected_tags(item);
    if category.is_none() && tags.is_empty() {
        return None;
    }
    let mut patch = Map::new();
    if let Some(category) = category {
        patch.insert("category".to_owned(), Value::String(category));
    }
    if !tags.is_empty() {
        patch.insert(
            "tags".to_owned(),
            Value::Array(tags.into_iter().map(Value::String).collect()),
        );
    }
    Some(patch)
}

/// The entity entries of every expected category and tag.
fn entity_entries(dataset: &Dataset) -> Vec<EntityEntry> {
    let mut entries: Vec<EntityEntry> = dataset
        .expected_categories()
        .into_iter()
        .map(|category| EntityEntry {
            kind: EntityKind::Category,
            key: category.clone(),
            text: category,
        })
        .collect();
    entries.extend(
        dataset
            .expected_tag_labels()
            .into_iter()
            .map(|tag| EntityEntry {
                kind: EntityKind::Tag,
                key: tag.clone(),
                text: tag,
            }),
    );
    entries
}

/// Every durable job, paging at the facade's documented maximum.
fn collect_jobs(core: &IwCore) -> Vec<Value> {
    let mut jobs: Vec<Value> = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = core
            .list_jobs(None, None, JOB_PAGE_LIMIT, offset)
            .expect("list the durable jobs");
        let batch = page["jobs"].as_array().cloned().unwrap_or_default();
        let len = batch.len();
        jobs.extend(batch);
        if len < JOB_PAGE_LIMIT as usize {
            break;
        }
        offset += u32::try_from(len).unwrap_or(0);
        assert!(offset < 1_000_000, "the job listing must terminate");
    }
    jobs
}

/// Assert the five pipeline stages produced no work.
///
/// A disabled pipeline still *dequeues* its `process_pipeline` job (the worker
/// contract): the run is recorded as `no_work` with every stage `skipped`
/// (`pipeline_disabled`). What must never happen is a stage that executed, so
/// the stage rows and the absence of their side effects are both checked.
fn assert_pipeline_did_not_run(
    core: &IwCore,
    pipeline_ids: &[String],
    fixture_of_item: &BTreeMap<String, String>,
) {
    assert!(
        !pipeline_ids.is_empty(),
        "every captured item enqueues a pipeline job"
    );
    for job_id in pipeline_ids.iter().take(PIPELINE_SAMPLES) {
        let details = core
            .desktop_job_details(job_id)
            .unwrap_or_else(|error| panic!("job details for {job_id} failed: {error}"));
        let pipeline = details
            .pipeline
            .unwrap_or_else(|| panic!("pipeline job {job_id} has a pipeline projection"));
        assert_eq!(
            pipeline.outcome.as_deref(),
            Some("no_work"),
            "a disabled pipeline must finish as no_work, job {job_id}"
        );
        for stage in &pipeline.stages {
            assert_eq!(
                stage.status, "skipped",
                "stage {} of job {job_id} must not run",
                stage.stage_id
            );
            assert_eq!(
                stage.result.get("reason").and_then(Value::as_str),
                Some("pipeline_disabled"),
                "stage {} of job {job_id} must be skipped as pipeline_disabled",
                stage.stage_id
            );
        }
    }
    // `relation_build` and `semantic_index` would leave rows behind; their
    // absence on a sample of fixture items is the observable side effect check.
    for fixture_id in ["work-01", "study-01", "life-01"] {
        let Some(item_id) = fixture_of_item.get(fixture_id) else {
            continue;
        };
        let relations = core
            .relations_for_item(item_id)
            .unwrap_or_else(|error| panic!("relations for {fixture_id} failed: {error}"));
        assert!(
            relations.is_empty(),
            "relation_build must not run: {fixture_id} has {} relations",
            relations.len()
        );
    }
    assert!(
        core.list_narratives(10, 0)
            .expect("list the narratives")
            .is_empty(),
        "narrative_update must not run"
    );
}

// ---------------------------------------------------------------------------
// Retrieval scoring
// ---------------------------------------------------------------------------

/// One entity hit of the semantic entity channel.
#[derive(Debug, Clone)]
struct EntityHit {
    /// `category` or `tag`.
    kind: String,
    /// The label itself.
    label: String,
    /// Cosine similarity of query and entity vector.
    score: f64,
}

/// One question's retrieval score.
#[derive(Debug, Clone)]
struct QuestionRow {
    id: String,
    answerable: bool,
    expected: Vec<String>,
    baseline_hits: Vec<String>,
    expanded_hits: Vec<String>,
    /// Labels whose entity score reached the expansion threshold, best first.
    labels: Vec<String>,
    /// Every top-5 entity label with its score (calibration material).
    label_scores: Vec<EntityHit>,
    baseline_matched: usize,
    expanded_matched: usize,
    entity_hit: bool,
    /// Hits returned by the baseline search (information item for unanswerable
    /// questions; identical to `baseline_hits.len()` for answerable ones).
    returned_hits: usize,
    elapsed_ms: u64,
}

impl QuestionRow {
    /// Recall of the baseline hits (`0.0` when nothing is expected).
    fn baseline_recall(&self) -> f64 {
        ratio(self.baseline_matched, self.expected.len())
    }

    /// Recall of the entity-expanded hits (`0.0` when nothing is expected).
    fn expanded_recall(&self) -> f64 {
        ratio(self.expanded_matched, self.expected.len())
    }
}

/// Score every question: baseline retrieval and label-driven expansion.
///
/// Read-only: it calls the public facades an agent would and never writes a
/// score back into the database.
fn score_questions(
    dataset: &Dataset,
    core: &IwCore,
    fixture_of_item: &BTreeMap<String, String>,
    min_score: f64,
) -> Vec<QuestionRow> {
    dataset
        .questions
        .iter()
        .map(|question| {
            let started = Instant::now();
            let baseline_hits = hybrid_hits(
                core,
                &question.question,
                &SearchFilters::none(),
                fixture_of_item,
            );
            let mut row = QuestionRow {
                id: question.id.clone(),
                answerable: question.answerable,
                expected: question.expected_item_ids.clone(),
                returned_hits: baseline_hits.len(),
                baseline_hits,
                expanded_hits: Vec::new(),
                labels: Vec::new(),
                label_scores: Vec::new(),
                baseline_matched: 0,
                expanded_matched: 0,
                entity_hit: false,
                elapsed_ms: 0,
            };
            if question.answerable {
                let hits = entity_hits(core, &question.question);
                // Only a label the entity vector scores at or above the cutoff
                // is strong enough to filter the retrieval; strongest first.
                let mut label_scores: Vec<EntityHit> = hits
                    .iter()
                    .filter(|hit| hit.score >= min_score)
                    .cloned()
                    .collect();
                label_scores.sort_by(|left, right| right.score.total_cmp(&left.score));
                let mut filtered: Vec<Vec<String>> = Vec::with_capacity(label_scores.len());
                for hit in &label_scores {
                    let Some(filter) = expansion_filter(&hit.kind, &hit.label) else {
                        continue;
                    };
                    filtered.push(hybrid_hits(
                        core,
                        &question.question,
                        &filter,
                        fixture_of_item,
                    ));
                }
                row.expanded_hits = merged_hits(&filtered, &row.baseline_hits);
                row.labels = label_scores.iter().map(|hit| hit.label.clone()).collect();
                let wanted = dataset.expected_entity_labels(&question.expected_item_ids);
                row.entity_hit = hits
                    .iter()
                    .any(|hit| wanted.contains(&normalize_label(&hit.label)));
                row.label_scores = hits;
                row.baseline_matched = question
                    .expected_item_ids
                    .iter()
                    .filter(|item| row.baseline_hits.contains(item))
                    .count();
                row.expanded_matched = question
                    .expected_item_ids
                    .iter()
                    .filter(|item| row.expanded_hits.contains(item))
                    .count();
            }
            row.elapsed_ms = elapsed_ms(started);
            row
        })
        .collect()
}

/// The deduplicated hit labels of one hybrid search, mapped onto fixture ids.
fn hybrid_hits(
    core: &IwCore,
    query: &str,
    filters: &SearchFilters,
    fixture_of_item: &BTreeMap<String, String>,
) -> Vec<String> {
    let payload = core
        .search_hybrid(query, RETRIEVAL_LIMIT, SearchMode::Hybrid, filters)
        .unwrap_or_else(|error| panic!("hybrid search for {query:?} failed: {error}"));
    let mut hits: Vec<String> = Vec::new();
    for hit in payload["hits"].as_array().cloned().unwrap_or_default() {
        let Some(item_id) = hit["item_id"].as_str() else {
            continue;
        };
        if hits.len() >= RETRIEVAL_LIMIT as usize {
            break;
        }
        let label = fixture_label(fixture_of_item, item_id);
        if hits.contains(&label) {
            continue;
        }
        hits.push(label);
    }
    hits
}

/// The top entity hits of the semantic entity channel, in rank order.
///
/// The best [`ENTITY_LIMIT`] categories plus the best [`ENTITY_LIMIT`] tags of
/// the query, de-duplicated by label (a label claimed by both kinds keeps the
/// higher-scoring hit). These are the "entity hits" the question is scored
/// against; the expansion cutoff is applied to this list by [`score_questions`].
fn entity_hits(core: &IwCore, query: &str) -> Vec<EntityHit> {
    let mut hits: Vec<EntityHit> = Vec::new();
    for kind in EXPANSION_KINDS {
        let payload = core
            .semantic_entity_search(query, kind, ENTITY_LIMIT)
            .unwrap_or_else(|error| panic!("entity search for {query:?} failed: {error}"));
        for hit in payload["hits"].as_array().cloned().unwrap_or_default() {
            let Some(label) = hit["key"].as_str() else {
                continue;
            };
            let score = hit["score"].as_f64().unwrap_or(0.0);
            if let Some(existing) = hits.iter_mut().find(|existing| existing.label == label) {
                if score > existing.score {
                    existing.kind = kind.to_owned();
                    existing.score = score;
                }
                continue;
            }
            hits.push(EntityHit {
                kind: kind.to_owned(),
                label: label.to_owned(),
                score,
            });
        }
    }
    hits
}

/// The search filter of one expansion label, or `None` when it cannot be built.
///
/// The label comes from the entity vector index, which stores the already
/// validated category / tag of an indexed label, so a rejected label is stale
/// data rather than user input and simply does not expand.
fn expansion_filter(kind: &str, label: &str) -> Option<SearchFilters> {
    let tags = [label.to_owned()];
    let builder = match kind {
        "category" => SearchFilters::builder().category(Some(label)),
        _ => SearchFilters::builder().tags(&tags),
    };
    builder.ok()?.build().ok()
}

/// Merge the filtered hit lists into one ranking of at most [`RETRIEVAL_LIMIT`].
///
/// The filtered lists are interleaved by rank (first of every list, then second
/// of every list, ...) and de-duplicated, so a strong label can displace a weak
/// unfiltered hit — an agent searches *with* the label, it does not append to an
/// unfiltered ranking. The baseline then fills the remaining slots, so a
/// question whose labels add nothing keeps the baseline ranking.
fn merged_hits(filtered: &[Vec<String>], baseline: &[String]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    let mut rank = 0usize;
    while merged.len() < RETRIEVAL_LIMIT as usize {
        let mut progressed = false;
        for list in filtered {
            let Some(item) = list.get(rank) else {
                continue;
            };
            progressed = true;
            if !merged.contains(item) {
                merged.push(item.clone());
            }
            if merged.len() >= RETRIEVAL_LIMIT as usize {
                break;
            }
        }
        if !progressed {
            break;
        }
        rank += 1;
    }
    for item in baseline {
        if merged.len() >= RETRIEVAL_LIMIT as usize {
            break;
        }
        if !merged.contains(item) {
            merged.push(item.clone());
        }
    }
    merged
}

/// Map a runtime item id back onto its fixture id, keeping unknown ids as-is.
fn fixture_label(fixture_of_item: &BTreeMap<String, String>, item_id: &str) -> String {
    fixture_of_item
        .get(item_id)
        .cloned()
        .unwrap_or_else(|| item_id.to_owned())
}

/// Normalise a label for comparison: collapse whitespace, trim, lowercase.
///
/// Mirrors `tests/common/quality_metrics::normalize_label`; this file cannot
/// share that module (it is a private module of another test binary, and most of
/// its API would be dead code here).
fn normalize_label(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut pending_space = false;
    for character in raw.chars() {
        if character.is_whitespace() {
            pending_space = !normalized.is_empty();
        } else {
            if pending_space {
                normalized.push(' ');
                pending_space = false;
            }
            for lowered in character.to_lowercase() {
                normalized.push(lowered);
            }
        }
    }
    normalized
}

// ---------------------------------------------------------------------------
// Self-check
// ---------------------------------------------------------------------------

/// The pure half of the expansion: merge rule and label filter shapes.
fn assert_expansion_helpers() {
    let baseline: Vec<String> = (0..12).map(|index| format!("b{index:02}")).collect();
    // Without a label above the cutoff the baseline fills every slot.
    assert_eq!(
        merged_hits(&[], &baseline),
        baseline[..RETRIEVAL_LIMIT as usize].to_vec()
    );

    // Two filtered lists interleave by rank, de-duplicate and stop at ten.
    let left: Vec<String> = ["l1", "shared", "l3", "l4", "l5"]
        .iter()
        .map(|value| (*value).to_owned())
        .collect();
    let right: Vec<String> = ["r1", "shared", "r3"]
        .iter()
        .map(|value| (*value).to_owned())
        .collect();
    let merged = merged_hits(&[left, right], &["b1".to_owned()]);
    let expected: Vec<String> = ["l1", "r1", "shared", "l3", "r3", "l4", "l5", "b1"]
        .iter()
        .map(|value| (*value).to_owned())
        .collect();
    assert_eq!(merged, expected, "rank interleave, de-dupe, then fill");
    assert!(merged.len() <= RETRIEVAL_LIMIT as usize);

    // A short filtered list is padded from the baseline without duplicates.
    let padded = merged_hits(&[vec!["b1".to_owned()]], &baseline);
    assert_eq!(padded.len(), RETRIEVAL_LIMIT as usize);
    assert_eq!(padded[0], "b1");
    assert_eq!(
        padded.iter().filter(|item| *item == "b1").count(),
        1,
        "the baseline fill must not duplicate a filtered hit"
    );

    // The label filter shape matches the entity kind.
    let category = expansion_filter("category", "项目规划").expect("a category filter");
    assert_eq!(category.category(), Some("项目规划"));
    assert!(category.tags().is_empty());
    let tag = expansion_filter("tag", "预算").expect("a tag filter");
    assert_eq!(tag.category(), None);
    assert_eq!(tag.tags(), ["预算".to_owned()]);
}

/// Structural and behavioural checks over one small run.
#[test]
fn retrieval_eval_self_check() {
    // The expansion helpers are pure; check the merge rule and the filter shape
    // without a database, so this is covered even when no entity clears the
    // cutoff (which is the normal case for the local hashing embedder).
    assert_expansion_helpers();

    let dataset = Dataset::load();
    let config = self_check_config();
    let built = build_corpus(&dataset, &config).expect("the local hashing self-check never skips");

    // The corpus is what the report claims it is.
    assert_eq!(built.stats.fixture_items, dataset.items.len());
    assert_eq!(built.stats.distractor_items, config.distractors);
    assert_eq!(
        built.stats.total_items as usize,
        dataset.items.len() + config.distractors,
        "the distractors must be captured"
    );
    assert!(built.stats.chunks > 0);
    assert_eq!(
        built.stats.entity_rows,
        dataset.expected_categories().len() + dataset.expected_tag_labels().len()
    );
    assert_eq!(built.stats.pipeline_jobs, built.stats.embed_jobs);
    assert_eq!(
        built.stats.job_total,
        built.stats.pipeline_jobs + built.stats.embed_jobs
    );

    let rows = score_questions(
        &dataset,
        &built.core,
        &built.fixture_of_item,
        config.min_score,
    );
    assert_question_invariants(&rows, config.min_score);

    let report = build_report(&dataset, &built, &rows, &config);
    assert_report_shape(&dataset, &report, &config);

    let markdown = render_markdown(&report);
    assert!(markdown.contains("# 信息流检索评测报告"));
    assert!(markdown.contains("| 指标 |"));
    assert!(markdown.contains("retrieval_recall_at_10"));
    assert!(markdown.contains("expansion_gain"));
    assert!(markdown.contains("## 每题一行"));
    assert!(markdown.contains("q01"));

    println!(
        "self-check: items={} (fixtures {} + distractors {}) chunks={} entity_rows={} \
         jobs={} elapsed={}ms",
        built.stats.total_items,
        built.stats.fixture_items,
        built.stats.distractor_items,
        built.stats.chunks,
        built.stats.entity_rows,
        built.stats.job_total,
        built.stats.elapsed_ms
    );
}

/// Per-question invariants: shape, ranges and the empty-expansion identity.
fn assert_question_invariants(rows: &[QuestionRow], min_score: f64) {
    assert_eq!(rows.len(), 36, "the questions section has 36 rows");
    assert_eq!(
        rows.iter().filter(|row| row.answerable).count(),
        30,
        "thirty answerable questions"
    );
    for row in rows {
        assert!(
            row.baseline_hits.len() <= RETRIEVAL_LIMIT as usize,
            "{}: baseline is capped at {RETRIEVAL_LIMIT}",
            row.id
        );
        assert!(
            row.expanded_hits.len() <= RETRIEVAL_LIMIT as usize,
            "{}: expanded is capped at {RETRIEVAL_LIMIT}",
            row.id
        );
        assert!(
            (0.0..=1.0).contains(&row.baseline_recall()),
            "{}: baseline recall is a ratio",
            row.id
        );
        assert!(
            (0.0..=1.0).contains(&row.expanded_recall()),
            "{}: expanded recall is a ratio",
            row.id
        );
        for label in &row.labels {
            let hit = row
                .label_scores
                .iter()
                .find(|hit| &hit.label == label)
                .unwrap_or_else(|| panic!("{}: label {label} has no entity score", row.id));
            assert!(
                hit.score >= min_score,
                "{}: label {label} scores {} below the {min_score} cutoff",
                row.id,
                hit.score
            );
        }
        if row.answerable {
            assert!(!row.expected.is_empty(), "{}: expects an item", row.id);
            assert_eq!(row.returned_hits, row.baseline_hits.len());
            if row.labels.is_empty() {
                // No label reached the cutoff: expansion is the identity, so this
                // is a real check of the fill-from-baseline rule, not a no-op.
                assert_eq!(
                    row.expanded_hits, row.baseline_hits,
                    "{}: without a label above the cutoff expanded must equal baseline",
                    row.id
                );
            }
        } else {
            assert!(row.expected.is_empty(), "{}: has no expectations", row.id);
            assert!(
                row.expanded_hits.is_empty(),
                "{}: an unanswerable question never expands",
                row.id
            );
            assert_eq!(row.expanded_recall(), 0.0, "{}: no expected item", row.id);
        }
    }
}

/// Report shape and aggregate invariants.
fn assert_report_shape(dataset: &Dataset, report: &Value, config: &Config) {
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["corpus"]["fixture_items"], dataset.items.len());
    assert_eq!(report["corpus"]["distractor_items"], config.distractors);
    assert_eq!(
        report["corpus"]["entity_vectors"],
        dataset.expected_categories().len() + dataset.expected_tag_labels().len()
    );
    assert!(
        report["corpus"]["chunks"].as_u64().unwrap_or(0) > 0,
        "the corpus reports its chunk count"
    );
    assert_eq!(
        report["embedding"]["provider"].as_str(),
        Some(EmbeddingChoice::LocalHashing.as_str()),
        "the self-check pins the local hashing embedder"
    );
    assert!(report["embedding"]["model"].as_str().is_some());
    assert_eq!(
        report["embedding"]["dimensions"].as_u64(),
        Some(u64::from(inflow_domain::limits::LOCAL_HASHING_DIMENSIONS)),
        "local hashing writes 384-wide vectors"
    );
    assert_eq!(
        report["thresholds"]["min_score"].as_f64(),
        Some(config.min_score)
    );
    assert_eq!(report["questions"].as_array().map(Vec::len), Some(36));
    let aggregate = &report["aggregate"];
    for name in [
        "retrieval_recall_at_10",
        "expanded_recall_at_10",
        "entity_hit_rate",
    ] {
        let value = aggregate[name]
            .as_f64()
            .unwrap_or_else(|| panic!("the aggregate must carry {name}"));
        assert!(
            (0.0..=1.0).contains(&value),
            "{name} must be a ratio, got {value}"
        );
    }
    let gain = aggregate["expansion_gain"]
        .as_f64()
        .expect("the aggregate carries expansion_gain");
    assert!(
        (-1.0..=1.0).contains(&gain),
        "expansion_gain is a recall difference, got {gain}"
    );
    assert!(
        aggregate["questions_below_baseline"].as_u64().is_some(),
        "the aggregate counts questions whose expansion lost recall"
    );
    assert!(
        aggregate["average_elapsed_ms"].as_f64().unwrap_or(0.0) >= 0.0,
        "the aggregate carries per-question timing"
    );
    assert!(
        report["skipped"].is_null(),
        "nothing is skipped in a full run"
    );
    assert!(
        report["notes"]
            .as_array()
            .is_some_and(|notes| !notes.is_empty()),
        "the report explains its thresholds and limits"
    );
}

// ---------------------------------------------------------------------------
// The opt-in runner
// ---------------------------------------------------------------------------

/// Opt-in runner: builds the corpus, scores every question, writes the reports.
#[test]
#[ignore = "opt-in retrieval eval runner: set INFOWORLD_RETRIEVAL_EVAL=1"]
fn run_retrieval_eval() {
    if std::env::var("INFOWORLD_RETRIEVAL_EVAL").as_deref() != Ok("1") {
        print_usage();
        return;
    }
    let config = env_config().unwrap_or_else(|message| panic!("invalid configuration: {message}"));
    let dataset = Dataset::load();
    let Some(built) = build_corpus(&dataset, &config) else {
        return;
    };
    let rows = score_questions(
        &dataset,
        &built.core,
        &built.fixture_of_item,
        config.min_score,
    );
    let report = build_report(&dataset, &built, &rows, &config);
    let (json_path, markdown_path) =
        write_outputs(&config.out_dir, &report).expect("write the retrieval-eval reports");

    println!(
        "corpus: {} items ({} fixtures + {} distractors), {} chunks, {} entity vectors",
        built.stats.total_items,
        built.stats.fixture_items,
        built.stats.distractor_items,
        built.stats.chunks,
        built.stats.entity_rows
    );
    println!(
        "embedding: {} / {} / {} dimensions",
        built.embedding["provider"].as_str().unwrap_or("-"),
        built.embedding["model"].as_str().unwrap_or("-"),
        built.embedding["dimensions"],
    );
    let aggregate = &report["aggregate"];
    println!(
        "retrieval_recall_at_10: {} ({}/{})",
        aggregate["retrieval_recall_at_10"],
        aggregate["baseline_matched"],
        aggregate["expected_total"]
    );
    println!(
        "expanded_recall_at_10: {} ({}/{})",
        aggregate["expanded_recall_at_10"],
        aggregate["expanded_matched"],
        aggregate["expected_total"]
    );
    println!("expansion_gain: {}", aggregate["expansion_gain"]);
    println!("entity_hit_rate: {}", aggregate["entity_hit_rate"]);
    println!(
        "questions_below_baseline: {}",
        aggregate["questions_below_baseline"]
    );
    println!("average_elapsed_ms: {}", aggregate["average_elapsed_ms"]);
    println!("report: {}", json_path.display());
    println!("summary: {}", markdown_path.display());
}

/// Print the runner usage without failing (the acceptance contract is exit 0).
fn print_usage() {
    println!("信息流检索评测运行器（M1 T1.4）未启用：未设置 INFOWORLD_RETRIEVAL_EVAL=1。");
    println!();
    println!("用法：");
    println!("  $env:INFOWORLD_RETRIEVAL_EVAL = \"1\"");
    println!("  cargo test -p inflow-core --test retrieval_eval -- --ignored --nocapture");
    println!();
    println!("环境变量：");
    println!("  INFOWORLD_RETRIEVAL_EVAL=1                 必需；不设置时只打印本说明并以成功退出");
    println!(
        "  INFOWORLD_RETRIEVAL_DISTRACTORS=<n>        干扰项条数，默认 {RUNNER_DISTRACTORS}（固定 seed）"
    );
    println!("  INFOWORLD_RETRIEVAL_EMBEDDING=<name>       local_hashing（默认）或 builtin_onnx");
    println!(
        "  INFOWORLD_RETRIEVAL_MODELS_DIR=<dir>       builtin_onnx 的模型根目录（其下应有 <model_id>/）"
    );
    println!("  INFOWORLD_RETRIEVAL_REQUIRE_MODEL=1        模型缺失时失败而不是以 skipped 退出");
    println!(
        "  INFOWORLD_RETRIEVAL_MIN_SCORE=<f>          实体扩展阈值 0..=1，默认 {DEFAULT_MIN_SCORE}"
    );
    println!("  INFOWORLD_RETRIEVAL_OUT=<dir>              报告目录，默认 {REPORT_DIR}");
    println!();
    println!("产物：<dir>/report.json 与 <dir>/report.md。");
}

/// Write `report.json` and `report.md`, returning their paths.
fn write_outputs(out_dir: &Path, report: &Value) -> std::io::Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(out_dir)?;
    let json_path = out_dir.join("report.json");
    let markdown_path = out_dir.join("report.md");
    let encoded = serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".to_owned());
    std::fs::write(&json_path, encoded)?;
    std::fs::write(&markdown_path, render_markdown(report))?;
    Ok((json_path, markdown_path))
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// Build the machine-readable report (the markdown report is derived from it).
fn build_report(
    dataset: &Dataset,
    built: &BuiltCorpus,
    rows: &[QuestionRow],
    config: &Config,
) -> Value {
    let aggregate = aggregate_value(rows);
    let questions: Vec<Value> = rows.iter().map(question_value).collect();
    let notes = report_notes(config, &built.stats);

    json!({
        "schema_version": 1,
        "generated_at": Utc::now().to_rfc3339(),
        "corpus": {
            "fixture_items": built.stats.fixture_items,
            "distractor_items": built.stats.distractor_items,
            "total_items": built.stats.total_items,
            "chunks": built.stats.chunks,
            "expected_categories": built.stats.expected_categories,
            "expected_tags": built.stats.expected_tags,
            "entity_vectors": built.stats.entity_rows,
            "questions": dataset.questions.len(),
            "corpus_build_ms": built.stats.elapsed_ms,
            "jobs": {
                "total": built.stats.job_total,
                "embed_document": built.stats.embed_jobs,
                "process_pipeline": built.stats.pipeline_jobs,
            },
        },
        "embedding": built.embedding,
        "thresholds": {
            "min_score": config.min_score,
            "retrieval_limit": RETRIEVAL_LIMIT,
            "entity_limit": ENTITY_LIMIT,
            "distractor_seed": DISTRACTOR_SEED,
        },
        "questions": questions,
        "aggregate": aggregate,
        "skipped": Value::Null,
        "notes": notes,
    })
}

/// The aggregate block over the thirty answerable questions.
fn aggregate_value(rows: &[QuestionRow]) -> Value {
    let answerable: Vec<&QuestionRow> = rows.iter().filter(|row| row.answerable).collect();
    let expected_total: usize = answerable.iter().map(|row| row.expected.len()).sum();
    let baseline_matched: usize = answerable.iter().map(|row| row.baseline_matched).sum();
    let expanded_matched: usize = answerable.iter().map(|row| row.expanded_matched).sum();
    let entity_hits = answerable.iter().filter(|row| row.entity_hit).count();
    let below = answerable
        .iter()
        .filter(|row| row.expanded_matched < row.baseline_matched)
        .count();
    let elapsed_total: u64 = answerable.iter().map(|row| row.elapsed_ms).sum();
    let baseline_recall = ratio(baseline_matched, expected_total);
    let expanded_recall = ratio(expanded_matched, expected_total);
    json!({
        "questions_answerable": answerable.len(),
        "questions_unanswerable": rows.len() - answerable.len(),
        "expected_total": expected_total,
        "baseline_matched": baseline_matched,
        "expanded_matched": expanded_matched,
        "retrieval_recall_at_10": rounded(baseline_recall),
        "expanded_recall_at_10": rounded(expanded_recall),
        "expansion_gain": rounded(expanded_recall - baseline_recall),
        "entity_hit_rate": rounded(ratio(entity_hits, answerable.len())),
        "entity_hit_questions": entity_hits,
        "questions_below_baseline": below,
        "questions_expanded": answerable
            .iter()
            .filter(|row| !row.labels.is_empty())
            .count(),
        "average_elapsed_ms": rounded(ratio_u64(elapsed_total, answerable.len())),
        "total_elapsed_ms": elapsed_total,
        "questions_without_hits": answerable
            .iter()
            .filter(|row| row.baseline_hits.is_empty())
            .count(),
        "unanswerable_with_hits": rows
            .iter()
            .filter(|row| !row.answerable && row.returned_hits > 0)
            .count(),
    })
}

/// Serialise one scored question.
fn question_value(row: &QuestionRow) -> Value {
    json!({
        "id": row.id,
        "answerable": row.answerable,
        "expected": row.expected,
        "baseline_hits": row.baseline_hits,
        "expanded_hits": row.expanded_hits,
        "labels": row.labels,
        "label_scores": row
            .label_scores
            .iter()
            .map(|hit| json!({
                "kind": hit.kind,
                "label": hit.label,
                "score": rounded(hit.score),
            }))
            .collect::<Vec<Value>>(),
        "baseline_recall": rounded(row.baseline_recall()),
        "expanded_recall": rounded(row.expanded_recall()),
        "entity_hit": row.entity_hit,
        "returned_hits": row.returned_hits,
        "elapsed_ms": row.elapsed_ms,
    })
}

/// The notes block: thresholds, which parts are comparable and what is limited.
fn report_notes(config: &Config, stats: &CorpusStats) -> Vec<String> {
    let mut notes = vec![
        format!(
            "评分只覆盖检索：{} 条可答题按 baseline@10 与实体扩展后的 expanded@10 计算 recall；\
             6 道不可答题只记录是否返回命中，属信息项。",
            stats.fixture_items
        ),
        "baseline 是 `search_hybrid(question, 10, Hybrid, 无过滤)` 的去重保序命中；expanded 先用 \
         `semantic_entity_search` 取分类与标签各 5 条实体命中，只有 score ≥ 阈值的 label 才做一次带 \
         category / tags 过滤的检索，各过滤结果按 rank 交错合并、去重、截断到 10，剩余槽位用 baseline 补齐。\
         因此弱 label 不会凭空加分，强 label 可以挤掉弱的无过滤命中（questions_below_baseline 就是这种情况的计数）。"
            .to_owned(),
        format!(
            "扩展阈值 min_score = {}；查询上限 10；实体候选 每个 kind 5 条。",
            config.min_score
        ),
        format!(
            "干扰项由 inflow_testkit::corpus::generate 以固定 seed {} 生成（{} 条，保留生成器给的主题 / 标签），\
             只作为检索噪声、不参与评分；夹具期望分类 / 标签通过 `IwCore::update_item` 写回，实体向量用第二个 \
             `Db::open` 句柄与 core 相同的 embedding 身份写入。",
            DISTRACTOR_SEED, stats.distractor_items
        ),
        format!(
            "四条模型驱动工序通过流水线设置门面全局关闭（enabled = false）：{} 条管线作业都以 no_work + \
             pipeline_disabled 收尾，不会被计入失败；整轮只跑 parse / embed。",
            stats.pipeline_jobs
        ),
        "评分只读：除生产自身的检索行为事件外不写库；每条查询单独计时，平均耗时只统计 30 道可答题。"
            .to_owned(),
        "每个运行使用独立临时 data 目录，不写入真实用户数据目录。".to_owned(),
    ];
    match config.embedding {
        EmbeddingChoice::LocalHashing => {
            notes.push(
                "本次用 local_hashing：实体余弦通常在 0.5 以下，扩展很可能整体不触发（labels 为空时 \
                 expanded == baseline，是设计内的空操作），不能代表真实 embedding 下的扩展收益。"
                    .to_owned(),
            );
            notes.push(
                "builtin_onnx 未验证：需要 INFOWORLD_RETRIEVAL_MODELS_DIR 指向已安装的模型目录；\
                 真实模型下应重跑并校准 min_score 与 entity_hit。"
                    .to_owned(),
            );
        }
        EmbeddingChoice::BuiltinOnnx => {
            notes.push(
                "本次用 builtin_onnx：实体余弦来自真实语义模型，扩展与 entity_hit 都可作为 \
                 M1「recall 提升」的证据；不同模型 / 阈值之间不能直接比较。"
                    .to_owned(),
            );
        }
    }
    notes
}

/// Render the human-readable report from the JSON report.
fn render_markdown(report: &Value) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "# 信息流检索评测报告");
    let _ = writeln!(output);
    let _ = writeln!(
        output,
        "- 生成时间：{}",
        report["generated_at"].as_str().unwrap_or("-")
    );
    let _ = writeln!(
        output,
        "- embedding：{} / {} / {} 维",
        report["embedding"]["provider"].as_str().unwrap_or("-"),
        report["embedding"]["model"].as_str().unwrap_or("-"),
        report["embedding"]["dimensions"]
    );
    let _ = writeln!(
        output,
        "- 语料：夹具 {} 条 + 干扰 {} 条（共 {} 条、{} 分块）；实体向量 {} 行（分类 {} / 标签 {}）",
        report["corpus"]["fixture_items"],
        report["corpus"]["distractor_items"],
        report["corpus"]["total_items"],
        report["corpus"]["chunks"],
        report["corpus"]["entity_vectors"],
        report["corpus"]["expected_categories"],
        report["corpus"]["expected_tags"]
    );
    let _ = writeln!(
        output,
        "- 检索上限 {}；实体候选 每个 kind {} 条；扩展阈值 {}",
        report["thresholds"]["retrieval_limit"],
        report["thresholds"]["entity_limit"],
        report["thresholds"]["min_score"]
    );
    let _ = writeln!(
        output,
        "- 作业：共 {}（embed {} / pipeline {}，全部 succeeded）",
        report["corpus"]["jobs"]["total"],
        report["corpus"]["jobs"]["embed_document"],
        report["corpus"]["jobs"]["process_pipeline"]
    );
    let _ = writeln!(output);

    let _ = writeln!(output, "## 指标");
    let _ = writeln!(output);
    let _ = writeln!(output, "| 指标 | 值 | 分子 / 分母 |");
    let _ = writeln!(output, "| --- | --- | --- |");
    let aggregate = &report["aggregate"];
    let _ = writeln!(
        output,
        "| `retrieval_recall_at_10` | {} | {} / {} |",
        aggregate["retrieval_recall_at_10"],
        aggregate["baseline_matched"],
        aggregate["expected_total"]
    );
    let _ = writeln!(
        output,
        "| `expanded_recall_at_10` | {} | {} / {} |",
        aggregate["expanded_recall_at_10"],
        aggregate["expanded_matched"],
        aggregate["expected_total"]
    );
    let _ = writeln!(
        output,
        "| `expansion_gain` | {} | - |",
        aggregate["expansion_gain"]
    );
    let _ = writeln!(
        output,
        "| `entity_hit_rate` | {} | {} / {} |",
        aggregate["entity_hit_rate"],
        aggregate["entity_hit_questions"],
        aggregate["questions_answerable"]
    );
    let _ = writeln!(
        output,
        "| `questions_expanded` | {} | 至少有一个 label 过阈值的题数 |",
        aggregate["questions_expanded"]
    );
    let _ = writeln!(
        output,
        "| `questions_below_baseline` | {} | 扩展后命中反而少于基线的题数 |",
        aggregate["questions_below_baseline"]
    );
    let _ = writeln!(
        output,
        "| `average_elapsed_ms` | {} | 总 {} ms / {} 题 |",
        aggregate["average_elapsed_ms"],
        aggregate["total_elapsed_ms"],
        aggregate["questions_answerable"]
    );
    let _ = writeln!(
        output,
        "| `questions_without_hits` | {} | baseline 一条都没返回的可答题 |",
        aggregate["questions_without_hits"]
    );
    let _ = writeln!(
        output,
        "| `unanswerable_with_hits` | {} | 6 道不可答题中仍返回命中的题数（信息项） |",
        aggregate["unanswerable_with_hits"]
    );
    let _ = writeln!(output);

    let _ = writeln!(output, "## 每题一行");
    let _ = writeln!(output);
    let _ = writeln!(
        output,
        "| 题 | 可答 | 期望 | baseline@10 | expanded@10 | 扩展 label | baseline recall | expanded recall | 实体命中 | 耗时 ms |"
    );
    let _ = writeln!(
        output,
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"
    );
    if let Some(questions) = report["questions"].as_array() {
        for question in questions {
            let _ = writeln!(
                output,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                question["id"].as_str().unwrap_or("-"),
                if question["answerable"].as_bool().unwrap_or(false) {
                    "是"
                } else {
                    "否"
                },
                joined_list(&question["expected"]),
                joined_list(&question["baseline_hits"]),
                joined_list(&question["expanded_hits"]),
                joined_list(&question["labels"]),
                question["baseline_recall"],
                question["expanded_recall"],
                if question["entity_hit"].as_bool().unwrap_or(false) {
                    "是"
                } else {
                    "否"
                },
                question["elapsed_ms"]
            );
        }
    }
    let _ = writeln!(output);

    let _ = writeln!(output, "## 说明");
    let _ = writeln!(output);
    if let Some(notes) = report["notes"].as_array() {
        for note in notes {
            let _ = writeln!(output, "- {}", note.as_str().unwrap_or("-"));
        }
    }
    output
}

/// Render one JSON string array for the markdown table.
fn joined_list(value: &Value) -> String {
    let items: Vec<String> = value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join("、")
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Milliseconds since `started`, saturating into `u64`.
fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `numerator / denominator` as a ratio, `0.0` for a zero denominator.
fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

/// `total / count` as a mean, `0.0` for a zero count.
fn ratio_u64(total: u64, count: usize) -> f64 {
    if count == 0 {
        0.0
    } else {
        total as f64 / count as f64
    }
}

/// Round to four decimals so the report is diff-stable.
fn rounded(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}
