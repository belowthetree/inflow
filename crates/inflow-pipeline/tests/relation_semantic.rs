//! Semantic channel of the `relation_build` stage (T4.2).
//!
//! The stage may only *read* item vectors an embedding write already stored, so
//! every fixture here seeds `item_vectors` through
//! [`inflow_storage::item_vectors::upsert_item_vector`] inside a real `Db::write`
//! transaction. The injected embedder is a fake whose `embed` panics: the stage
//! is allowed to read `provider_id` / `model` / `dimensions` / `available`, but
//! calling a model would fail the test.
//!
//! Jobs go through the real queue (`enqueue` + `claim_next`) exactly like the
//! label-only tests in `relation.rs`.

use std::sync::Arc;

use chrono::Utc;
use serde_json::Value;

use inflow_domain::enums::{JobType, SecurityLevel};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item};
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::contracts::{
    ItemRelation, PipelineLogEntry, PipelineSettingValue, PipelineSettings, PipelineStage,
    PipelineStageRun, PipelineStageSetting, StageContext, StageFailure, StageOutcome,
};
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::relation::RelationBuildStage;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_storage::db::Db;
use inflow_storage::index::{ChunkDraft, Chunker};
use inflow_storage::item_vectors::upsert_item_vector;
use inflow_storage::repositories;
use inflow_storage::vectors::Embedder;
use inflow_testkit::TempDataDir;

const PROVIDER_ID: &str = "fake-embedder";
const MODEL: &str = "fake-v1";
const DIMENSIONS: u32 = 3;
/// The storage layer only checks the hash shape; the hash itself is unused here.
const TEXT_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SEMANTIC_SKIPPED_EVENT: &str = "relation_build_semantic_skipped";

// ---------------------------------------------------------------------------
// fake embedder
// ---------------------------------------------------------------------------

/// An embedder that exposes only its identity: embedding is forbidden.
struct FakeEmbedder {
    available: bool,
}

impl Embedder for FakeEmbedder {
    fn provider_id(&self) -> &str {
        PROVIDER_ID
    }

    fn model(&self) -> &str {
        MODEL
    }

    fn dimensions(&self) -> u32 {
        DIMENSIONS
    }

    fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
        panic!("relation_build must never call the embedding provider");
    }
}

impl inflow_rag::EmbeddingProvider for FakeEmbedder {
    fn available(&self) -> bool {
        self.available
    }
}

fn fake_embedder() -> Arc<dyn inflow_rag::EmbeddingProvider> {
    Arc::new(FakeEmbedder { available: true })
}

fn unavailable_embedder() -> Arc<dyn inflow_rag::EmbeddingProvider> {
    Arc::new(FakeEmbedder { available: false })
}

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            db,
            queue,
        }
    }

    fn insert(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::insert_item(transaction, item))
            .expect("insert item");
    }

    fn update(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::update_item(transaction, item))
            .expect("update item");
    }

    fn claim(&self, item_id: ItemId) -> Job {
        self.enqueue(item_id, None);
        self.claim_next()
    }

    fn claim_with_key(&self, item_id: ItemId, key: &str) -> Job {
        self.enqueue(item_id, Some(key));
        self.claim_next()
    }

    fn enqueue(&self, item_id: ItemId, key: Option<&str>) {
        self.queue
            .enqueue(item_id, JobType::ProcessPipeline, 0, 3, key, Utc::now())
            .expect("enqueue process_pipeline");
    }

    fn claim_next(&self) -> Job {
        self.queue
            .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
            .expect("claim a job")
            .expect("a ready job")
    }

    fn store_vector(&self, item_id: ItemId, vector: &[f32]) {
        self.store_vector_as(item_id, PROVIDER_ID, MODEL, DIMENSIONS, vector);
    }

    fn store_vector_as(
        &self,
        item_id: ItemId,
        provider_id: &str,
        model: &str,
        dimensions: u32,
        vector: &[f32],
    ) {
        let id = item_id.to_string();
        self.db
            .write(|transaction| {
                let source_revision = repositories::get_item(transaction, item_id, true)?
                    .map_or(1, |item| item.current_revision());
                upsert_item_vector(
                    transaction,
                    &id,
                    source_revision,
                    TEXT_HASH,
                    provider_id,
                    model,
                    dimensions,
                    vector,
                )
            })
            .expect("store an item vector");
    }

    fn store_vector_with_revision_and_hash(
        &self,
        item_id: ItemId,
        source_revision: u32,
        text_hash: &str,
        vector: &[f32],
    ) {
        let id = item_id.to_string();
        self.db
            .write(|transaction| {
                upsert_item_vector(
                    transaction,
                    &id,
                    source_revision,
                    text_hash,
                    PROVIDER_ID,
                    MODEL,
                    DIMENSIONS,
                    vector,
                )
            })
            .expect("store an item vector with custom revision and hash");
    }

    fn snapshot(&self, job: &Job) -> PipelineRunSnapshot {
        self.db
            .read(|connection| store::load_snapshot(connection, &job.id().to_string()))
            .expect("read pipeline snapshot")
            .expect("pipeline snapshot")
    }

    fn relations(&self, item_id: ItemId) -> Vec<ItemRelation> {
        self.db
            .read(|connection| store::relations_for_item(connection, item_id))
            .expect("read item relations")
    }

    fn relation_count(&self) -> i64 {
        self.db
            .read(|connection| {
                connection
                    .query_row("SELECT COUNT(*) FROM item_relations", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(|error| IwError::storage(format!("count relations: {error}")))
            })
            .expect("count relations")
    }
}

fn item_with(title: &str, category: Option<&str>, tags: &[&str]) -> Item {
    let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
    Item::new(ItemId::new_v7(), title)
        .expect("valid item")
        .with_category(category)
        .expect("valid category")
        .with_tags(&tags)
        .expect("valid tags")
}

// ---------------------------------------------------------------------------
// settings / runners
// ---------------------------------------------------------------------------

fn registry() -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    registry
        .register(RelationBuildStage::new())
        .expect("register relation build");
    registry
}

fn base_settings() -> PipelineSettings {
    let registry = registry();
    default_settings(&registry.definitions())
}

fn stage_setting_mut(settings: &mut PipelineSettings) -> &mut PipelineStageSetting {
    settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == "relation_build")
        .expect("relation_build stage setting")
}

/// Settings that enable the semantic channel with a low `min_score` so the
/// label part alone does not decide the assertions.
fn semantic_settings(
    semantic_weight: f64,
    semantic_min_similarity: f64,
    semantic_candidates: f64,
) -> PipelineSettings {
    let mut settings = base_settings();
    let stage = stage_setting_mut(&mut settings);
    stage
        .options
        .insert("min_score".to_owned(), PipelineSettingValue::Number(0.1));
    stage.options.insert(
        "semantic_weight".to_owned(),
        PipelineSettingValue::Number(semantic_weight),
    );
    stage.options.insert(
        "semantic_min_similarity".to_owned(),
        PipelineSettingValue::Number(semantic_min_similarity),
    );
    stage.options.insert(
        "semantic_candidates".to_owned(),
        PipelineSettingValue::Number(semantic_candidates),
    );
    settings
}

fn run(
    fixture: &Fixture,
    job: &Job,
    settings: PipelineSettings,
    embedder: Option<Arc<dyn inflow_rag::EmbeddingProvider>>,
) -> PipelineOutcome {
    let runner = PipelineRunner::new(Arc::clone(&fixture.db), registry(), settings, None, false)
        .with_embedder(embedder);
    runner.execute(job).expect("relation pipeline completes")
}

/// Execute the stage directly with a claimed job, so an unvalidated option can
/// reach the stage exactly as `invalid_relation_options_fail_closed` does.
fn execute_stage(
    fixture: &Fixture,
    job: &Job,
    settings: &PipelineSettings,
) -> std::result::Result<StageOutcome, StageFailure> {
    let stage = RelationBuildStage::new();
    let setting = settings
        .stages
        .iter()
        .find(|stage| stage.id == "relation_build")
        .expect("relation_build setting");
    let mut context = StageContext::new(
        fixture.db.as_ref(),
        job,
        "test-stage-run",
        job.item_revision().expect("pipeline job revision"),
        setting,
        None,
        false,
    );
    context.embedder = Some(fake_embedder());
    stage.execute(&mut context)
}

// ---------------------------------------------------------------------------
// assertions
// ---------------------------------------------------------------------------

fn relation_stage(snapshot: &PipelineRunSnapshot) -> &PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == "relation_build")
        .expect("relation_build stage run")
}

fn result_u64(stage: &PipelineStageRun, key: &str) -> u64 {
    stage
        .result
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("result field {key} is an unsigned integer"))
}

fn result_relations(stage: &PipelineStageRun) -> Vec<&Value> {
    stage
        .result
        .get("relations")
        .and_then(Value::as_array)
        .expect("relations result array")
        .iter()
        .collect()
}

fn other_ids(stage: &PipelineStageRun) -> Vec<String> {
    let mut ids: Vec<String> = result_relations(stage)
        .into_iter()
        .map(|entry| {
            entry["other_item_id"]
                .as_str()
                .expect("other_item_id string")
                .to_owned()
        })
        .collect();
    ids.sort();
    ids
}

fn relation_for(stage: &PipelineStageRun, other: ItemId) -> &Value {
    let other = other.to_string();
    result_relations(stage)
        .into_iter()
        .find(|entry| entry["other_item_id"].as_str() == Some(other.as_str()))
        .unwrap_or_else(|| panic!("a relation summary for {other}"))
}

fn single_relation(stage: &PipelineStageRun) -> &Value {
    let relations = result_relations(stage);
    assert_eq!(relations.len(), 1, "exactly one relation");
    relations[0]
}

fn score(entry: &Value) -> f64 {
    entry["score"].as_f64().expect("relation score")
}

fn score_part(entry: &Value, part: &str) -> Option<f64> {
    entry["evidence"]["score_parts"][part].as_f64()
}

fn semantic_similarity(entry: &Value) -> Option<f64> {
    entry["evidence"]["semantic_similarity"].as_f64()
}

fn evidence_keys(entry: &Value) -> Vec<String> {
    let mut keys: Vec<String> = entry["evidence"]
        .as_object()
        .expect("evidence object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn shared_category(entry: &Value) -> Option<&str> {
    entry["evidence"]["shared_category"].as_str()
}

fn shared_tags(entry: &Value) -> Vec<String> {
    entry["evidence"]["shared_tags"]
        .as_array()
        .expect("shared_tags array")
        .iter()
        .map(|value| value.as_str().expect("shared tag string").to_owned())
        .collect()
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "expected {expected}, got {actual}"
    );
}

/// The `semantic` block of a stage result.
fn assert_semantic(
    stage: &PipelineStageRun,
    active: bool,
    reason: Option<&str>,
    candidates: u64,
    edges: u64,
) {
    let semantic = stage.result.get("semantic").expect("semantic result block");
    let expected_reason = reason.map_or(Value::Null, |value| Value::String(value.to_owned()));
    assert_eq!(semantic["active"], Value::Bool(active));
    assert_eq!(semantic["reason"], expected_reason);
    assert_eq!(semantic["candidates"].as_u64(), Some(candidates));
    assert_eq!(semantic["edges"].as_u64(), Some(edges));
}

/// Every relation summary reduced to what a rebuild must reproduce exactly
/// (`relation_id` is per run by design).
fn comparable_relations(stage: &PipelineStageRun) -> Vec<(String, f64, Value)> {
    let mut entries: Vec<(String, f64, Value)> = result_relations(stage)
        .into_iter()
        .map(|entry| {
            (
                entry["other_item_id"]
                    .as_str()
                    .expect("other_item_id string")
                    .to_owned(),
                entry["score"].as_f64().expect("relation score"),
                entry["evidence"].clone(),
            )
        })
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    entries
}

fn skipped_log(snapshot: &PipelineRunSnapshot) -> &PipelineLogEntry {
    snapshot
        .logs
        .iter()
        .find(|log| log.event == SEMANTIC_SKIPPED_EVENT)
        .expect("a semantic skip log")
}

fn sorted_ids(item_ids: &[ItemId]) -> Vec<String> {
    let mut ids: Vec<String> = item_ids.iter().map(ToString::to_string).collect();
    ids.sort();
    ids
}

// ---------------------------------------------------------------------------
// 1. default settings: the channel stays off and the label rebuild is unchanged
// ---------------------------------------------------------------------------

#[test]
fn default_settings_keep_the_semantic_channel_off() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let category_only = item_with("category", Some("技术"), &[]);
    let tag_only = item_with("tag", None, &["rust"]);
    // Shares nothing with the current item but is the closest vector: only a
    // disabled channel keeps it out.
    let semantic_only = item_with("semantic", Some("生活"), &["烹饪"]);
    for item in [&current, &category_only, &tag_only, &semantic_only] {
        fixture.insert(item);
    }
    // Stored vectors exist, so only the default weight keeps the channel off.
    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(category_only.id(), &[0.6, 0.8, 0.0]);
    fixture.store_vector(tag_only.id(), &[0.8, 0.6, 0.0]);
    fixture.store_vector(semantic_only.id(), &[1.0, 0.0, 0.0]);

    let mut settings = base_settings();
    stage_setting_mut(&mut settings)
        .options
        .insert("min_score".to_owned(), PipelineSettingValue::Number(0.1));
    let job = fixture.claim(current.id());
    assert_eq!(
        run(&fixture, &job, settings.clone(), Some(fake_embedder())),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    let stage = relation_stage(&snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 2);
    assert_semantic(stage, false, Some("disabled"), 0, 0);
    assert!(
        snapshot
            .logs
            .iter()
            .all(|log| log.event != SEMANTIC_SKIPPED_EVENT),
        "the default never even requests the semantic channel"
    );

    let category_entry = relation_for(stage, category_only.id());
    assert_close(score(category_entry), 0.4);
    assert_eq!(score_part(category_entry, "category"), Some(0.4));
    assert_eq!(score_part(category_entry, "tags"), Some(0.0));
    assert_eq!(score_part(category_entry, "label"), None);
    assert_eq!(score_part(category_entry, "semantic"), None);
    assert_eq!(semantic_similarity(category_entry), None);
    assert_eq!(
        evidence_keys(category_entry),
        vec![
            "score_parts".to_owned(),
            "shared_category".to_owned(),
            "shared_tags".to_owned()
        ]
    );
    assert_eq!(shared_category(category_entry), Some("技术"));
    assert!(shared_tags(category_entry).is_empty());

    let tag_entry = relation_for(stage, tag_only.id());
    assert_close(score(tag_entry), 0.3);
    assert_eq!(score_part(tag_entry, "tags"), Some(0.3));
    assert!(
        !other_ids(stage).contains(&semantic_only.id().to_string()),
        "a zero weight must never add a pure semantic candidate"
    );

    // A settings payload written before the options existed behaves the same:
    // absent options fall back to the declared defaults.
    let mut absent = settings;
    {
        let stage = stage_setting_mut(&mut absent);
        stage.options.remove("semantic_weight");
        stage.options.remove("semantic_min_similarity");
        stage.options.remove("semantic_candidates");
    }
    let second = fixture.claim_with_key(current.id(), "relation-semantic-absent-options");
    assert_eq!(
        run(&fixture, &second, absent, Some(fake_embedder())),
        PipelineOutcome::Completed
    );
    let second_snapshot = fixture.snapshot(&second);
    let second_stage = relation_stage(&second_snapshot);
    assert_semantic(second_stage, false, Some("disabled"), 0, 0);
    assert_eq!(
        comparable_relations(second_stage),
        comparable_relations(stage),
        "absent semantic options must reproduce the default rebuild exactly"
    );
}

// ---------------------------------------------------------------------------
// 2. additive blending: pure semantic edges and raised label edges
// ---------------------------------------------------------------------------

#[test]
fn semantic_weight_blends_similarity_additively() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    // Shares the category only: label 0.4, similarity 0.6 (below the threshold).
    let label_only = item_with("label", Some("技术"), &[]);
    // Shares nothing: a pure semantic candidate.
    let semantic_only = item_with("semantic", Some("生活"), &["烹饪"]);
    // Shares category + tag: label 0.7, similarity 1.0.
    let both = item_with("both", Some("技术"), &["rust"]);
    for item in [&current, &label_only, &semantic_only, &both] {
        fixture.insert(item);
    }
    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(label_only.id(), &[0.6, 0.8, 0.0]);
    fixture.store_vector(semantic_only.id(), &[0.8, 0.6, 0.0]);
    fixture.store_vector(both.id(), &[1.0, 0.0, 0.0]);

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.7, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 3);
    // Two of the three stored neighbours pass `semantic_min_similarity`.
    assert_semantic(stage, true, None, 2, 2);

    let pure = relation_for(stage, semantic_only.id());
    assert_eq!(shared_category(pure), None);
    assert!(shared_tags(pure).is_empty());
    assert_eq!(score_part(pure, "category"), Some(0.0));
    assert_eq!(score_part(pure, "tags"), Some(0.0));
    assert_close(score_part(pure, "label").expect("label part"), 0.0);
    assert_close(score_part(pure, "semantic").expect("semantic part"), 0.4);
    assert_close(semantic_similarity(pure).expect("similarity"), 0.8);
    assert_close(score(pure), 0.5 * 0.8);

    let raised = relation_for(stage, both.id());
    assert_close(score_part(raised, "label").expect("label part"), 0.7);
    assert_close(score_part(raised, "semantic").expect("semantic part"), 0.5);
    assert_close(semantic_similarity(raised).expect("similarity"), 1.0);
    assert_close(score(raised), 0.85);
    assert!(score(raised) <= 1.0, "a blended score is capped at 1");

    // A label candidate the threshold kept out of the neighbour list keeps its
    // label score and records a zero semantic component.
    let unchanged = relation_for(stage, label_only.id());
    assert_close(score(unchanged), 0.4);
    assert_close(semantic_similarity(unchanged).expect("similarity"), 0.0);
    assert_close(
        score_part(unchanged, "semantic").expect("semantic part"),
        0.0,
    );

    // The enriched evidence survives in the stored relation.
    let rows = fixture.relations(current.id());
    assert_eq!(rows.len(), 3);
    let stored = rows
        .iter()
        .find(|relation| {
            relation.from_item_id == semantic_only.id().to_string()
                || relation.to_item_id == semantic_only.id().to_string()
        })
        .expect("the pure semantic edge");
    assert_close(
        stored.evidence["semantic_similarity"]
            .as_f64()
            .expect("stored similarity"),
        0.8,
    );
    assert_close(
        stored.evidence["score_parts"]["semantic"]
            .as_f64()
            .expect("stored semantic part"),
        0.4,
    );
    assert_eq!(stored.evidence["shared_category"], Value::Null);
}

// ---------------------------------------------------------------------------
// 3. degradation: no stored vector, foreign identity, no/unavailable embedder
// ---------------------------------------------------------------------------

/// One degraded case: current item plus a single shared-category neighbour.
fn degraded_case(
    embedder: Option<Arc<dyn inflow_rag::EmbeddingProvider>>,
    prepare: impl FnOnce(&Fixture, ItemId),
) -> (Fixture, Job) {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &[]);
    let neighbour = item_with("neighbour", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    prepare(&fixture, current.id());
    let job = fixture.claim(current.id());
    assert_eq!(
        run(&fixture, &job, semantic_settings(0.5, 0.7, 20.0), embedder,),
        PipelineOutcome::Completed
    );
    (fixture, job)
}

fn assert_degraded(reason: &str, fixture: &Fixture, job: &Job) {
    let snapshot = fixture.snapshot(job);
    assert_eq!(snapshot.run.status, "succeeded");
    let stage = relation_stage(&snapshot);
    assert_semantic(stage, false, Some(reason), 0, 0);
    assert_eq!(result_u64(stage, "relation_count"), 1);
    let entry = single_relation(stage);
    assert_close(score(entry), 0.4);
    assert_eq!(semantic_similarity(entry), None);
    assert_eq!(score_part(entry, "label"), None);
    assert_eq!(score_part(entry, "semantic"), None);
    assert_eq!(fixture.relation_count(), 1);
    let log = skipped_log(&snapshot);
    assert_eq!(log.level, "warning");
    assert_eq!(log.data["reason"].as_str(), Some(reason));
}

#[test]
fn missing_item_vector_disables_the_channel() {
    let (fixture, job) = degraded_case(Some(fake_embedder()), |_fixture, _item_id| {});
    assert_degraded("item_vector_unavailable", &fixture, &job);
}

#[test]
fn a_foreign_embedding_identity_disables_the_channel() {
    let (fixture, job) = degraded_case(Some(fake_embedder()), |fixture, item_id| {
        fixture.store_vector_as(
            item_id,
            "another-provider",
            MODEL,
            DIMENSIONS,
            &[1.0, 0.0, 0.0],
        );
    });
    assert_degraded("item_vector_unavailable", &fixture, &job);
}

#[test]
fn a_missing_or_unavailable_embedder_disables_the_channel() {
    let (fixture, job) = degraded_case(None, |_fixture, _item_id| {});
    assert_degraded("embedding_unavailable", &fixture, &job);

    let (fixture, job) = degraded_case(Some(unavailable_embedder()), |_fixture, _item_id| {});
    assert_degraded("embedding_unavailable", &fixture, &job);
}

// ---------------------------------------------------------------------------
// 4. semantic limits, similarity threshold and max_candidates
// ---------------------------------------------------------------------------

#[test]
fn semantic_limits_and_thresholds_bound_the_merged_candidates() {
    let fixture = Fixture::new();
    let current = item_with("current", None, &[]);
    // Only the semantic channel can link these: nothing shares a category or
    // tag with the current item.
    let near = item_with("near", Some("生活"), &["烹饪"]);
    let middle = item_with("middle", Some("生活"), &["烹饪"]);
    let lower = item_with("lower", Some("生活"), &["烹饪"]);
    let far = item_with("far", Some("生活"), &["烹饪"]);
    for item in [&current, &near, &middle, &lower, &far] {
        fixture.insert(item);
    }
    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(near.id(), &[0.9, 0.435_889_9, 0.0]);
    fixture.store_vector(middle.id(), &[0.8, 0.6, 0.0]);
    fixture.store_vector(lower.id(), &[0.75, 0.661_437_8, 0.0]);
    fixture.store_vector(far.id(), &[0.5, 0.866_025_4, 0.0]);

    // semantic_candidates = 2 keeps the two closest neighbours.
    let first = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &first,
            semantic_settings(0.5, 0.7, 2.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );
    let first_snapshot = fixture.snapshot(&first);
    let first_stage = relation_stage(&first_snapshot);
    assert_semantic(first_stage, true, None, 2, 2);
    assert_eq!(result_u64(first_stage, "relation_count"), 2);
    assert_eq!(
        other_ids(first_stage),
        sorted_ids(&[near.id(), middle.id()])
    );

    // A larger page admits the third neighbour; `min_similarity` still rejects
    // the 0.5 one.
    let second = fixture.claim_with_key(current.id(), "relation-semantic-page");
    assert_eq!(
        run(
            &fixture,
            &second,
            semantic_settings(0.5, 0.7, 10.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );
    let second_snapshot = fixture.snapshot(&second);
    let second_stage = relation_stage(&second_snapshot);
    assert_semantic(second_stage, true, None, 3, 3);
    assert_eq!(result_u64(second_stage, "relation_count"), 3);
    assert_eq!(
        other_ids(second_stage),
        sorted_ids(&[near.id(), middle.id(), lower.id()])
    );
    assert!(
        !other_ids(second_stage).contains(&far.id().to_string()),
        "the neighbour below semantic_min_similarity must stay out"
    );

    // max_candidates still truncates the merged list.
    let mut truncated = semantic_settings(0.5, 0.7, 10.0);
    stage_setting_mut(&mut truncated).options.insert(
        "max_candidates".to_owned(),
        PipelineSettingValue::Number(2.0),
    );
    let third = fixture.claim_with_key(current.id(), "relation-semantic-truncated");
    assert_eq!(
        run(&fixture, &third, truncated, Some(fake_embedder())),
        PipelineOutcome::Completed
    );
    let third_snapshot = fixture.snapshot(&third);
    let third_stage = relation_stage(&third_snapshot);
    // Three neighbours were read, two survived the truncation.
    assert_semantic(third_stage, true, None, 3, 2);
    assert_eq!(result_u64(third_stage, "relation_count"), 2);
    assert_eq!(
        other_ids(third_stage),
        sorted_ids(&[near.id(), middle.id()])
    );
    assert_eq!(fixture.relation_count(), 2);
}

// ---------------------------------------------------------------------------
// 5. secret and soft-deleted neighbours
// ---------------------------------------------------------------------------

#[test]
fn secret_and_deleted_neighbours_never_become_edges() {
    let fixture = Fixture::new();
    let current = item_with("current", None, &[]);
    let visible = item_with("visible", Some("生活"), &["烹饪"]);
    let secret =
        item_with("secret", Some("生活"), &["烹饪"]).with_security_level(SecurityLevel::Secret);
    let deleted = item_with("deleted", Some("生活"), &["烹饪"]);
    fixture.insert(&current);
    fixture.insert(&visible);
    fixture.insert(&secret);
    fixture.insert(&deleted);
    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(visible.id(), &[0.8, 0.6, 0.0]);
    // The hidden rows are the closest ones, so only the visibility filter can
    // keep them out.
    fixture.store_vector(secret.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(deleted.id(), &[1.0, 0.0, 0.0]);
    fixture.update(&deleted.with_deleted_at(Some(Utc::now())));

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.5, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&snapshot);
    assert_semantic(stage, true, None, 1, 1);
    assert_eq!(other_ids(stage), vec![visible.id().to_string()]);
    let rows = fixture.relations(current.id());
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].from_item_id == visible.id().to_string()
            || rows[0].to_item_id == visible.id().to_string(),
        "only the visible neighbour may be linked"
    );
    assert_eq!(fixture.relation_count(), 1);
}

// ---------------------------------------------------------------------------
// 6. invalid semantic options fail closed
// ---------------------------------------------------------------------------

#[test]
fn invalid_semantic_options_fail_closed() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &[]);
    let candidate = item_with("candidate", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&candidate);
    let job = fixture.claim(current.id());

    let cases = [
        ("semantic_candidates", PipelineSettingValue::Number(-1.0)),
        ("semantic_candidates", PipelineSettingValue::Number(101.0)),
        ("semantic_candidates", PipelineSettingValue::Number(2.5)),
        (
            "semantic_candidates",
            PipelineSettingValue::Text("20".to_owned()),
        ),
        ("semantic_min_similarity", PipelineSettingValue::Number(1.5)),
        (
            "semantic_min_similarity",
            PipelineSettingValue::Number(-0.1),
        ),
        (
            "semantic_min_similarity",
            PipelineSettingValue::Number(f64::NAN),
        ),
        (
            "semantic_min_similarity",
            PipelineSettingValue::Text("0.7".to_owned()),
        ),
        ("semantic_weight", PipelineSettingValue::Number(1.5)),
        ("semantic_weight", PipelineSettingValue::Number(f64::NAN)),
        (
            "semantic_weight",
            PipelineSettingValue::Text("0.5".to_owned()),
        ),
    ];
    for (field, value) in cases {
        let mut settings = semantic_settings(0.5, 0.7, 20.0);
        stage_setting_mut(&mut settings)
            .options
            .insert(field.to_owned(), value);
        let failure = execute_stage(&fixture, &job, &settings)
            .expect_err("an unvalidated semantic option must fail closed");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{field}");
        assert!(!failure.retryable, "{field}");
        assert_eq!(failure.error.details()["field"], field);
    }
    assert_eq!(fixture.relation_count(), 0);
}

// ---------------------------------------------------------------------------
// 7. a storage failure degrades instead of failing the stage
// ---------------------------------------------------------------------------

#[test]
fn unreadable_item_vectors_degrade_to_a_label_rebuild() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let neighbour = item_with("neighbour", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute_batch("DROP TABLE item_vectors")
                .map_err(|error| IwError::storage(format!("drop item_vectors: {error}")))
        })
        .expect("drop the item vector table");

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.7, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed,
        "a semantic read failure must not fail the stage"
    );

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    let stage = relation_stage(&snapshot);
    assert_eq!(stage.status, "succeeded");
    assert_semantic(stage, false, Some("storage_error"), 0, 0);
    assert_eq!(result_u64(stage, "relation_count"), 1);
    assert_eq!(other_ids(stage), vec![neighbour.id().to_string()]);
    assert_close(score(single_relation(stage)), 0.4);
    let log = skipped_log(&snapshot);
    assert_eq!(log.data["reason"].as_str(), Some("storage_error"));
    // The redacted log must not carry the SQLite error text.
    assert!(!log.data.contains_key("detail"));
    assert_eq!(fixture.relation_count(), 1);
}

// ---------------------------------------------------------------------------
// 8. stale revision and stale chunk hash vectors degrade or are excluded
// ---------------------------------------------------------------------------

struct WholeDocChunker;

impl Chunker for WholeDocChunker {
    fn version(&self) -> &str {
        "relation-test-v1"
    }

    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>> {
        let len = document.canonical_text().chars().count() as u32;
        Ok(vec![ChunkDraft::new(
            document.canonical_text(),
            None,
            0,
            len,
        )?])
    }
}

#[test]
fn stale_source_revision_vector_degrades_to_tag_relations_with_stale_item_vector_reason() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let neighbour = item_with("neighbour", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    fixture.store_vector(neighbour.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector_with_revision_and_hash(current.id(), 1, TEXT_HASH, &[1.0, 0.0, 0.0]);

    // Item advances to revision 2 while item_vectors still holds revision 1's vector.
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute(
                    "UPDATE items SET current_revision = 2 WHERE id = ?1",
                    rusqlite::params![current.id().to_string()],
                )
                .map_err(|error| IwError::storage(format!("bump revision: {error}")))?;
            Ok(())
        })
        .expect("bump current revision");

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.7, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );
    assert_degraded("stale_item_vector", &fixture, &job);
}

#[test]
fn stale_text_hash_against_current_chunks_degrades_to_stale_item_vector() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let neighbour = item_with("neighbour", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&neighbour);

    let doc = Document::from_parts(
        DocumentId::new_v7(),
        current.id(),
        1,
        "当前修订分块正文内容",
        "text.test",
        "1",
        &"a".repeat(64),
        utc_now(),
        None,
    )
    .expect("document");
    fixture
        .db
        .write(|transaction| repositories::add_document(transaction, &doc, "current"))
        .expect("add document");
    inflow_storage::index::rebuild(&fixture.db, &WholeDocChunker).expect("build active chunks");

    fixture.store_vector(neighbour.id(), &[1.0, 0.0, 0.0]);
    // Matching source_revision=1, but stale text_hash relative to current active chunks.
    fixture.store_vector_with_revision_and_hash(current.id(), 1, &"f".repeat(64), &[1.0, 0.0, 0.0]);

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.7, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );
    assert_degraded("stale_item_vector", &fixture, &job);
}

#[test]
fn stale_neighbor_vector_is_excluded_from_semantic_relations() {
    let fixture = Fixture::new();
    let current = item_with("current", None, &[]);
    let fresh_neighbor = item_with("fresh", None, &[]);
    let stale_neighbor = item_with("stale", None, &[]);
    for item in [&current, &fresh_neighbor, &stale_neighbor] {
        fixture.insert(item);
    }

    let doc = Document::from_parts(
        DocumentId::new_v7(),
        stale_neighbor.id(),
        1,
        "更新后的邻居正文内容",
        "text.test",
        "1",
        &"b".repeat(64),
        utc_now(),
        None,
    )
    .expect("document");
    fixture
        .db
        .write(|transaction| repositories::add_document(transaction, &doc, "stale"))
        .expect("add neighbor document");
    inflow_storage::index::rebuild(&fixture.db, &WholeDocChunker).expect("build active chunks");

    fixture.store_vector(current.id(), &[1.0, 0.0, 0.0]);
    fixture.store_vector(fresh_neighbor.id(), &[0.8, 0.6, 0.0]);
    // Stale neighbor has the highest vector similarity, but mismatched chunk text_hash.
    fixture.store_vector_with_revision_and_hash(
        stale_neighbor.id(),
        1,
        &"f".repeat(64),
        &[1.0, 0.0, 0.0],
    );

    let job = fixture.claim(current.id());
    assert_eq!(
        run(
            &fixture,
            &job,
            semantic_settings(0.5, 0.7, 20.0),
            Some(fake_embedder()),
        ),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&snapshot);
    assert_semantic(stage, true, None, 1, 1);
    assert_eq!(other_ids(stage), vec![fresh_neighbor.id().to_string()]);
}
