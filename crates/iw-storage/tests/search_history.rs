use chrono::{Duration, Utc};
use iw_storage::db::Db;
use iw_storage::search_history::{
    clear_entries, delete_entry, list_page, record_instant_click, set_pinned, upsert_agent_search,
    RecordInstantClickParams, SearchHistoryFilters, SearchHistoryKind,
};
use iw_testkit::TempDataDir;

fn open_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
    (dir, db)
}

#[test]
fn instant_click_merges_within_ten_minutes_and_orders_pinned_first() {
    let (_dir, db) = open_db();
    let t0 = Utc::now();
    let filters = SearchHistoryFilters {
        category: Some("财务".to_owned()),
        tags: vec!["预算".to_owned()],
        ..SearchHistoryFilters::default()
    };

    let first = db
        .write(|tx| {
            record_instant_click(
                tx,
                &RecordInstantClickParams {
                    query: "  季度预算  ",
                    search_mode: "hybrid",
                    filters: &filters,
                    clicked_item_id: None,
                    result_count: 5,
                },
                t0,
            )
        })
        .expect("first instant click");

    let second = db
        .write(|tx| {
            record_instant_click(
                tx,
                &RecordInstantClickParams {
                    query: "季度预算",
                    search_mode: "hybrid",
                    filters: &filters,
                    clicked_item_id: None,
                    result_count: 7,
                },
                t0 + Duration::minutes(3),
            )
        })
        .expect("merged instant click");

    assert_eq!(first.id, second.id);
    assert_eq!(second.result_count, 7);
    assert_eq!(second.kind, SearchHistoryKind::InstantClick);

    let older_pinned = db
        .write(|tx| {
            let row = record_instant_click(
                tx,
                &RecordInstantClickParams {
                    query: "架构评审",
                    search_mode: "fts",
                    filters: &SearchHistoryFilters::default(),
                    clicked_item_id: None,
                    result_count: 2,
                },
                t0 - Duration::hours(2),
            )?;
            set_pinned(tx, &row.id, true)
        })
        .expect("pin older");

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list page");
    assert_eq!(page.total, 2);
    assert_eq!(page.entries[0].id, older_pinned.id);
    assert!(page.entries[0].pinned);
    assert_eq!(page.entries[1].id, first.id);

    let filtered = db
        .read(|conn| list_page(conn, Some("预算"), 20, 0))
        .expect("filtered");
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.entries[0].query, "季度预算");
}

#[test]
fn delete_and_clear_remove_owned_agent_sessions_but_keep_pinned_when_requested() {
    let (_dir, db) = open_db();
    let t0 = Utc::now();

    let (agent_pinned, agent_temp) = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO agent_sessions(session_id, title, created_at, updated_at)
                 VALUES ('session-pin', '固定检索', 1000, 1000),
                        ('session-tmp', '临时检索', 2000, 2000)",
                [],
            )
            .map_err(|error| iw_domain::IwError::storage(error.to_string()))?;
            let a = upsert_agent_search(
                tx,
                "session-pin",
                "固定检索",
                "hybrid",
                &SearchHistoryFilters::default(),
                4,
                t0,
            )?;
            let a = set_pinned(tx, &a.id, true)?;
            let b = upsert_agent_search(
                tx,
                "session-tmp",
                "临时检索",
                "hybrid",
                &SearchHistoryFilters::default(),
                3,
                t0 + Duration::seconds(5),
            )?;
            Ok((a, b))
        })
        .expect("seed agent history");

    let cleared = db
        .write(|tx| clear_entries(tx, false))
        .expect("clear unpinned");
    assert_eq!(cleared, 1);

    let remaining = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list remaining");
    assert_eq!(remaining.total, 1);
    assert_eq!(remaining.entries[0].id, agent_pinned.id);

    let session_count: i64 = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
        })
        .expect("count sessions");
    assert_eq!(
        session_count, 1,
        "deleted unpinned entry must cascade-delete its orphaned agent_session"
    );

    let deleted = db
        .write(|tx| delete_entry(tx, &agent_pinned.id))
        .expect("delete pinned");
    assert_eq!(deleted, agent_pinned.id);
    assert_ne!(agent_temp.id, agent_pinned.id);

    let final_sessions: i64 = db
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
                .map_err(|error| iw_domain::IwError::storage(error.to_string()))
        })
        .expect("count sessions after delete");
    assert_eq!(final_sessions, 0);
}
