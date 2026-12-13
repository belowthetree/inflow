//! `semantic_index` stage integration: entity rows, skips and cloud gating.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::Utc;
use inflow_domain::enums::JobType;
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, JsonMap};
use inflow_domain::validate::utc_now;
use inflow_domain::ErrorCode;
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::contracts::{
    PipelineSettingValue, PipelineStageSetting, StageContext, StageDecision, StageFailure,
    StageOutcome,
};
use inflow_pipeline::semantic_index_definition;
use inflow_pipeline::settings::default_stage_setting;
use inflow_pipeline::{PipelineStage, SemanticIndexStage};
use inflow_rag::EmbeddingProvider;
use inflow_storage::db::Db;
use inflow_storage::entity_vectors::{self, EntityEntry, EntityKind};
use inflow_storage::index::{ChunkDraft, Chunker};
use inflow_storage::repositories;
use inflow_storage::vectors::Embedder;
use inflow_testkit::TempDataDir;

const ITEM_ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_ID: &str = "55555555-5555-4555-8555-555555555555";
const THIRD_ID: &str = "66666666-6666-4666-8666-666666666666";
const NARRATIVE_ID: &str = "22222222-2222-4222-8222-222222222222";
const SECOND_NARRATIVE_ID: &str = "33333333-3333-4333-8333-333333333333";

struct Fixture {
    db: Arc<Db>,
    queue: JobQueue,
    seq: AtomicUsize,
    _dir: TempDataDir,
}

impl Fixture {
    /// One item with a category, two tags and one narrative that contains it.
    fn new(security: &str, cloud_policy: &str) -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open"));
        let queue = JobQueue::new(Arc::clone(&db));
        db.write(|transaction| {
            transaction
                .execute_batch(&format!(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at, category, tags_json)
                     VALUES ('{ITEM_ID}', '项目预算复盘', 'note', '{security}', '{cloud_policy}', 1, 1, 1,
                             '预算管理', '[\"成本控制\", \"项目复盘\"]');
                     INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                             algorithm_version, revision, created_at, updated_at)
                     VALUES ('{NARRATIVE_ID}', '项目预算', 'project', '项目复盘',
                             '控制成本与预算', 'active', 'agent', 1, 1, 1, 1);
                     INSERT INTO narrative_items (narrative_id, item_id, added_at)
                     VALUES ('{NARRATIVE_ID}', '{ITEM_ID}', 1);"
                ))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("seed");
        Self {
            db,
            queue,
            seq: AtomicUsize::new(0),
            _dir: dir,
        }
    }

    /// Add or change rows for one test.
    fn seed(&self, sql: &str) {
        self.db
            .write(|transaction| {
                transaction
                    .execute_batch(sql)
                    .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
                Ok(())
            })
            .expect("seed extra rows");
    }

    fn claim(&self, item_id: &str) -> Job {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let parsed = ItemId::parse(item_id, "item_id").expect("item id");
        let key = format!("semantic-index-test-{item_id}-{seq}");
        self.queue
            .enqueue(
                parsed,
                JobType::ProcessPipeline,
                0,
                3,
                Some(&key),
                Utc::now(),
            )
            .expect("enqueue");
        self.queue
            .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
            .expect("claim next")
            .expect("claimed running job")
    }

    fn job(&self) -> Job {
        self.claim(ITEM_ID)
    }

    fn setting(&self) -> PipelineStageSetting {
        default_stage_setting(&semantic_index_definition())
    }
}

type EmbedHook = Arc<dyn Fn(usize, &[String]) + Send + Sync>;

struct FakeEmbedder {
    remote: bool,
    calls: Arc<AtomicUsize>,
    hook: Option<EmbedHook>,
}

impl FakeEmbedder {
    fn local() -> Self {
        Self {
            remote: false,
            calls: Arc::new(AtomicUsize::new(0)),
            hook: None,
        }
    }

    fn local_with_hook<F>(hook: F) -> Self
    where
        F: Fn(usize, &[String]) + Send + Sync + 'static,
    {
        Self {
            remote: false,
            calls: Arc::new(AtomicUsize::new(0)),
            hook: Some(Arc::new(hook)),
        }
    }

    fn remote() -> Self {
        Self {
            remote: true,
            calls: Arc::new(AtomicUsize::new(0)),
            hook: None,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for FakeEmbedder {
    fn provider_id(&self) -> &str {
        "fake"
    }

    fn model(&self) -> &str {
        "fake-v1"
    }

    fn dimensions(&self) -> u32 {
        3
    }

    fn is_remote(&self) -> bool {
        self.remote
    }

    fn embed(&self, texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        let call_index = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(hook) = &self.hook {
            hook(call_index, texts);
        }
        Ok(texts
            .iter()
            .map(|text| {
                let mut vector = [0.0f32; 3];
                for (index, character) in text.chars().enumerate() {
                    vector[index % 3] += (character as u32 % 11) as f32;
                }
                let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
                vector
                    .iter()
                    .map(|value| if norm > 0.0 { value / norm } else { 0.0 })
                    .collect()
            })
            .collect())
    }
}

impl EmbeddingProvider for FakeEmbedder {
    fn available(&self) -> bool {
        true
    }
}

fn run(
    fixture: &Fixture,
    job: &Job,
    input_revision: u32,
    setting: &PipelineStageSetting,
    embedder: Option<Arc<dyn EmbeddingProvider>>,
) -> std::result::Result<StageOutcome, StageFailure> {
    let mut context = StageContext::new(
        &fixture.db,
        job,
        "stage-run",
        input_revision,
        setting,
        None,
        false,
    );
    context.embedder = embedder;
    SemanticIndexStage::new().execute(&mut context)
}

fn execute(
    fixture: &Fixture,
    embedder: Option<Arc<dyn EmbeddingProvider>>,
) -> inflow_domain::Result<StageOutcome> {
    run(fixture, &fixture.job(), 1, &fixture.setting(), embedder).map_err(|failure| failure.error)
}

fn count(fixture: &Fixture, embedder: &FakeEmbedder, kind: EntityKind) -> u64 {
    entity_vectors::entity_count(&fixture.db, embedder, kind).expect("count")
}

#[test]
fn writes_category_tag_and_narrative_vectors() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let embedder = Arc::new(FakeEmbedder::local());
    let outcome = execute(&fixture, Some(embedder.clone())).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Continue);
    assert_eq!(outcome.result["categories"], 1);
    assert_eq!(outcome.result["tags"], 2);
    assert_eq!(outcome.result["narratives"], 1);
    assert_eq!(outcome.result["total"], 4);
    assert_eq!(embedder.calls(), 1, "one batch for the whole item");
    assert_eq!(count(&fixture, &embedder, EntityKind::Category), 1);
    assert_eq!(count(&fixture, &embedder, EntityKind::Tag), 2);
    assert_eq!(count(&fixture, &embedder, EntityKind::Narrative), 1);

    let hits = entity_vectors::search_entities(
        &fixture.db,
        embedder.as_ref(),
        "预算",
        EntityKind::Narrative,
        5,
    )
    .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].key, NARRATIVE_ID);
}

#[test]
fn a_second_pass_re_embeds_nothing() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let embedder = Arc::new(FakeEmbedder::local());
    execute(&fixture, Some(embedder.clone())).expect("first pass");
    assert_eq!(embedder.calls(), 1);

    let outcome = execute(&fixture, Some(embedder.clone())).expect("second pass");
    assert_eq!(outcome.decision, StageDecision::Continue);
    assert_eq!(
        outcome.result["total"], 4,
        "the stage still reports its entities"
    );
    assert_eq!(
        embedder.calls(),
        1,
        "unchanged text and identity must not be re-embedded"
    );
}

#[test]
fn missing_embedder_is_a_clean_skip() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let outcome = execute(&fixture, None).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "embedding_unavailable");
}

struct FailingEmbedder;

impl Embedder for FailingEmbedder {
    fn provider_id(&self) -> &str {
        "fake"
    }
    fn model(&self) -> &str {
        "fake-failing"
    }
    fn dimensions(&self) -> u32 {
        3
    }
    fn embed(&self, _texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        Err(inflow_domain::IwError::new(
            inflow_domain::ErrorCode::EmbeddingProviderError,
            "provider exploded at C:\\Users\\Alice\\secret",
        ))
    }
}

impl EmbeddingProvider for FailingEmbedder {
    fn available(&self) -> bool {
        true
    }
}

#[test]
fn embedding_failure_is_a_skip_not_a_pipeline_failure() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let outcome = execute(&fixture, Some(Arc::new(FailingEmbedder))).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "embedding_provider_error");
    let rows = fixture
        .db
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM entity_embeddings", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count rows");
    assert_eq!(rows, 0);
}

#[test]
fn an_over_long_entity_is_a_skip_with_its_own_reason() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    // The narrative stage bounds summaries at 2000 characters, so this can only
    // happen to a row written by something else; the stage must still skip with
    // a precise reason instead of calling the provider or failing the pipeline.
    let long = "长".repeat(9_000);
    fixture.seed(&format!(
        "UPDATE narratives SET summary = '{long}' WHERE id = '{NARRATIVE_ID}';"
    ));
    let embedder = Arc::new(FakeEmbedder::local());
    let outcome = execute(&fixture, Some(embedder.clone())).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "invalid_entity");
    assert_eq!(
        embedder.calls(),
        0,
        "an invalid entry is rejected before the provider is called"
    );
    assert_eq!(count(&fixture, &embedder, EntityKind::Category), 0);
}

#[test]
fn a_storage_failure_stays_retryable() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    fixture.seed("DROP TABLE entity_embeddings;");
    let failure = run(
        &fixture,
        &fixture.job(),
        1,
        &fixture.setting(),
        Some(Arc::new(FakeEmbedder::local())),
    )
    .expect_err("a missing table is a storage failure");
    assert!(
        failure.retryable,
        "a storage failure must not hide behind a skip"
    );
    assert_eq!(failure.error.code(), inflow_domain::ErrorCode::StorageError);
}

#[test]
fn secret_items_are_never_indexed() {
    let fixture = Fixture::new("secret", "cloud_allowed");
    let outcome = execute(&fixture, Some(Arc::new(FakeEmbedder::local()))).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "secret_not_indexed");
}

#[test]
fn a_superseded_revision_is_skipped() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let job = fixture.claim(ITEM_ID);
    fixture.seed(&format!(
        "UPDATE items SET current_revision = 2 WHERE id = '{ITEM_ID}';"
    ));
    let outcome = run(
        &fixture,
        &job,
        1,
        &fixture.setting(),
        Some(Arc::new(FakeEmbedder::local())),
    )
    .expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "revision_superseded");
}

#[test]
fn remote_embedding_requires_the_item_cloud_policy() {
    let fixture = Fixture::new("normal", "local_only");
    let outcome = execute(&fixture, Some(Arc::new(FakeEmbedder::remote()))).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "cloud_policy_denied");

    // A local provider may index the same item.
    let fixture = Fixture::new("normal", "local_only");
    let outcome = execute(&fixture, Some(Arc::new(FakeEmbedder::local()))).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Continue);
}

#[test]
fn allow_cloud_false_blocks_a_remote_embedder_for_a_cloud_allowed_item() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let mut setting = fixture.setting();
    setting
        .options
        .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(false));
    let outcome = run(
        &fixture,
        &fixture.job(),
        1,
        &setting,
        Some(Arc::new(FakeEmbedder::remote())),
    )
    .expect("execute");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "cloud_policy_denied");
}

#[test]
fn remote_embedding_skips_a_narrative_with_a_local_only_member() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    fixture.seed(&format!(
        "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                            current_revision, created_at, updated_at, category, tags_json)
         VALUES ('{OTHER_ID}', '本地私密笔记', 'note', 'private', 'local_only', 1, 1, 1,
                 '私密', '[\"本地\"]');
         INSERT INTO narrative_items (narrative_id, item_id, added_at)
         VALUES ('{NARRATIVE_ID}', '{OTHER_ID}', 1);"
    ));
    let remote = Arc::new(FakeEmbedder::remote());
    let outcome = execute(&fixture, Some(remote.clone())).expect("execute");
    assert_eq!(outcome.decision, StageDecision::Continue);
    assert_eq!(outcome.result["categories"], 1);
    assert_eq!(outcome.result["tags"], 2);
    assert_eq!(
        outcome.result["narratives"], 0,
        "the narrative text is written from a local_only member's body"
    );
    assert_eq!(outcome.result["narratives_cloud_blocked"], 1);
    assert_eq!(count(&fixture, &remote, EntityKind::Narrative), 0);
    assert_eq!(count(&fixture, &remote, EntityKind::Category), 1);

    // A local embedder may still index the same narrative.
    let local = Arc::new(FakeEmbedder::local());
    let outcome = execute(&fixture, Some(local.clone())).expect("execute");
    assert_eq!(outcome.result["narratives"], 1);
    assert_eq!(count(&fixture, &local, EntityKind::Narrative), 1);
}

#[test]
fn option_toggles_and_the_narrative_cap_are_honoured() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    fixture.seed(&format!(
        "INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                 algorithm_version, revision, created_at, updated_at)
         VALUES ('{SECOND_NARRATIVE_ID}', '年度财务规划', 'finance', '财务',
                 '收入、支出与现金流', 'active', 'agent', 1, 1, 1, 2);
         INSERT INTO narrative_items (narrative_id, item_id, added_at)
         VALUES ('{SECOND_NARRATIVE_ID}', '{ITEM_ID}', 1);"
    ));
    let mut setting = fixture.setting();
    setting.options.insert(
        "index_categories".to_owned(),
        PipelineSettingValue::Bool(false),
    );
    setting
        .options
        .insert("index_tags".to_owned(), PipelineSettingValue::Bool(false));
    setting.options.insert(
        "max_narratives".to_owned(),
        PipelineSettingValue::Number(1.0),
    );
    let embedder = Arc::new(FakeEmbedder::local());
    let outcome = run(
        &fixture,
        &fixture.job(),
        1,
        &setting,
        Some(embedder.clone()),
    )
    .expect("execute");
    assert_eq!(outcome.result["categories"], 0);
    assert_eq!(outcome.result["tags"], 0);
    assert_eq!(outcome.result["narratives"], 1);
    assert_eq!(outcome.result["total"], 1);
    assert_eq!(count(&fixture, &embedder, EntityKind::Category), 0);
    assert_eq!(count(&fixture, &embedder, EntityKind::Tag), 0);
    assert_eq!(count(&fixture, &embedder, EntityKind::Narrative), 1);
}

#[test]
fn tag_keys_are_lower_cased_across_items() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    fixture.seed(&format!(
        "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                            current_revision, created_at, updated_at, category, tags_json)
         VALUES ('{OTHER_ID}', 'Rust 学习笔记', 'note', 'normal', 'cloud_allowed', 1, 1, 1,
                 '学习方法', '[\"Rust\"]'),
                ('{THIRD_ID}', 'rust 读书笔记', 'note', 'normal', 'cloud_allowed', 1, 1, 1,
                 '学习方法', '[\"rust\"]');"
    ));
    let embedder = Arc::new(FakeEmbedder::local());
    execute(&fixture, Some(embedder.clone())).expect("first item");
    run(
        &fixture,
        &fixture.claim(OTHER_ID),
        1,
        &fixture.setting(),
        Some(embedder.clone()),
    )
    .expect("second item");
    run(
        &fixture,
        &fixture.claim(THIRD_ID),
        1,
        &fixture.setting(),
        Some(embedder.clone()),
    )
    .expect("third item");

    assert_eq!(
        count(&fixture, &embedder, EntityKind::Tag),
        3,
        "two base tags plus one lower-cased key for Rust/rust"
    );
    let hits = entity_vectors::search_entities(
        &fixture.db,
        embedder.as_ref(),
        "Rust",
        EntityKind::Tag,
        10,
    )
    .expect("search");
    let keys: Vec<&str> = hits.iter().map(|hit| hit.key.as_str()).collect();
    assert!(keys.contains(&"rust"), "{keys:?}");
    assert!(
        !keys.contains(&"Rust"),
        "the original spelling must not be a second row: {keys:?}"
    );
}

fn entity_row_count(fixture: &Fixture) -> i64 {
    fixture
        .db
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM entity_embeddings", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count entity rows")
}

#[test]
fn cancelled_job_during_embed_writes_no_entity_vectors() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let job = fixture.job();
    let db = Arc::clone(&fixture.db);
    let job_id = job.id();
    let embedder = Arc::new(FakeEmbedder::local_with_hook(move |_call, _texts| {
        JobQueue::new(Arc::clone(&db))
            .cancel(job_id, Utc::now())
            .expect("cancel running job");
    }));

    let failure = run(&fixture, &job, 1, &fixture.setting(), Some(embedder))
        .expect_err("cancelled job must abort entity vector writes");
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert_eq!(entity_row_count(&fixture), 0);
}

#[test]
fn attempt_takeover_during_embed_writes_no_entity_vectors() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let job = fixture.job();
    let db = Arc::clone(&fixture.db);
    let job_id = job.id().to_string();
    let embedder = Arc::new(FakeEmbedder::local_with_hook(move |_call, _texts| {
        db.write(|tx| {
            tx.execute(
                "UPDATE jobs SET attempts = 2 WHERE id = ?1",
                rusqlite::params![job_id.as_str()],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("bump attempts");
    }));

    let failure = run(&fixture, &job, 1, &fixture.setting(), Some(embedder))
        .expect_err("stale attempt must abort entity vector writes");
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert_eq!(entity_row_count(&fixture), 0);
}

#[test]
fn item_revision_bump_during_embed_skips_entity_vectors() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let job = fixture.job();
    let db = Arc::clone(&fixture.db);
    let embedder = Arc::new(FakeEmbedder::local_with_hook(move |_call, _texts| {
        db.write(|tx| {
            tx.execute(
                "UPDATE items SET current_revision = 2 WHERE id = ?1",
                rusqlite::params![ITEM_ID],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("bump item revision");
    }));

    let outcome = run(&fixture, &job, 1, &fixture.setting(), Some(embedder))
        .expect("revision bump should skip entity writes cleanly");
    assert_eq!(outcome.decision, StageDecision::Skip);
    assert_eq!(outcome.result["reason"], "revision_superseded");
    assert_eq!(entity_row_count(&fixture), 0);
}

#[test]
fn narrative_text_change_during_embed_does_not_overwrite_newer_vector() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    let job = fixture.job();
    let db = Arc::clone(&fixture.db);
    let embedder = Arc::new(FakeEmbedder::local_with_hook(move |_call, _texts| {
        let newer_text = "项目预算\n最新预算摘要";
        db.write(|tx| {
            tx.execute(
                "UPDATE narratives SET summary = '最新预算摘要', revision = 2 WHERE id = ?1",
                rusqlite::params![NARRATIVE_ID],
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("update narrative");
        entity_vectors::index_entities(
            &db,
            &FakeEmbedder::local(),
            &[EntityEntry {
                kind: EntityKind::Narrative,
                key: NARRATIVE_ID.to_owned(),
                text: newer_text.to_owned(),
            }],
        )
        .expect("write newer narrative vector");
    }));

    let outcome = run(
        &fixture,
        &job,
        1,
        &fixture.setting(),
        Some(embedder.clone()),
    )
    .expect("selective commit succeeds");
    assert_eq!(outcome.decision, StageDecision::Continue);
    assert_eq!(outcome.result["categories"], 1);
    assert_eq!(outcome.result["tags"], 2);
    assert_eq!(outcome.result["narratives"], 0);
    assert_eq!(outcome.result["total"], 3);
    assert_eq!(count(&fixture, &embedder, EntityKind::Category), 1);
    assert_eq!(count(&fixture, &embedder, EntityKind::Tag), 2);
    assert_eq!(count(&fixture, &embedder, EntityKind::Narrative), 1);

    let stored_hash: String = fixture
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT text_hash FROM entity_embeddings WHERE kind = 'narrative' AND entity_key = ?1",
                rusqlite::params![NARRATIVE_ID],
                |row| row.get(0),
            )
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("read narrative text_hash");
    assert_eq!(
        stored_hash,
        entity_vectors::text_hash("项目预算\n最新预算摘要")
    );
}

struct WholeDocChunker;

impl Chunker for WholeDocChunker {
    fn version(&self) -> &str {
        "test-v1"
    }

    fn chunk(&self, document: &Document) -> inflow_domain::Result<Vec<ChunkDraft>> {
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
fn chunk_refresh_stops_on_attempt_takeover() {
    let fixture = Fixture::new("normal", "cloud_allowed");
    // Seed active structured chunk generation + ready vector generation before adding our doc.
    let chunk_status =
        inflow_storage::index::rebuild(&fixture.db, &WholeDocChunker).expect("build chunk gen");
    inflow_storage::vectors::rebuild(&fixture.db, &FakeEmbedder::local())
        .expect("build ready vector gen");

    let item_id = ItemId::parse(ITEM_ID, "item_id").expect("item id");
    let doc = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        1,
        "预算控制与季度复盘正文",
        "text.test",
        "1",
        &"a".repeat(64),
        utc_now(),
        None,
    )
    .expect("document");
    fixture
        .db
        .write(|tx| repositories::add_document(tx, &doc, "项目预算复盘"))
        .expect("add document");
    inflow_storage::index::index_document(
        &fixture.db,
        &WholeDocChunker,
        &doc,
        chunk_status.active_generation,
    )
    .expect("index chunks");

    let job = fixture.job();
    let job_id_str = job.id().to_string();
    let now = utc_now().timestamp_micros();
    let result_json = serde_json::to_string(&{
        let mut map = JsonMap::new();
        map.insert("outcome".to_owned(), serde_json::json!("applied"));
        map
    })
    .expect("json");
    fixture.seed(&format!(
        "INSERT INTO pipeline_runs (job_id, item_id, input_revision, status, settings_json, created_at, updated_at)
         VALUES ('{job_id_str}', '{ITEM_ID}', 1, 'running', '{{}}', {now}, {now});
         INSERT INTO pipeline_stage_runs (id, job_id, stage_id, attempt, ordinal, status, decision, result_json, created_at)
         VALUES ('44444444-4444-4444-8444-444444444444', '{job_id_str}', 'semantic_classification', 1, 10, 'succeeded', 'continue', '{result_json}', {now});"
    ));

    let db = Arc::clone(&fixture.db);
    let takeover_job_id = job_id_str.clone();
    let embedder = Arc::new(FakeEmbedder::local_with_hook(move |call_index, _texts| {
        if call_index == 2 {
            db.write(|tx| {
                tx.execute(
                    "UPDATE jobs SET attempts = 2 WHERE id = ?1",
                    rusqlite::params![takeover_job_id.as_str()],
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
                Ok(())
            })
            .expect("takeover job attempt during chunk embed");
        }
    }));

    let failure = run(
        &fixture,
        &job,
        1,
        &fixture.setting(),
        Some(embedder.clone()),
    )
    .expect_err("attempt takeover during chunk refresh must fail stage");
    assert_eq!(embedder.calls(), 2);
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);

    let chunk_vec_count: i64 = fixture
        .db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM chunk_embeddings", [], |row| {
                row.get(0)
            })
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count chunk_embeddings");
    assert_eq!(chunk_vec_count, 0);
}
