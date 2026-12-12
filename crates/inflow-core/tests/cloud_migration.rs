//! Cloud-default acceptance tests: new captures, the one-time migration and the
//! stored pipeline settings.
//!
//! Every test opens a real `IwCore` over a throw-away data directory and uses
//! the real SQLite/queue/worker paths. The migration marker is deleted through a
//! second storage handle to simulate a library that predates the new default.

use inflow_core::dto::{CaptureFileInput, CaptureTextInput, CaptureUrlInput};
use inflow_core::IwCore;
use inflow_domain::enums::{CloudPolicy, ItemType, JobStatus, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::models::Item;
use inflow_domain::validate::utc_now;
use inflow_domain::IwError;
use inflow_pipeline::contracts::PipelineSettingValue;
use inflow_pipeline::registry::builtin_definitions;
use inflow_pipeline::settings::{default_settings, load_settings, save_settings};
use inflow_storage::db::{read_metadata, Db};
use inflow_storage::repositories::{get_item, insert_item, update_item};
use inflow_testkit::TempDataDir;

/// The marker key the production migration uses (kept private on purpose).
const MARKER_KEY: &str = "cloud_policy_default_v1";
const JOB_KEY_PREFIX: &str = "process_pipeline:cloud-migrate-v1:";

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a storage handle")
}

fn text_input(text: &str) -> CaptureTextInput {
    CaptureTextInput {
        text: text.to_owned(),
        title: None,
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    }
}

fn delete_marker(dir: &TempDataDir) {
    let db = storage_db(dir);
    db.write(|transaction| {
        transaction
            .execute("DELETE FROM app_metadata WHERE key = ?1", [MARKER_KEY])
            .map(|_| ())
            .map_err(|error| IwError::storage(format!("delete the migration marker: {error}")))
    })
    .expect("delete the migration marker");
}

fn marker(dir: &TempDataDir) -> Option<String> {
    let db = storage_db(dir);
    db.read(|connection| read_metadata(connection, MARKER_KEY))
        .expect("read the migration marker")
}

fn migration_jobs(dir: &TempDataDir) -> Vec<(String, String, String)> {
    let db = storage_db(dir);
    db.read(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT item_id, status, idempotency_key FROM jobs
                 WHERE idempotency_key LIKE 'process_pipeline:cloud-migrate-v1:%'
                 ORDER BY created_at ASC",
            )
            .map_err(|error| IwError::storage(format!("prepare migration jobs: {error}")))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| IwError::storage(format!("read migration jobs: {error}")))?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row.map_err(|error| IwError::storage(format!("read a job row: {error}")))?);
        }
        Ok(jobs)
    })
    .expect("read the migration jobs")
}

fn item_cloud_policy(dir: &TempDataDir, id: &str) -> CloudPolicy {
    let db = storage_db(dir);
    let item_id = ItemId::parse(id, "item_id").expect("item id");
    db.read(|connection| get_item(connection, item_id, true))
        .expect("read the item")
        .expect("the item exists")
        .cloud_policy()
}

// ---------------------------------------------------------------------------
// Normal captures default to cloud_allowed; explicit local_only opts out
// ---------------------------------------------------------------------------

#[test]
fn every_capture_entry_point_defaults_to_cloud_allowed() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // Text without an explicit policy.
    let text = core
        .capture_text(text_input("默认云策略的文本"))
        .expect("capture the text")
        .item;
    assert_eq!(text.cloud_policy, CloudPolicy::CloudAllowed);
    let loaded = core
        .get_item(&text.id)
        .expect("get the text")
        .expect("text");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);

    // URL without an explicit policy.
    let url = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/cloud/default".to_owned(),
            ..CaptureUrlInput::default()
        })
        .expect("capture the URL")
        .item;
    assert_eq!(url.cloud_policy, CloudPolicy::CloudAllowed);
    let loaded = core.get_item(&url.id).expect("get the URL").expect("url");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);

    // File without an explicit policy.
    let path = dir.join("cloud-default.txt");
    std::fs::write(&path, b"file cloud default").expect("write the fixture file");
    let file = core
        .capture_file(CaptureFileInput::new(path.to_string_lossy().into_owned()))
        .expect("capture the file")
        .item;
    assert_eq!(file.cloud_policy, CloudPolicy::CloudAllowed);
    let loaded = core
        .get_item(&file.id)
        .expect("get the file")
        .expect("file");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);

    // An explicit local_only still opts every entry point out of cloud routing.
    let mut local_text = text_input("显式本地文本");
    local_text.cloud_policy = Some(CloudPolicy::LocalOnly);
    let text = core
        .capture_text(local_text)
        .expect("capture the local text")
        .item;
    assert_eq!(text.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&text.id)
            .expect("get the local text")
            .expect("text")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );

    let url = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/cloud/local".to_owned(),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..CaptureUrlInput::default()
        })
        .expect("capture the local URL")
        .item;
    assert_eq!(url.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&url.id)
            .expect("get the local URL")
            .expect("url")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );

    let path = dir.join("cloud-local.txt");
    std::fs::write(&path, b"file local policy").expect("write the second fixture file");
    let file = core
        .capture_file(CaptureFileInput {
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..CaptureFileInput::new(path.to_string_lossy().into_owned())
        })
        .expect("capture the local file")
        .item;
    assert_eq!(file.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&file.id)
            .expect("get the local file")
            .expect("file")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );
}

// ---------------------------------------------------------------------------
// One-time migration
// ---------------------------------------------------------------------------

#[test]
fn the_first_open_of_an_empty_library_writes_the_marker() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    drop(core);

    assert_eq!(marker(&dir).as_deref(), Some("done"));
    assert!(
        migration_jobs(&dir).is_empty(),
        "an empty library has nothing to migrate"
    );
}

#[test]
fn the_migration_rewrites_local_items_and_enqueues_one_pipeline_pass() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let mut input = text_input("迁移前只允许本地处理。");
    input.cloud_policy = Some(CloudPolicy::LocalOnly);
    let captured = core
        .capture_text(input)
        .expect("capture the local note")
        .item;
    assert_eq!(captured.cloud_policy, CloudPolicy::LocalOnly);

    // The capture pipeline finishes under the old policy first.
    let processed = core.process_jobs(usize::MAX).expect("initial worker pass");
    assert!(processed
        .iter()
        .any(|job| job.job_type() == inflow_domain::enums::JobType::ProcessPipeline));
    assert!(processed
        .iter()
        .all(|job| job.status() == JobStatus::Succeeded));
    assert!(
        migration_jobs(&dir).is_empty(),
        "no migration job exists while the marker is set"
    );

    // Simulate a library captured before the cloud default moved.
    delete_marker(&dir);
    drop(core);
    let core = open_core(&dir);

    let loaded = core
        .get_item(&captured.id)
        .expect("get the migrated item")
        .expect("the item exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(loaded.revision, 1, "routing is not a metadata revision");
    assert_eq!(loaded.created_at, captured.created_at);
    assert_eq!(marker(&dir).as_deref(), Some("done"));

    let jobs = migration_jobs(&dir);
    assert_eq!(jobs.len(), 1, "one fresh pipeline pass: {jobs:?}");
    assert_eq!(jobs[0].0, captured.id);
    assert_eq!(jobs[0].1, "queued");
    assert_eq!(jobs[0].2, format!("{JOB_KEY_PREFIX}{}", captured.id));

    // Reopening again must not add a second migration job.
    drop(core);
    let reopened = open_core(&dir);
    assert_eq!(
        migration_jobs(&dir).len(),
        1,
        "the marker makes the migration run exactly once"
    );
    assert_eq!(
        reopened
            .get_item(&captured.id)
            .expect("get after the second open")
            .expect("item")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );
}

#[test]
fn the_migration_skips_items_with_an_active_pipeline_job() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let mut input = text_input("仍在排队的本地条目");
    input.cloud_policy = Some(CloudPolicy::LocalOnly);
    let captured = core
        .capture_text(input)
        .expect("capture the local note")
        .item;
    // The capture's own pipeline job is still queued at this point.

    delete_marker(&dir);
    drop(core);
    let core = open_core(&dir);

    assert_eq!(
        core.get_item(&captured.id)
            .expect("get the migrated item")
            .expect("the item exists")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );
    assert!(
        migration_jobs(&dir).is_empty(),
        "an active pipeline job will run under the new defaults by itself"
    );
    let page = core
        .list_jobs(None, Some(&captured.id), 50, 0)
        .expect("list the item jobs");
    let pipeline_jobs = page["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .filter(|job| job["type"] == "process_pipeline")
        .count();
    assert_eq!(pipeline_jobs, 1, "the queued capture job is not duplicated");
}

#[test]
fn the_migration_skips_secret_cloud_allowed_and_deleted_items() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    drop(core);

    let now = utc_now();
    let secret = Item::from_parts(
        ItemId::new_v7(),
        "secret local item",
        ItemType::Note,
        SecurityLevel::Secret,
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
    .expect("build the secret item");
    let allowed = Item::from_parts(
        ItemId::new_v7(),
        "already cloud item",
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("build the cloud-allowed item");
    let deleted = Item::from_parts(
        ItemId::new_v7(),
        "deleted local item",
        ItemType::Note,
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
    .expect("build the deleted item");

    let db = storage_db(&dir);
    db.write(|transaction| {
        insert_item(transaction, &secret)?;
        insert_item(transaction, &allowed)?;
        insert_item(transaction, &deleted)?;
        let soft_deleted = deleted.clone().with_deleted_at(Some(now));
        update_item(transaction, &soft_deleted)?;
        Ok(())
    })
    .expect("seed the items");
    drop(db);

    delete_marker(&dir);
    let core = open_core(&dir);
    assert_eq!(marker(&dir).as_deref(), Some("done"));
    assert!(
        migration_jobs(&dir).is_empty(),
        "no skipped item is enqueued"
    );

    assert_eq!(
        item_cloud_policy(&dir, &secret.id().to_string()),
        CloudPolicy::LocalOnly,
        "secret content is never widened"
    );
    assert_eq!(
        item_cloud_policy(&dir, &allowed.id().to_string()),
        CloudPolicy::CloudAllowed
    );
    assert_eq!(
        item_cloud_policy(&dir, &deleted.id().to_string()),
        CloudPolicy::LocalOnly,
        "a soft-deleted item stays untouched"
    );

    // Only the soft-deleted row is hidden from the normal read; the migration
    // must not resurrect it by touching it.
    assert!(core
        .get_item(&deleted.id().to_string())
        .expect("get the deleted item")
        .is_none());
}

// ---------------------------------------------------------------------------
// Stored pipeline settings
// ---------------------------------------------------------------------------

#[test]
fn the_migration_widens_stored_pipeline_settings_and_keeps_the_rest() {
    let dir = TempDataDir::new();
    let definitions = builtin_definitions();
    let db = storage_db(&dir);
    let mut stored = default_settings(&definitions);
    stored.enabled = true;
    for stage in &mut stored.stages {
        match stage.id.as_str() {
            "semantic_classification" => {
                stage
                    .options
                    .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(false));
                stage
                    .options
                    .insert("max_tags".to_owned(), PipelineSettingValue::Number(5.0));
            }
            "narrative_update" => {
                stage
                    .options
                    .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(false));
                stage.enabled = false;
            }
            _ => {}
        }
    }
    save_settings(&db, &stored, &definitions).expect("save the old settings");
    drop(db);

    let core = open_core(&dir);
    drop(core);

    let db = storage_db(&dir);
    let loaded = load_settings(&db, &definitions).expect("load the migrated settings");
    assert!(loaded.enabled, "the global switch stays on");
    let classification = loaded
        .stages
        .iter()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification stage");
    assert_eq!(
        classification.options["allow_cloud"],
        PipelineSettingValue::Bool(true)
    );
    assert_eq!(
        classification.options["max_tags"],
        PipelineSettingValue::Number(5.0),
        "other options are preserved"
    );
    let narrative = loaded
        .stages
        .iter()
        .find(|stage| stage.id == "narrative_update")
        .expect("narrative stage");
    assert_eq!(
        narrative.options["allow_cloud"],
        PipelineSettingValue::Bool(true)
    );
    assert!(!narrative.enabled, "the stage switch is preserved");
}

#[test]
fn the_migration_leaves_corrupt_pipeline_settings_fail_closed() {
    let dir = TempDataDir::new();
    let definitions = builtin_definitions();
    let corrupt = "{not valid pipeline settings";
    {
        let db = storage_db(&dir);
        db.write(|transaction| {
            transaction
                .execute(
                    "INSERT INTO app_metadata(key, value) VALUES ('pipeline_settings', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [corrupt],
                )
                .map(|_| ())
                .map_err(|error| IwError::storage(format!("seed corrupt settings: {error}")))
        })
        .expect("seed the corrupt settings");
    }

    let core = open_core(&dir);
    drop(core);

    // The payload is not overwritten with permissive defaults.
    let db = storage_db(&dir);
    let raw = db
        .read(|connection| read_metadata(connection, "pipeline_settings"))
        .expect("read the stored settings")
        .expect("the corrupt row still exists");
    assert_eq!(raw, corrupt);
    let loaded = load_settings(&db, &definitions).expect("load the corrupt settings");
    assert!(!loaded.enabled, "corrupt settings stay fail-closed");
    assert!(loaded.stages.iter().all(|stage| !stage.enabled));
    assert_eq!(marker(&dir).as_deref(), Some("done"));
}
