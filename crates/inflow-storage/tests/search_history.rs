use chrono::{DateTime, Duration, Utc};
use inflow_storage::db::Db;
use inflow_storage::search_history::{
    clear_entries, delete_entry, list_page, record_instant_click, set_pinned, upsert_agent_search,
    RecordInstantClickParams, SearchHistoryFilters, SearchHistoryKind, SearchHistoryRecord,
};
use inflow_testkit::TempDataDir;

/// Canonical item id used as the `clicked_item_id` target.
const CLICKED_ITEM: &str = "00000000-0000-4000-8000-0000000000a1";

fn open_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
    (dir, db)
}

/// Seed the `agent_sessions` row that `search_history.session_id` references.
fn seed_agent_session(db: &Db, session_id: &str) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO agent_sessions(session_id, title, created_at, updated_at)
             VALUES (?1, ?1, 0, 0)",
            rusqlite::params![session_id],
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed agent session");
}

/// Seed the `items` row that `search_history.clicked_item_id` references.
fn seed_clicked_item(db: &Db, item_id: &str) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO items (
                id, title, primary_type, security_level, cloud_policy,
                current_revision, created_at, updated_at
             ) VALUES (?1, '预算条目', 'document', 'normal', 'local_only', 1, 0, 0)",
            rusqlite::params![item_id],
        )
        .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed clicked item");
}

fn budget_filters() -> SearchHistoryFilters {
    SearchHistoryFilters {
        category: Some("财务".to_owned()),
        tags: vec!["预算".to_owned()],
        ..SearchHistoryFilters::default()
    }
}

fn alternate_filters() -> SearchHistoryFilters {
    SearchHistoryFilters {
        category: Some("行政".to_owned()),
        ..SearchHistoryFilters::default()
    }
}

fn instant(
    db: &Db,
    query: &str,
    search_mode: &str,
    filters: &SearchHistoryFilters,
    clicked_item_id: Option<&str>,
    result_count: u64,
    at: DateTime<Utc>,
) -> SearchHistoryRecord {
    db.write(|tx| {
        record_instant_click(
            tx,
            &RecordInstantClickParams {
                query,
                search_mode,
                filters,
                clicked_item_id,
                result_count,
            },
            at,
        )
    })
    .expect("record instant click")
}

fn agent(
    db: &Db,
    session_id: &str,
    query: &str,
    search_mode: &str,
    filters: &SearchHistoryFilters,
    result_count: u64,
    at: DateTime<Utc>,
) -> SearchHistoryRecord {
    db.write(|tx| {
        upsert_agent_search(
            tx,
            session_id,
            query,
            search_mode,
            filters,
            result_count,
            at,
        )
    })
    .expect("upsert agent search")
}

fn find_entry(db: &Db, id: &str) -> SearchHistoryRecord {
    db.read(|conn| list_page(conn, None, 20, 0))
        .expect("list search history")
        .entries
        .into_iter()
        .find(|entry| entry.id == id)
        .expect("history entry present")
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
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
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
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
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
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))
        })
        .expect("count sessions after delete");
    assert_eq!(final_sessions, 0);
}

#[test]
fn instant_click_folds_into_agent_history_and_preserves_kind_and_session() {
    let (_dir, db) = open_db();
    let t0 = inflow_domain::validate::utc_now();
    seed_agent_session(&db, "session-agent");
    seed_clicked_item(&db, CLICKED_ITEM);
    let filters = budget_filters();

    let agent = agent(
        &db,
        "session-agent",
        "  季度预算  ",
        " HYBRID ",
        &filters,
        3,
        t0,
    );
    let pinned = db
        .write(|tx| set_pinned(tx, &agent.id, true))
        .expect("pin agent history");
    assert!(pinned.pinned);

    let merged = instant(
        &db,
        "季度预算   ",
        "Hybrid",
        &filters,
        Some(CLICKED_ITEM),
        9,
        t0 + Duration::minutes(3),
    );

    assert_eq!(merged.id, agent.id, "one turn must keep one history row");
    assert_eq!(merged.kind, SearchHistoryKind::Agent);
    assert_eq!(merged.session_id.as_deref(), Some("session-agent"));
    assert!(merged.pinned, "a click must not unpin the agent row");
    assert_eq!(merged.query, "季度预算");
    assert_eq!(merged.created_at, agent.created_at);
    assert_eq!(merged.updated_at, t0 + Duration::minutes(3));
    assert_eq!(merged.result_count, 9);
    assert_eq!(merged.clicked_item_id.as_deref(), Some(CLICKED_ITEM));

    // COALESCE semantics: a click without a target keeps the stored item.
    let merged_again = instant(
        &db,
        "季度预算",
        "hybrid",
        &filters,
        None,
        11,
        t0 + Duration::minutes(4),
    );
    assert_eq!(merged_again.id, agent.id);
    assert_eq!(merged_again.clicked_item_id.as_deref(), Some(CLICKED_ITEM));
    assert_eq!(merged_again.result_count, 11);

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list history");
    assert_eq!(page.total, 1);
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].id, agent.id);
    assert_eq!(page.entries[0].kind, SearchHistoryKind::Agent);
}

#[test]
fn new_agent_session_adopts_recent_instant_click_history() {
    let (_dir, db) = open_db();
    let t0 = inflow_domain::validate::utc_now();
    seed_agent_session(&db, "session-agent");
    seed_clicked_item(&db, CLICKED_ITEM);
    let filters = budget_filters();

    let clicked = instant(
        &db,
        "季度预算",
        "hybrid",
        &filters,
        Some(CLICKED_ITEM),
        4,
        t0,
    );
    let pinned = db
        .write(|tx| set_pinned(tx, &clicked.id, true))
        .expect("pin instant click");
    assert!(pinned.pinned);

    let adopted = agent(
        &db,
        "session-agent",
        "  季度预算 ",
        " HYBRID ",
        &filters,
        6,
        t0 + Duration::minutes(2),
    );

    assert_eq!(adopted.id, clicked.id, "one turn must occupy one row");
    assert_eq!(adopted.kind, SearchHistoryKind::Agent);
    assert_eq!(adopted.session_id.as_deref(), Some("session-agent"));
    assert_eq!(adopted.query, "季度预算");
    assert_eq!(adopted.search_mode, "hybrid");
    assert_eq!(adopted.filters, filters);
    assert_eq!(adopted.created_at, clicked.created_at);
    assert_eq!(adopted.updated_at, t0 + Duration::minutes(2));
    assert!(adopted.pinned, "a click pin must survive adoption");
    assert_eq!(adopted.clicked_item_id.as_deref(), Some(CLICKED_ITEM));
    assert_eq!(adopted.result_count, 6);

    // Follow-up turns keep the first query/mode/filters/pin; a zero count keeps
    // the stored count while a positive count replaces it.
    let zero_follow_up = agent(
        &db,
        "session-agent",
        "追问：明细",
        "fts",
        &SearchHistoryFilters::default(),
        0,
        t0 + Duration::minutes(4),
    );
    assert_eq!(zero_follow_up.id, adopted.id);
    assert_eq!(zero_follow_up.query, "季度预算");
    assert_eq!(zero_follow_up.search_mode, "hybrid");
    assert_eq!(zero_follow_up.filters, filters);
    assert!(zero_follow_up.pinned);
    assert_eq!(zero_follow_up.result_count, 6);
    assert_eq!(zero_follow_up.updated_at, t0 + Duration::minutes(4));

    let counted_follow_up = agent(
        &db,
        "session-agent",
        "追问：明细",
        "fts",
        &SearchHistoryFilters::default(),
        12,
        t0 + Duration::minutes(5),
    );
    assert_eq!(counted_follow_up.id, adopted.id);
    assert_eq!(counted_follow_up.result_count, 12);

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list history");
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].id, clicked.id);
    assert_eq!(page.entries[0].kind, SearchHistoryKind::Agent);
}

#[test]
fn different_agent_sessions_keep_their_own_rows() {
    let (_dir, db) = open_db();
    let t0 = inflow_domain::validate::utc_now();
    seed_agent_session(&db, "session-a");
    seed_agent_session(&db, "session-b");
    let filters = SearchHistoryFilters::default();

    let first = agent(&db, "session-a", "架构评审", "hybrid", &filters, 2, t0);
    let second = agent(
        &db,
        "session-b",
        "架构评审",
        "hybrid",
        &filters,
        3,
        t0 + Duration::minutes(1),
    );

    assert_ne!(
        first.id, second.id,
        "a new session must never adopt another session's agent row"
    );
    assert_eq!(second.kind, SearchHistoryKind::Agent);
    assert_eq!(second.session_id.as_deref(), Some("session-b"));
    assert_eq!(second.query, "架构评审");

    // A click folds into the newest matching row only; the older session's row
    // keeps its kind, session and timestamp.
    let clicked = instant(
        &db,
        "架构评审",
        "hybrid",
        &filters,
        None,
        5,
        t0 + Duration::minutes(2),
    );
    assert_eq!(
        clicked.id, second.id,
        "the most recently updated matching row wins"
    );
    assert_eq!(clicked.kind, SearchHistoryKind::Agent);
    assert_eq!(clicked.session_id.as_deref(), Some("session-b"));

    let untouched = find_entry(&db, &first.id);
    assert_eq!(untouched.kind, SearchHistoryKind::Agent);
    assert_eq!(untouched.session_id.as_deref(), Some("session-a"));
    assert_eq!(untouched.updated_at, first.updated_at);
    assert_eq!(untouched.result_count, 2);

    // A follow-up in session-a updates its own row and never rebinds session-b's.
    let follow_up = agent(
        &db,
        "session-a",
        "架构评审 补充",
        "fts",
        &filters,
        8,
        t0 + Duration::minutes(3),
    );
    assert_eq!(follow_up.id, first.id);
    assert_eq!(follow_up.query, "架构评审");
    assert_eq!(follow_up.session_id.as_deref(), Some("session-a"));
    assert_eq!(follow_up.result_count, 8);

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list history");
    assert_eq!(page.total, 2);
}

#[test]
fn instant_clicks_outside_window_or_with_different_query_mode_or_filters_insert_new_rows() {
    let (_dir, db) = open_db();
    let t0 = inflow_domain::validate::utc_now();
    let filters = budget_filters();
    let other = alternate_filters();

    let first = instant(&db, "  预算复核 ", "hybrid", &filters, None, 1, t0);
    let outside = instant(
        &db,
        "预算复核",
        "hybrid",
        &filters,
        None,
        2,
        t0 + Duration::minutes(11),
    );
    assert_ne!(
        outside.id, first.id,
        "a row updated outside the 10-minute window must not merge"
    );

    let other_mode = instant(
        &db,
        "预算复核",
        "fts",
        &filters,
        None,
        3,
        t0 + Duration::minutes(12),
    );
    assert_ne!(other_mode.id, outside.id, "a different mode must not merge");

    let other_filters = instant(
        &db,
        "预算复核",
        "fts",
        &other,
        None,
        4,
        t0 + Duration::minutes(12),
    );
    assert_ne!(
        other_filters.id, other_mode.id,
        "different filters must not merge"
    );

    let other_query = instant(
        &db,
        "预算复核 明细",
        "fts",
        &other,
        None,
        5,
        t0 + Duration::minutes(12),
    );
    assert_ne!(
        other_query.id, other_filters.id,
        "a different query must not merge"
    );

    let repeat = instant(
        &db,
        "预算复核",
        "fts",
        &filters,
        None,
        6,
        t0 + Duration::minutes(13),
    );
    assert_eq!(
        repeat.id, other_mode.id,
        "an identical in-window search still merges"
    );
    assert_eq!(repeat.result_count, 6);

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list history");
    assert_eq!(page.total, 5);
}

#[test]
fn agent_adoption_only_takes_a_window_matching_instant_click_row() {
    let (_dir, db) = open_db();
    let t0 = inflow_domain::validate::utc_now();
    seed_agent_session(&db, "session-outside-window");
    seed_agent_session(&db, "session-other-mode");
    seed_agent_session(&db, "session-other-filters");
    seed_agent_session(&db, "session-adopts");
    let filters = budget_filters();
    let other = alternate_filters();

    let stale = instant(
        &db,
        "陈年预算",
        "vector",
        &filters,
        None,
        1,
        t0 - Duration::minutes(30),
    );
    let mode_source = instant(
        &db,
        "模式预算",
        "fts",
        &filters,
        None,
        2,
        t0 - Duration::minutes(1),
    );
    let filter_source = instant(
        &db,
        "过滤预算",
        "hybrid",
        &other,
        None,
        3,
        t0 - Duration::minutes(1),
    );

    let outside = agent(
        &db,
        "session-outside-window",
        "陈年预算",
        "vector",
        &filters,
        2,
        t0,
    );
    assert_ne!(
        outside.id, stale.id,
        "adoption must respect the 10-minute window"
    );
    assert_eq!(outside.kind, SearchHistoryKind::Agent);
    let stale_after = find_entry(&db, &stale.id);
    assert_eq!(stale_after.kind, SearchHistoryKind::InstantClick);
    assert_eq!(stale_after.session_id, None);
    assert_eq!(stale_after.updated_at, stale.updated_at);

    let wrong_mode = agent(
        &db,
        "session-other-mode",
        "模式预算",
        "hybrid",
        &filters,
        4,
        t0,
    );
    assert_ne!(
        wrong_mode.id, mode_source.id,
        "a different mode must not adopt"
    );
    assert_eq!(
        find_entry(&db, &mode_source.id).kind,
        SearchHistoryKind::InstantClick
    );

    let wrong_filters = agent(
        &db,
        "session-other-filters",
        "过滤预算",
        "hybrid",
        &filters,
        5,
        t0,
    );
    assert_ne!(
        wrong_filters.id, filter_source.id,
        "different filters must not adopt"
    );
    assert_eq!(
        find_entry(&db, &filter_source.id).kind,
        SearchHistoryKind::InstantClick
    );

    let adopted = agent(&db, "session-adopts", "模式预算", "fts", &filters, 6, t0);
    assert_eq!(
        adopted.id, mode_source.id,
        "an identical in-window instant click is adopted"
    );
    assert_eq!(adopted.kind, SearchHistoryKind::Agent);
    assert_eq!(adopted.session_id.as_deref(), Some("session-adopts"));
    assert_eq!(adopted.result_count, 6);
    assert_eq!(adopted.updated_at, t0);

    let page = db
        .read(|conn| list_page(conn, None, 20, 0))
        .expect("list history");
    assert_eq!(page.total, 6);
}
