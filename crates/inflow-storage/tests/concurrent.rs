//! Multi-process write test: WAL + `BEGIN IMMEDIATE` + `busy_timeout` must let
//! several processes write the same database without losing rows (plan §4.1, §9.2).

use std::process::Command;
use std::time::{Duration, Instant};

use inflow_storage::db::Db;

const CHILD_ENV: &str = "IW_CONCURRENT_DB";
const CHILD_ROWS_ENV: &str = "IW_CONCURRENT_ROWS";

fn insert_rows(db: &Db, count: u32, tag: &str) -> inflow_domain::Result<()> {
    for index in 0..count {
        let item = inflow_domain::models::Item::new(
            inflow_domain::ids::ItemId::new_v7(),
            &format!("{tag}-{index}"),
        )?;
        db.write(|transaction| {
            transaction
                .execute(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    rusqlite::params![
                        item.id().to_string(),
                        item.title(),
                        item.primary_type().as_str(),
                        item.security_level().as_str(),
                        item.cloud_policy().as_str(),
                        item.current_revision(),
                        inflow_storage::db::ts_to_micros(item.created_at()),
                        inflow_storage::db::ts_to_micros(item.updated_at()),
                    ],
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            Ok(())
        })?;
        // Hold the connection a moment so the children genuinely overlap.
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

/// Runs inside a child process: every parent spawn passes `CHILD_ENV`.
fn run_child_if_requested() -> bool {
    let Ok(path) = std::env::var(CHILD_ENV) else {
        return false;
    };
    let tag = std::env::var("IW_CONCURRENT_TAG").unwrap_or_else(|_| "child".to_owned());
    let rows: u32 = std::env::var(CHILD_ROWS_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(5);
    let db = Db::open(&path).expect("child opens the database");
    insert_rows(&db, rows, &tag).expect("child writes rows");
    true
}

#[test]
fn multiprocess_writers_serialise_without_losing_rows() {
    if run_child_if_requested() {
        return;
    }

    let dir = inflow_testkit::TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    // Create the schema once so the children only write.
    drop(Db::open(&path).expect("parent creates the schema"));

    let exe = std::env::current_exe().expect("test binary path");
    let rows_per_child = 5u32;
    let children = 3;
    let started = Instant::now();
    let mut handles = Vec::new();
    for index in 0..children {
        let mut command = Command::new(&exe);
        command
            .arg("--exact")
            .arg("multiprocess_writers_serialise_without_losing_rows")
            .arg("--test-threads=1")
            .env(CHILD_ENV, &path)
            .env(CHILD_ROWS_ENV, rows_per_child.to_string())
            .env("IW_CONCURRENT_TAG", format!("child{index}"));
        handles.push(command.spawn().expect("spawn writer process"));
    }
    for mut handle in handles {
        let status = handle.wait().expect("wait for writer process");
        assert!(status.success(), "writer process failed: {status:?}");
    }
    let elapsed = started.elapsed();

    let db = Db::open(&path).expect("parent reopens");
    let count: i64 = db
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count rows");
    assert_eq!(
        count,
        i64::from(rows_per_child * children as u32),
        "every concurrent write must be durable"
    );
    assert!(
        db.integrity_check().expect("integrity").is_empty(),
        "concurrent writers must not corrupt the database"
    );
    assert!(db.foreign_key_violations().expect("fk").is_empty());
    assert!(
        elapsed < Duration::from_secs(60),
        "writers took too long ({elapsed:?}); busy_timeout may be misconfigured"
    );
}
