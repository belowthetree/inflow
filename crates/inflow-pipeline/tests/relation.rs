//! Dynamic relation stage and read APIs against a real SQLite database.
//!
//! Every fixture lives under [`inflow_testkit::TempDataDir`] and uses a real [`Db`].
//! Jobs are created through the real queue (`enqueue` + `claim_next`), so
//! `attempts` and `status` match production rows. The stage is executed through
//! [`PipelineRunner`] for the normal paths and called directly with a claimed
//! job only where the test needs to simulate a lost attempt or a missing
//! subject.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;

use inflow_domain::enums::{JobType, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::models::Item;
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::contracts::{
    ItemRelation, PipelineSettingValue, PipelineSettings, PipelineStage, PipelineStageRun,
    StageContext, StageFailure, StageOutcome,
};
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::relation::RelationBuildStage;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;
use serde_json::Value;

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    path: PathBuf,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let path = dir.path().join("infoworld.db");
        let db = Arc::new(Db::open(&path).expect("open fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            path,
            db,
            queue,
        }
    }

    fn insert(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::insert_item(transaction, item))
            .expect("insert item");
    }

    fn load(&self, item_id: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item_id, true))
            .expect("read item")
            .expect("stored item")
    }

    fn update(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::update_item(transaction, item))
            .expect("update item");
    }

    fn enqueue(&self, item_id: ItemId) -> Job {
        self.queue
            .enqueue(item_id, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue process_pipeline")
            .job
    }

    fn enqueue_with_key(&self, item_id: ItemId, key: &str) -> Job {
        self.queue
            .enqueue(
                item_id,
                JobType::ProcessPipeline,
                0,
                3,
                Some(key),
                Utc::now(),
            )
            .expect("enqueue process_pipeline")
            .job
    }

    fn claim_next(&self) -> Job {
        self.queue
            .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
            .expect("claim a job")
            .expect("a ready job")
    }

    fn claim(&self, item_id: ItemId) -> Job {
        self.enqueue(item_id);
        self.claim_next()
    }

    fn claim_with_key(&self, item_id: ItemId, key: &str) -> Job {
        self.enqueue_with_key(item_id, key);
        self.claim_next()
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

    fn relations_for(&self, item_ids: &[ItemId]) -> Vec<ItemRelation> {
        self.db
            .read(|connection| store::relations_for_items(connection, item_ids))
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

    fn self_loop_count(&self) -> i64 {
        self.db
            .read(|connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM item_relations WHERE from_item_id = to_item_id",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|error| IwError::storage(format!("count self loops: {error}")))
            })
            .expect("count self loops")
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
// registry / settings / runner helpers
// ---------------------------------------------------------------------------

fn registry() -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    registry
        .register(RelationBuildStage::new())
        .expect("register relation build");
    registry
}

fn settings_with(
    registry: &PipelineRegistry,
    min_score: PipelineSettingValue,
    max_candidates: PipelineSettingValue,
) -> PipelineSettings {
    let mut settings = default_settings(&registry.definitions());
    let stage = settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == "relation_build")
        .expect("relation_build stage setting");
    stage.options.insert("min_score".to_owned(), min_score);
    stage
        .options
        .insert("max_candidates".to_owned(), max_candidates);
    settings
}

fn settings_for(
    registry: &PipelineRegistry,
    min_score: f64,
    max_candidates: f64,
) -> PipelineSettings {
    settings_with(
        registry,
        PipelineSettingValue::Number(min_score),
        PipelineSettingValue::Number(max_candidates),
    )
}

fn run_claimed(
    fixture: &Fixture,
    job: &Job,
    min_score: f64,
    max_candidates: f64,
) -> PipelineOutcome {
    let registry = registry();
    let settings = settings_for(&registry, min_score, max_candidates);
    let runner = PipelineRunner::new(Arc::clone(&fixture.db), registry, settings, None, false);
    runner.execute(job).expect("relation pipeline completes")
}

/// Execute the stage directly with a claimed job. Used only for the guards that
/// the runner itself would otherwise catch first (a lost attempt) or that cannot
/// be produced through the queue (a missing subject item).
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
    stage.execute(&mut context)
}

// ---------------------------------------------------------------------------
// assertion helpers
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

fn result_strings(stage: &PipelineStageRun, key: &str) -> Vec<String> {
    stage
        .result
        .get(key)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("result field {key} is an array"))
        .iter()
        .map(|value| {
            value
                .as_str()
                .unwrap_or_else(|| panic!("result field {key} contains a string"))
                .to_owned()
        })
        .collect()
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

fn relation_for(stage: &PipelineStageRun, other: ItemId) -> &Value {
    let other = other.to_string();
    result_relations(stage)
        .into_iter()
        .find(|entry| entry["other_item_id"].as_str() == Some(other.as_str()))
        .unwrap_or_else(|| panic!("a relation summary for {other}"))
}

fn score(entry: &Value) -> f64 {
    entry["score"].as_f64().expect("relation score")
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

fn score_part(entry: &Value, part: &str) -> f64 {
    entry["evidence"]["score_parts"][part]
        .as_f64()
        .expect("score part")
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

fn sorted_ids(ids: &[ItemId]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    ids.sort();
    ids
}

fn other_end(relation: &ItemRelation, item_id: ItemId) -> String {
    if relation.from_item_id == item_id.to_string() {
        relation.to_item_id.clone()
    } else {
        relation.from_item_id.clone()
    }
}

fn pairs(relations: &[ItemRelation]) -> BTreeSet<(String, String)> {
    relations
        .iter()
        .map(|relation| (relation.from_item_id.clone(), relation.to_item_id.clone()))
        .collect()
}

fn sorted_pair(left: ItemId, right: ItemId) -> (String, String) {
    let left = left.to_string();
    let right = right.to_string();
    if left < right {
        (left, right)
    } else {
        (right, left)
    }
}

// ---------------------------------------------------------------------------
// same category / evidence
// ---------------------------------------------------------------------------

#[test]
fn same_category_builds_one_edge_with_explained_evidence() {
    let fixture = Fixture::new();
    let current = item_with("SQLite 索引", Some("技术/数据库"), &["SQLite"]);
    let neighbour = item_with("查询计划", Some("技术/数据库"), &[]);
    let unrelated = item_with("菜谱", Some("生活"), &["烹饪"]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    fixture.insert(&unrelated);

    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.4, 50.0),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    let stage = relation_stage(&snapshot);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("continue"));
    assert_eq!(result_u64(stage, "relation_count"), 1);
    assert_eq!(result_u64(stage, "removed_count"), 0);
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        sorted_ids(&[current.id(), neighbour.id()])
    );

    let entry = relation_for(stage, neighbour.id());
    assert_eq!(shared_category(entry), Some("技术/数据库"));
    assert!(shared_tags(entry).is_empty());
    assert_close(score(entry), 0.4);
    assert_close(score_part(entry, "category"), 0.4);
    assert_close(score_part(entry, "tags"), 0.0);

    let rows = fixture.relations(current.id());
    assert_eq!(rows.len(), 1);
    let relation = &rows[0];
    assert_eq!(relation.kind, "related_to");
    assert_eq!(relation.origin, "pipeline");
    assert_eq!(relation.source_revision, 1);
    assert_eq!(
        (relation.from_item_id.clone(), relation.to_item_id.clone()),
        sorted_pair(current.id(), neighbour.id())
    );
    assert!(relation.from_item_id < relation.to_item_id);
    assert_eq!(
        relation.created_at.timestamp_subsec_nanos() % 1000,
        0,
        "timestamps must cross the boundary as UTC microseconds"
    );
    assert_eq!(relation.created_at, relation.updated_at);
    assert_eq!(
        fixture.relations(neighbour.id())[0].id,
        relation.id,
        "the undirected edge must be readable from both ends"
    );
    assert_eq!(
        relation.evidence["shared_category"].as_str(),
        Some("技术/数据库")
    );
    assert_eq!(fixture.relation_count(), 1);
    assert!(fixture.relations(unrelated.id()).is_empty());
}

// ---------------------------------------------------------------------------
// shared tags: case insensitive, score parts, capped score
// ---------------------------------------------------------------------------

#[test]
fn shared_tags_are_case_insensitive_and_scores_are_capped() {
    let fixture = Fixture::new();
    let current = item_with("并发索引", Some("技术"), &["SQLite", "索引", "并发"]);
    let tags_only = item_with("两个共享标签", None, &["sqlite", "索引"]);
    let category_and_tags = item_with(
        "三个共享标签",
        Some("技术"),
        &["SQLITE", "索引", "并发", "额外"],
    );
    fixture.insert(&current);
    fixture.insert(&tags_only);
    fixture.insert(&category_and_tags);

    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.1, 50.0),
        PipelineOutcome::Completed
    );

    let snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 2);
    let relations = result_relations(stage);
    assert_eq!(relations.len(), 2);
    // Ordered by score DESC.
    assert_eq!(
        relations[0]["other_item_id"].as_str(),
        Some(category_and_tags.id().to_string().as_str())
    );
    assert_eq!(
        relations[1]["other_item_id"].as_str(),
        Some(tags_only.id().to_string().as_str())
    );

    let capped = relation_for(stage, category_and_tags.id());
    assert_eq!(shared_category(capped), Some("技术"));
    assert_eq!(shared_tags(capped), ["SQLite", "索引", "并发"]);
    assert_close(score(capped), 1.0);
    assert_close(score_part(capped, "category"), 0.4);
    assert_close(score_part(capped, "tags"), 0.9);

    let tag_only = relation_for(stage, tags_only.id());
    assert_eq!(shared_category(tag_only), None);
    assert_eq!(shared_tags(tag_only), ["SQLite", "索引"]);
    assert_close(score(tag_only), 0.6);
    assert_close(score_part(tag_only, "category"), 0.0);
    assert_close(score_part(tag_only, "tags"), 0.6);
}

// ---------------------------------------------------------------------------
// threshold and max_candidates
// ---------------------------------------------------------------------------

#[test]
fn min_score_threshold_and_max_candidates_bound_the_edges() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let category_only_b = item_with("b", Some("技术"), &[]);
    let tag_only_c = item_with("c", None, &["rust"]);
    let both_d = item_with("d", Some("技术"), &["rust"]);
    let category_only_e = item_with("e", Some("技术"), &[]);
    let category_only_f = item_with("f", Some("技术"), &[]);
    for item in [
        &current,
        &category_only_b,
        &tag_only_c,
        &both_d,
        &category_only_e,
        &category_only_f,
    ] {
        fixture.insert(item);
    }

    // A threshold above 0.4 keeps only the category + tag candidate (0.7).
    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.5, 50.0),
        PipelineOutcome::Completed
    );
    let threshold_snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&threshold_snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 1);
    assert_eq!(
        result_relations(stage)[0]["other_item_id"].as_str(),
        Some(both_d.id().to_string().as_str())
    );
    assert_eq!(fixture.relations(current.id()).len(), 1);

    // A second rebuild with a low threshold and max_candidates=3 keeps the top
    // score plus the two smallest ids among the three equally scored 0.4 items.
    let second = fixture.claim_with_key(current.id(), "relation-max-candidates");
    assert_eq!(
        run_claimed(&fixture, &second, 0.1, 3.0),
        PipelineOutcome::Completed
    );
    let second_snapshot = fixture.snapshot(&second);
    let second_stage = relation_stage(&second_snapshot);
    assert_eq!(result_u64(second_stage, "relation_count"), 3);
    assert_eq!(result_u64(second_stage, "removed_count"), 1);

    let mut tied = [
        category_only_b.id(),
        category_only_e.id(),
        category_only_f.id(),
    ];
    tied.sort_by_key(ToString::to_string);
    let mut expected: BTreeSet<String> = tied.iter().take(2).map(ToString::to_string).collect();
    expected.insert(both_d.id().to_string());
    let actual: BTreeSet<String> = result_relations(second_stage)
        .iter()
        .map(|entry| {
            entry["other_item_id"]
                .as_str()
                .expect("other item id")
                .to_owned()
        })
        .collect();
    assert_eq!(actual, expected);
    assert!(
        fixture
            .relations(current.id())
            .iter()
            .all(|relation| other_end(relation, current.id()) != tag_only_c.id().to_string()),
        "the 0.3 candidate is below the kept set"
    );
}

// ---------------------------------------------------------------------------
// undirected normalisation
// ---------------------------------------------------------------------------

#[test]
fn reverse_rebuild_keeps_one_normalised_edge_and_no_self_loop() {
    let fixture = Fixture::new();
    let left = item_with("left", Some("技术"), &[]);
    let right = item_with("right", Some("技术"), &[]);
    fixture.insert(&left);
    fixture.insert(&right);

    let left_job = fixture.claim(left.id());
    assert_eq!(
        run_claimed(&fixture, &left_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let expected = sorted_pair(left.id(), right.id());
    let first = fixture.relations(left.id());
    assert_eq!(first.len(), 1);
    assert_eq!(
        (first[0].from_item_id.clone(), first[0].to_item_id.clone()),
        expected
    );

    // The other endpoint's own rebuild deletes the edge (it touches the current
    // item) and recreates exactly one normalised edge, not a reversed twin.
    let right_job = fixture.claim(right.id());
    assert_eq!(
        run_claimed(&fixture, &right_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let rows = fixture.relations(left.id());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].from_item_id.clone(), rows[0].to_item_id.clone()),
        expected
    );
    assert_ne!(rows[0].from_item_id, rows[0].to_item_id);
    assert_eq!(fixture.relation_count(), 1);
    assert_eq!(fixture.self_loop_count(), 0);

    let right_snapshot = fixture.snapshot(&right_job);
    let stage = relation_stage(&right_snapshot);
    assert_eq!(
        result_relations(stage)[0]["other_item_id"].as_str(),
        Some(left.id().to_string().as_str())
    );
}

// ---------------------------------------------------------------------------
// revision change: old edge out, new edge in, affected spans both
// ---------------------------------------------------------------------------

#[test]
fn revision_change_removes_old_edges_and_affects_old_and_new_neighbours() {
    let fixture = Fixture::new();
    let old_neighbour = item_with("old", Some("旧分类"), &["shared"]);
    let new_neighbour = item_with("new", Some("新分类"), &["新标签"]);
    let current = item_with("current", Some("旧分类"), &["shared"]);
    let unrelated_left = item_with("left", Some("无关"), &[]);
    let unrelated_right = item_with("right", Some("无关"), &[]);
    for item in [
        &old_neighbour,
        &new_neighbour,
        &current,
        &unrelated_left,
        &unrelated_right,
    ] {
        fixture.insert(item);
    }

    let first_job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &first_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fixture.relations(current.id()).len(),
        1,
        "the revision 1 rebuild links the old neighbour"
    );

    let unrelated_job = fixture.claim(unrelated_left.id());
    assert_eq!(
        run_claimed(&fixture, &unrelated_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let unrelated_edge = fixture.relations(unrelated_left.id());
    assert_eq!(unrelated_edge.len(), 1);
    let unrelated_relation_id = unrelated_edge[0].id.clone();

    // Revision 2 stops sharing anything with the old neighbour and starts
    // sharing category + tag with the new one.
    let stored = fixture.load(current.id());
    let updated = stored
        .with_current_revision(2)
        .expect("revision 2")
        .with_category(Some("新分类"))
        .expect("category")
        .with_tags(&["新标签".to_owned()])
        .expect("tags");
    fixture.update(&updated);

    let second_job = fixture.claim_with_key(current.id(), "relation-revision-2");
    assert_eq!(second_job.item_revision(), Some(2));
    assert_eq!(
        run_claimed(&fixture, &second_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );

    let second_snapshot = fixture.snapshot(&second_job);
    let stage = relation_stage(&second_snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 1);
    assert_eq!(result_u64(stage, "removed_count"), 1);
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        sorted_ids(&[current.id(), old_neighbour.id(), new_neighbour.id()])
    );

    let current_edges = fixture.relations(current.id());
    assert_eq!(current_edges.len(), 1);
    assert_eq!(
        other_end(&current_edges[0], current.id()),
        new_neighbour.id().to_string()
    );
    assert_eq!(current_edges[0].source_revision, 2);
    assert!(
        fixture
            .relations(old_neighbour.id())
            .iter()
            .all(|relation| other_end(relation, old_neighbour.id()) != current.id().to_string()),
        "the stale old edge must be removed"
    );

    let unrelated_after = fixture.relations(unrelated_left.id());
    assert_eq!(unrelated_after.len(), 1);
    assert_eq!(
        unrelated_after[0].id, unrelated_relation_id,
        "edges that do not touch the current item are untouched"
    );
}

// ---------------------------------------------------------------------------
// stale revision and lost attempt
// ---------------------------------------------------------------------------

#[test]
fn stale_revision_stops_without_touching_existing_edges() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("旧分类"), &["shared"]);
    let neighbour = item_with("neighbour", Some("旧分类"), &["shared"]);
    fixture.insert(&current);
    fixture.insert(&neighbour);

    let first_job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &first_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let before = fixture.relations(current.id());
    assert_eq!(before.len(), 1);

    // Claim a job for revision 1, then move the item on before it runs.
    let stale_job = fixture.claim_with_key(current.id(), "relation-stale");
    assert_eq!(stale_job.item_revision(), Some(1));
    let updated = fixture
        .load(current.id())
        .with_current_revision(2)
        .expect("revision 2")
        .with_category(Some("新分类"))
        .expect("category")
        .with_tags(&["新标签".to_owned()])
        .expect("tags");
    fixture.update(&updated);

    assert_eq!(
        run_claimed(&fixture, &stale_job, 0.4, 50.0),
        PipelineOutcome::Stopped
    );
    let snapshot = fixture.snapshot(&stale_job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("stopped"));
    let stage = relation_stage(&snapshot);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("stop"));
    assert_eq!(
        stage.result.get("outcome").and_then(Value::as_str),
        Some("superseded")
    );
    assert_eq!(
        stage.result.get("reason").and_then(Value::as_str),
        Some("superseded")
    );
    assert_eq!(result_u64(stage, "relation_count"), 0);
    assert_eq!(result_u64(stage, "removed_count"), 0);
    assert!(result_strings(stage, "affected_item_ids").is_empty());
    assert_eq!(
        snapshot
            .logs
            .iter()
            .filter(|log| log.event == "relation_build_superseded")
            .count(),
        1
    );

    let after = fixture.relations(current.id());
    assert_eq!(
        after, before,
        "a superseded revision must not rewrite edges"
    );
    assert_eq!(fixture.relation_count(), 1);
}

#[test]
fn lost_attempt_is_fatal_and_writes_nothing() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &[]);
    let candidate = item_with("candidate", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&candidate);

    let job = fixture.claim(current.id());
    fixture
        .queue
        .fail(
            job.id(),
            "internal_error",
            Some("simulated worker takeover"),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("fail the old attempt");
    let next = fixture.claim_next();
    assert_eq!(next.attempts(), job.attempts() + 1);

    let registry = registry();
    let settings = settings_for(&registry, 0.4, 50.0);
    let failure = execute_stage(&fixture, &job, &settings).expect_err("stale attempt must fail");
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert!(!failure.retryable);
    assert_eq!(fixture.relation_count(), 0);

    // The current attempt still rebuilds normally.
    assert_eq!(
        run_claimed(&fixture, &next, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    assert_eq!(fixture.relations(current.id()).len(), 1);
}

// ---------------------------------------------------------------------------
// secret / deleted candidates and subjects
// ---------------------------------------------------------------------------

#[test]
fn secret_and_deleted_items_are_never_candidates() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let normal = item_with("normal", Some("技术"), &[]);
    let secret =
        item_with("secret", Some("技术"), &["rust"]).with_security_level(SecurityLevel::Secret);
    let deleted = item_with("deleted", Some("技术"), &["rust"]);
    fixture.insert(&current);
    fixture.insert(&normal);
    fixture.insert(&secret);
    fixture.insert(&deleted);
    fixture.update(&deleted.with_deleted_at(Some(Utc::now())));

    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.4, 50.0),
        PipelineOutcome::Completed
    );

    let stage_snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&stage_snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 1);
    let rows = fixture.relations(current.id());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        other_end(&rows[0], current.id()),
        normal.id().to_string(),
        "only the visible, non-secret candidate may be linked"
    );
    assert_eq!(fixture.relation_count(), 1);
}

#[test]
fn secret_deleted_or_missing_subject_is_fatal() {
    let fixture = Fixture::new();
    let secret =
        item_with("secret", Some("技术"), &["rust"]).with_security_level(SecurityLevel::Secret);
    fixture.insert(&secret);
    let secret_job = fixture.claim(secret.id());
    let registry = registry();
    let settings = settings_for(&registry, 0.4, 50.0);
    let runner = PipelineRunner::new(
        Arc::clone(&fixture.db),
        registry.clone(),
        settings.clone(),
        None,
        false,
    );
    let failure = runner
        .execute(&secret_job)
        .expect_err("a secret subject must be fatal");
    assert_eq!(failure.error.code(), ErrorCode::SecretNotSupported);
    assert!(!failure.retryable);

    let deleted = item_with("deleted", Some("技术"), &["rust"]);
    fixture.insert(&deleted);
    let deleted_job = fixture.claim(deleted.id());
    fixture.update(&deleted.with_deleted_at(Some(Utc::now())));
    let failure = runner
        .execute(&deleted_job)
        .expect_err("a soft-deleted subject must be fatal");
    assert_eq!(failure.error.code(), ErrorCode::ItemNotFound);
    assert!(!failure.retryable);

    let missing = ItemId::new_v7();
    let synthetic = Job::new(
        Some(missing),
        JobType::ProcessPipeline,
        &missing.to_string(),
        "relation-missing-subject",
        0,
        3,
        Some(1),
        Utc::now(),
    )
    .expect("synthetic job");
    let failure = execute_stage(&fixture, &synthetic, &settings)
        .expect_err("a missing subject must be fatal");
    assert_eq!(failure.error.code(), ErrorCode::ItemNotFound);
    assert!(!failure.retryable);
    assert_eq!(fixture.relation_count(), 0);
}

// ---------------------------------------------------------------------------
// idempotent rebuild
// ---------------------------------------------------------------------------

#[test]
fn rebuild_is_idempotent_for_the_same_input() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let category_only = item_with("category", Some("技术"), &[]);
    let both = item_with("both", Some("技术"), &["rust"]);
    fixture.insert(&current);
    fixture.insert(&category_only);
    fixture.insert(&both);

    let first_job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &first_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let first_rows = fixture.relations(current.id());
    assert_eq!(first_rows.len(), 2);
    let first_pairs = pairs(&first_rows);
    let first_snapshot = fixture.snapshot(&first_job);
    let first_stage = relation_stage(&first_snapshot);
    let first_affected = result_strings(first_stage, "affected_item_ids");

    let second_job = fixture.claim_with_key(current.id(), "relation-idempotent");
    assert_eq!(
        run_claimed(&fixture, &second_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let second_rows = fixture.relations(current.id());
    assert_eq!(second_rows.len(), 2);
    assert_eq!(pairs(&second_rows), first_pairs);
    assert_eq!(fixture.relation_count(), 2);

    let second_snapshot = fixture.snapshot(&second_job);
    let second_stage = relation_stage(&second_snapshot);
    assert_eq!(result_u64(second_stage, "relation_count"), 2);
    assert_eq!(result_u64(second_stage, "removed_count"), 2);
    assert_eq!(
        result_strings(second_stage, "affected_item_ids"),
        first_affected
    );
}

// ---------------------------------------------------------------------------
// persistence across reopen
// ---------------------------------------------------------------------------

#[test]
fn relations_are_readable_after_reopen() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &["rust"]);
    let neighbour = item_with("neighbour", Some("技术"), &["rust"]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let before = fixture.relations(current.id());
    assert_eq!(before.len(), 1);

    let Fixture {
        _dir,
        path,
        db,
        queue,
    } = fixture;
    drop(db);
    drop(queue);

    let reopened = Db::open(&path).expect("reopen the database");
    let rows = reopened
        .read(|connection| store::relations_for_item(connection, current.id()))
        .expect("read relations after reopen");
    assert_eq!(rows, before);
    assert_eq!(rows[0].created_at, rows[0].updated_at);
    assert_eq!(rows[0].created_at.timestamp_subsec_nanos() % 1000, 0);
    assert!(
        rows[0].evidence.contains_key("shared_category"),
        "evidence must survive as a JSON object"
    );
    assert_eq!(rows[0].evidence["score_parts"]["tags"].as_f64(), Some(0.3));

    let batch = reopened
        .read(|connection| store::relations_for_items(connection, &[current.id(), neighbour.id()]))
        .expect("read batched relations after reopen");
    assert_eq!(batch, rows);

    drop(_dir);
}

// ---------------------------------------------------------------------------
// bounded BFS reader
// ---------------------------------------------------------------------------

#[test]
fn relations_for_items_returns_exactly_the_edges_touching_the_input() {
    let fixture = Fixture::new();
    let a = item_with("a", None, &["a"]);
    let b = item_with("b", None, &["a", "b"]);
    let c = item_with("c", None, &["b"]);
    let d = item_with("d", None, &["d"]);
    let e = item_with("e", None, &["d"]);
    for item in [&a, &b, &c, &d, &e] {
        fixture.insert(item);
    }

    let b_job = fixture.claim(b.id());
    assert_eq!(
        run_claimed(&fixture, &b_job, 0.1, 50.0),
        PipelineOutcome::Completed
    );
    let d_job = fixture.claim(d.id());
    assert_eq!(
        run_claimed(&fixture, &d_job, 0.1, 50.0),
        PipelineOutcome::Completed
    );

    let b_edges = fixture.relations(b.id());
    assert_eq!(b_edges.len(), 2);
    let b_neighbours: BTreeSet<String> = b_edges
        .iter()
        .map(|relation| other_end(relation, b.id()))
        .collect();
    assert_eq!(
        b_neighbours,
        BTreeSet::from([a.id().to_string(), c.id().to_string()])
    );

    let single_via_batch = fixture.relations_for(&[b.id()]);
    assert_eq!(single_via_batch, b_edges);
    assert_eq!(fixture.relations(b.id()), single_via_batch);

    let across = fixture.relations_for(&[a.id(), c.id()]);
    assert_eq!(across.len(), 2);
    assert_eq!(across, b_edges);

    let duplicated = fixture.relations_for(&[a.id(), b.id(), b.id()]);
    assert_eq!(duplicated.len(), 2);
    assert!(
        duplicated.windows(2).all(|pair| pair[0].id != pair[1].id),
        "duplicate inputs must not duplicate edges"
    );

    let all = fixture.relations_for(&[a.id(), c.id(), e.id()]);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|relation| {
        let endpoints = [relation.from_item_id.as_str(), relation.to_item_id.as_str()];
        endpoints.contains(&a.id().to_string().as_str())
            || endpoints.contains(&c.id().to_string().as_str())
            || endpoints.contains(&e.id().to_string().as_str())
    }));

    assert!(fixture.relations_for(&[]).is_empty());
    assert!(
        fixture
            .relations_for(&[b.id()])
            .iter()
            .all(|relation| other_end(relation, b.id()) != d.id().to_string()
                && other_end(relation, b.id()) != e.id().to_string()),
        "the unrelated component must not leak into B's results"
    );
    assert!(
        across.windows(2).all(|pair| {
            (
                pair[0].from_item_id.as_str(),
                pair[0].to_item_id.as_str(),
                pair[0].id.as_str(),
            ) <= (
                pair[1].from_item_id.as_str(),
                pair[1].to_item_id.as_str(),
                pair[1].id.as_str(),
            )
        }),
        "results must be stably ordered"
    );
}

// ---------------------------------------------------------------------------
// transaction rollback
// ---------------------------------------------------------------------------

#[test]
fn rebuild_rolls_back_deleted_edges_when_an_insert_fails() {
    let fixture = Fixture::new();
    let old_neighbour = item_with("old", Some("旧分类"), &[]);
    let new_neighbour = item_with("new", Some("新分类"), &[]);
    let current = item_with("current", Some("旧分类"), &[]);
    fixture.insert(&current);
    fixture.insert(&old_neighbour);
    fixture.insert(&new_neighbour);

    let first_job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &first_job, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let old_rows = fixture.relations(current.id());
    assert_eq!(old_rows.len(), 1);
    let old_relation_id = old_rows[0].id.clone();
    assert_eq!(
        other_end(&old_rows[0], current.id()),
        old_neighbour.id().to_string()
    );

    // Fail the insert after the transaction has already deleted the old edge:
    // the whole unit must roll back, keeping the old adjacency intact.
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute_batch(
                    "CREATE TRIGGER relation_insert_failure BEFORE INSERT ON item_relations
                     BEGIN SELECT RAISE(ABORT, 'injected relation insert failure'); END;",
                )
                .map_err(|error| IwError::storage(format!("create trigger: {error}")))
        })
        .expect("install the failure trigger");

    let stored = fixture.load(current.id());
    let updated = stored
        .with_current_revision(2)
        .expect("revision 2")
        .with_category(Some("新分类"))
        .expect("category");
    fixture.update(&updated);

    let job_registry = registry();
    let job_settings = settings_for(&job_registry, 0.4, 50.0);
    let runner = PipelineRunner::new(
        Arc::clone(&fixture.db),
        job_registry,
        job_settings,
        None,
        false,
    );
    let failed_job = fixture.claim_with_key(current.id(), "relation-rollback");
    let failure = runner
        .execute(&failed_job)
        .expect_err("the injected insert failure must surface");
    assert_eq!(failure.error.code(), ErrorCode::StorageError);
    assert!(failure.retryable, "a storage failure stays retryable");

    let after_failure = fixture.relations(current.id());
    assert_eq!(after_failure.len(), 1);
    assert_eq!(
        after_failure[0].id, old_relation_id,
        "the deleted edge must come back when the transaction rolls back"
    );
    assert_eq!(
        other_end(&after_failure[0], current.id()),
        old_neighbour.id().to_string()
    );
    assert_eq!(fixture.relation_count(), 1);

    // Removing the fault lets the next attempt perform the real rebuild.
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute_batch("DROP TRIGGER relation_insert_failure")
                .map_err(|error| IwError::storage(format!("drop trigger: {error}")))
        })
        .expect("drop the failure trigger");
    let recovered = fixture.claim_with_key(current.id(), "relation-rollback-recovered");
    assert_eq!(
        run_claimed(&fixture, &recovered, 0.4, 50.0),
        PipelineOutcome::Completed
    );
    let recovered_rows = fixture.relations(current.id());
    assert_eq!(recovered_rows.len(), 1);
    assert_eq!(
        other_end(&recovered_rows[0], current.id()),
        new_neighbour.id().to_string()
    );
}

// ---------------------------------------------------------------------------
// no classification and invalid options
// ---------------------------------------------------------------------------

#[test]
fn item_without_category_or_tags_has_no_candidates() {
    let fixture = Fixture::new();
    let current = item_with("unclassified", None, &[]);
    let candidate = item_with("candidate", Some("技术"), &["rust"]);
    fixture.insert(&current);
    fixture.insert(&candidate);

    let job = fixture.claim(current.id());
    assert_eq!(
        run_claimed(&fixture, &job, 0.0, 50.0),
        PipelineOutcome::Completed
    );
    let stage_snapshot = fixture.snapshot(&job);
    let stage = relation_stage(&stage_snapshot);
    assert_eq!(result_u64(stage, "relation_count"), 0);
    assert_eq!(result_u64(stage, "removed_count"), 0);
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        vec![current.id().to_string()]
    );
    assert!(result_relations(stage).is_empty());
    assert_eq!(fixture.relation_count(), 0);
}

#[test]
fn invalid_relation_options_fail_closed() {
    let fixture = Fixture::new();
    let current = item_with("current", Some("技术"), &[]);
    let candidate = item_with("candidate", Some("技术"), &[]);
    fixture.insert(&current);
    fixture.insert(&candidate);
    let job = fixture.claim(current.id());

    let registry = registry();
    let cases = [
        (1.5, 50.0),
        (-0.1, 50.0),
        (f64::NAN, 50.0),
        (0.4, 0.0),
        (0.4, 2.5),
        (0.4, 201.0),
    ];
    for (min_score, max_candidates) in cases {
        let settings = settings_for(&registry, min_score, max_candidates);
        let failure = execute_stage(&fixture, &job, &settings)
            .expect_err("an unvalidated relation option must fail closed");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError);
        assert!(!failure.retryable);
    }
    assert_eq!(fixture.relation_count(), 0);
}
