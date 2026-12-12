//! Standalone-narrative backfill tests: items that settled without a narrative
//! get one pipeline pass after the new single-item behavior ships.

use inflow_core::dto::CaptureTextInput;
use inflow_core::IwCore;
use inflow_domain::validate::utc_now;
use inflow_domain::IwError;
use inflow_pipeline::contracts::Narrative;
use inflow_pipeline::store::insert_narrative;
use inflow_storage::db::{read_metadata, Db};
use inflow_testkit::TempDataDir;

const MARKER_KEY: &str = "standalone_narrative_backfill_v1";
const JOB_KEY_PREFIX: &str = "process_pipeline:standalone-narrative-v1:";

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
            .map_err(|error| IwError::storage(format!("delete the backfill marker: {error}")))
    })
    .expect("delete the backfill marker");
}

fn marker(dir: &TempDataDir) -> Option<String> {
    let db = storage_db(dir);
    db.read(|connection| read_metadata(connection, MARKER_KEY))
        .expect("read the backfill marker")
}

fn backfill_jobs(dir: &TempDataDir) -> Vec<(String, String, String)> {
    let db = storage_db(dir);
    db.read(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT item_id, status, idempotency_key FROM jobs
                 WHERE idempotency_key LIKE 'process_pipeline:standalone-narrative-v1:%'
                 ORDER BY created_at ASC",
            )
            .map_err(|error| IwError::storage(format!("prepare backfill jobs: {error}")))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| IwError::storage(format!("read backfill jobs: {error}")))?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row.map_err(|error| IwError::storage(format!("read a job row: {error}")))?);
        }
        Ok(jobs)
    })
    .expect("read the backfill jobs")
}

#[test]
fn items_without_narratives_get_one_backfill_job_and_the_marker_is_idempotent() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item = core
        .capture_text(text_input("孤立条目的叙事回填"))
        .expect("capture the note")
        .item;
    core.process_jobs(usize::MAX).expect("process the capture");

    // The first open only marked the empty library; simulate the pre-backfill
    // settled library by removing the marker and reopening.
    drop(core);
    delete_marker(&dir);
    let core = open_core(&dir);
    drop(core);

    assert_eq!(marker(&dir).as_deref(), Some("done"));
    let jobs = backfill_jobs(&dir);
    assert_eq!(jobs.len(), 1, "one pass per item without a narrative");
    assert_eq!(jobs[0].0, item.id);
    assert_eq!(jobs[0].1, "queued");
    assert_eq!(jobs[0].2, format!("{JOB_KEY_PREFIX}{}", item.id));

    // A second open must not enqueue the same work again.
    let core = open_core(&dir);
    drop(core);
    assert_eq!(backfill_jobs(&dir).len(), 1);
}

#[test]
fn items_already_in_a_narrative_are_not_backfilled() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item = core
        .capture_text(text_input("已有叙事的条目不回填"))
        .expect("capture the note")
        .item;
    core.process_jobs(usize::MAX).expect("process the capture");
    drop(core);

    let now = utc_now();
    let db = storage_db(&dir);
    db.write(|transaction| {
        insert_narrative(
            transaction,
            &Narrative {
                id: "01a23000-0000-7000-8000-000000000001".to_owned(),
                title: "已存在的叙事".to_owned(),
                purpose_key: "existing".to_owned(),
                purpose: "验证已有叙事不会被回填".to_owned(),
                summary: "已有叙事".to_owned(),
                status: "active".to_owned(),
                origin: "agent".to_owned(),
                algorithm_version: 1,
                revision: 1,
                item_ids: vec![item.id.clone()],
                created_at: now,
                updated_at: now,
            },
        )
    })
    .expect("insert the narrative");

    delete_marker(&dir);
    let core = open_core(&dir);
    drop(core);

    assert_eq!(marker(&dir).as_deref(), Some("done"));
    assert!(
        backfill_jobs(&dir).is_empty(),
        "an item that already belongs to a narrative must not be re-queued"
    );
}
