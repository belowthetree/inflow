//! Behavioural tests for persisted Agent history against a real database.
//!
//! Every test opens a real [`Db`] under [`inflow_testkit::TempDataDir`]; the schema
//! is the production one (no fakes, no temporary tables). Covered contract
//! points (review-round-14 §2.3 / T4, agent-history-design.md): session
//! creation and first-title retention, sequence allocation and `updated_at`
//! refresh, role/sequence/id uniqueness, CJK-safe title clipping, citation JSON
//! round trip and corruption, list ordering/pagination/tie-break, read-only
//! detail loading, unknown sessions, UTC-microsecond storage with RFC 3339
//! output, streaming start/finish composition (including best-effort failure),
//! restart survival and the fact that history never enters retrieval tables.

use std::sync::Arc;
use std::thread;

use chrono::{DateTime, Duration, Utc};
use inflow_agent::{
    append_message, ensure_session, finish_streaming_history, format_timestamp, get_session,
    list_sessions, list_sessions_page, normalize_session_id, start_streaming_history,
    truncate_title, AgentMessageFields, AgentMessageRole, AgentTurn, DEFAULT_SESSION_LIMIT,
    MAX_SESSION_ID_LENGTH, MAX_SESSION_LIMIT, MAX_SESSION_TITLE_LENGTH,
};
use inflow_domain::models::JsonMap;
use inflow_domain::ErrorCode;
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

const QUESTION: &str = "项目预算由谁确认？";

// ----------------------------------------------------------------------
// fixture and helpers
// ----------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    db: Db,
}

fn fixture() -> Fixture {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open fresh database");
    Fixture { _dir: dir, db }
}

fn moment(second: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + second, 0).expect("valid timestamp")
}

fn citation() -> JsonMap {
    let mut object = JsonMap::new();
    object.insert("index".to_owned(), json!(1));
    object.insert(
        "item_id".to_owned(),
        json!("123e4567-e89b-42d3-a456-426614174000"),
    );
    object.insert(
        "document_id".to_owned(),
        json!("123e4567-e89b-42d3-a456-426614174001"),
    );
    object.insert(
        "chunk_id".to_owned(),
        json!("123e4567-e89b-42d3-a456-426614174002"),
    );
    object.insert("title".to_owned(), json!("预算"));
    object.insert("source_locator".to_owned(), Value::Null);
    object.insert("snippet".to_owned(), json!("项目预算由财务部门确认"));
    object
}

fn count(db: &Db, table: &str) -> i64 {
    db.read(|connection| {
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|error| db.map_error("count test rows", &error))
    })
    .expect("count")
}

fn raw_session_timestamps(db: &Db, session_id: &str) -> (i64, i64) {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT created_at, updated_at FROM agent_sessions WHERE session_id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| db.map_error("read session timestamps", &error))
    })
    .expect("timestamps")
}

fn write_session_and_turn(
    db: &Db,
    session_id: &str,
    title: &str,
    role: AgentMessageRole,
    content: &str,
    fields: &AgentMessageFields<'_>,
    now: DateTime<Utc>,
) {
    db.write(|transaction| {
        ensure_session(transaction, session_id, title, now)?;
        append_message(transaction, session_id, role, content, fields, now)?;
        Ok(())
    })
    .expect("write session and turn");
}

// ----------------------------------------------------------------------
// schema presence and repository writes
// ----------------------------------------------------------------------

#[test]
fn fresh_database_exposes_the_existing_history_tables() {
    let fixture = fixture();
    let (tables, sessions, messages) = fixture
        .db
        .read(|connection| {
            let count_tables: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                     AND name IN ('agent_sessions', 'agent_messages')",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| fixture.db.map_error("inspect schema", &error))?;
            let sessions: i64 = connection
                .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
                .map_err(|error| fixture.db.map_error("count sessions", &error))?;
            let messages: i64 = connection
                .query_row("SELECT COUNT(*) FROM agent_messages", [], |row| row.get(0))
                .map_err(|error| fixture.db.map_error("count messages", &error))?;
            Ok((count_tables, sessions, messages))
        })
        .expect("inspect database");
    assert_eq!(tables, 2);
    assert_eq!(sessions, 0);
    assert_eq!(messages, 0);
}

#[test]
fn ensure_session_keeps_the_first_title_and_timestamp() {
    let fixture = fixture();
    let first = fixture
        .db
        .write(|transaction| ensure_session(transaction, "session-one", "第一个问题", moment(0)))
        .expect("first session");
    let second = fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-one", "完全不同的问题", moment(5))
        })
        .expect("second ensure");

    assert_eq!(first.title, "第一个问题");
    assert_eq!(second.title, "第一个问题");
    assert_eq!(second.created_at, first.created_at);
    assert_eq!(second.updated_at, first.updated_at);
    assert_eq!(first.message_count, 0);
    assert_eq!(first.created_at, moment(0));
    assert_eq!(first.updated_at, moment(0));
    assert_eq!(count(&fixture.db, "agent_sessions"), 1);
}

#[test]
fn append_message_allocates_sequence_and_updates_the_session() {
    let fixture = fixture();
    let citations = vec![citation()];
    let agent_fields = AgentMessageFields::new()
        .with_status("answered")
        .with_mode("deterministic")
        .with_steps(2)
        .with_citations(&citations);
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-seq", "问题", moment(0))?;
            append_message(
                transaction,
                "session-seq",
                AgentMessageRole::User,
                "问题",
                &AgentMessageFields::default(),
                moment(0),
            )?;
            append_message(
                transaction,
                "session-seq",
                AgentMessageRole::Agent,
                "回答",
                &agent_fields,
                moment(1),
            )?;
            append_message(
                transaction,
                "session-seq",
                AgentMessageRole::User,
                "追问",
                &AgentMessageFields::default(),
                moment(2),
            )?;
            Ok(())
        })
        .expect("append three turns");

    let sequences = fixture
        .db
        .read(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT sequence, role FROM agent_messages \
                     WHERE session_id = ?1 ORDER BY sequence",
                )
                .map_err(|error| fixture.db.map_error("prepare sequences", &error))?;
            let rows = statement
                .query_map(["session-seq"], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| fixture.db.map_error("read sequences", &error))?;
            let mut values = Vec::new();
            for row in rows {
                values.push(row.map_err(|error| fixture.db.map_error("read sequence", &error))?);
            }
            Ok(values)
        })
        .expect("read sequences");
    assert_eq!(
        sequences,
        vec![
            (1, "user".to_owned()),
            (2, "agent".to_owned()),
            (3, "user".to_owned()),
        ]
    );
    let (created_at, updated_at) = raw_session_timestamps(&fixture.db, "session-seq");
    assert_eq!(created_at, ts_to_micros(moment(0)));
    assert_eq!(updated_at, ts_to_micros(moment(2)));

    let detail = fixture
        .db
        .read(|connection| get_session(connection, "session-seq"))
        .expect("detail");
    assert_eq!(detail.messages.len(), 3);
    assert_eq!(detail.messages[1].status.as_deref(), Some("answered"));
    assert_eq!(detail.messages[1].mode.as_deref(), Some("deterministic"));
    assert_eq!(detail.messages[1].steps, Some(2));
    assert_eq!(detail.messages[1].citations, citations);
    assert_eq!(detail.updated_at, moment(2));
}

#[test]
fn append_message_rejects_an_unknown_session() {
    let fixture = fixture();
    let error = fixture
        .db
        .write(|transaction| {
            append_message(
                transaction,
                "session-missing",
                AgentMessageRole::User,
                "q",
                &AgentMessageFields::default(),
                moment(0),
            )
        })
        .expect_err("unknown session");
    assert_eq!(error.code(), ErrorCode::AgentSessionNotFound);
    assert_eq!(
        error.details().get("session_id").and_then(Value::as_str),
        Some("session-missing")
    );
    assert_eq!(count(&fixture.db, "agent_messages"), 0);
}

#[test]
fn invalid_input_is_rejected_before_any_sql_runs() {
    let fixture = fixture();
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-bad", "q", moment(0))?;
            for empty in ["", "   ", "\n"] {
                let error = ensure_session(transaction, "session-bad", empty, moment(0))
                    .expect_err("empty title");
                assert_eq!(error.code(), ErrorCode::ValidationError);
                assert_eq!(
                    error.details().get("field").and_then(Value::as_str),
                    Some("title")
                );
            }
            for invalid in ["", "   ", "bad id", "会话", &"x".repeat(201)] {
                let error = ensure_session(transaction, invalid, "q", moment(0))
                    .expect_err("invalid session id");
                assert_eq!(
                    error.details().get("field").and_then(Value::as_str),
                    Some("session_id")
                );
                let error = append_message(
                    transaction,
                    invalid,
                    AgentMessageRole::User,
                    "q",
                    &AgentMessageFields::default(),
                    moment(0),
                )
                .expect_err("invalid session id");
                assert_eq!(
                    error.details().get("field").and_then(Value::as_str),
                    Some("session_id")
                );
            }
            Ok(())
        })
        .expect("validation transaction");
    assert_eq!(count(&fixture.db, "agent_messages"), 0);
    assert_eq!(count(&fixture.db, "agent_sessions"), 1);
}

#[test]
fn citations_round_trip_and_corrupt_json_is_a_storage_error() {
    let fixture = fixture();
    let citations = vec![citation(), object(json!({"index": 2, "title": "预算"}))];
    let fields = AgentMessageFields::new()
        .with_status("answered")
        .with_citations(&citations);
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-cite", QUESTION, moment(0))?;
            append_message(
                transaction,
                "session-cite",
                AgentMessageRole::Agent,
                "根据预算文档……",
                &fields,
                moment(1),
            )?;
            Ok(())
        })
        .expect("write citations");

    let stored: String = fixture
        .db
        .read(|connection| {
            connection
                .query_row("SELECT citations FROM agent_messages", [], |row| row.get(0))
                .map_err(|error| fixture.db.map_error("read citations", &error))
        })
        .expect("stored citations");
    let decoded: Value = serde_json::from_str(&stored).expect("stored JSON");
    assert_eq!(decoded[0]["item_id"], json!(citations[0]["item_id"]));
    assert_eq!(decoded[0]["source_locator"], Value::Null);

    let detail = fixture
        .db
        .read(|connection| get_session(connection, "session-cite"))
        .expect("detail");
    assert_eq!(detail.messages[0].citations, citations);
    assert_eq!(detail.messages[0].status.as_deref(), Some("answered"));

    for corrupt in ["not json", "{}", "[1]"] {
        fixture
            .db
            .write(|transaction| {
                transaction
                    .execute(
                        "UPDATE agent_messages SET citations = ?1 WHERE session_id = ?2",
                        (corrupt, "session-cite"),
                    )
                    .map_err(|error| fixture.db.map_error("corrupt citations", &error))?;
                Ok(())
            })
            .expect("corrupt row");
        let error = fixture
            .db
            .read(|connection| get_session(connection, "session-cite"))
            .expect_err("corrupt citations");
        assert_eq!(error.code(), ErrorCode::StorageError);
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some("agent_messages.citations")
        );
    }
}

#[test]
fn stored_unknown_roles_and_negative_steps_are_storage_errors() {
    let fixture = fixture();
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-corrupt", "q", moment(0))?;
            transaction
                .execute(
                    "INSERT INTO agent_messages(\
                     id, session_id, sequence, role, content, status, mode, steps, citations, created_at\
                     ) VALUES ('bad-role', 'session-corrupt', 1, 'system', 'q', NULL, NULL, NULL, '[]', ?1)",
                    [ts_to_micros(moment(0))],
                )
                .map_err(|error| fixture.db.map_error("insert bad role", &error))?;
            Ok(())
        })
        .expect("insert bad row");
    let error = fixture
        .db
        .read(|connection| get_session(connection, "session-corrupt"))
        .expect_err("invalid role");
    assert_eq!(error.code(), ErrorCode::StorageError);

    fixture
        .db
        .write(|transaction| {
            transaction
                .execute(
                    "UPDATE agent_messages SET role = 'agent', steps = -1 \
                     WHERE session_id = 'session-corrupt'",
                    [],
                )
                .map_err(|error| fixture.db.map_error("negative steps", &error))?;
            Ok(())
        })
        .expect("update steps");
    let error = fixture
        .db
        .read(|connection| get_session(connection, "session-corrupt"))
        .expect_err("negative steps");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

// ----------------------------------------------------------------------
// list and detail reads
// ----------------------------------------------------------------------

#[test]
fn list_sessions_orders_counts_and_paginates() {
    let fixture = fixture();
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-one", "一", moment(0))?;
            append_message(
                transaction,
                "session-one",
                AgentMessageRole::User,
                "一",
                &AgentMessageFields::default(),
                moment(0),
            )?;
            ensure_session(transaction, "session-two", "二", moment(1))?;
            append_message(
                transaction,
                "session-two",
                AgentMessageRole::User,
                "二",
                &AgentMessageFields::default(),
                moment(1),
            )?;
            append_message(
                transaction,
                "session-two",
                AgentMessageRole::Agent,
                "回答",
                &AgentMessageFields::new().with_status("answered"),
                moment(3),
            )?;
            ensure_session(transaction, "session-three", "三", moment(2))?;
            append_message(
                transaction,
                "session-three",
                AgentMessageRole::User,
                "三",
                &AgentMessageFields::default(),
                moment(2),
            )?;
            Ok(())
        })
        .expect("seed sessions");

    let (first_page, second_page, everything) = fixture
        .db
        .read(|connection| {
            let first = list_sessions_page(connection, 2, 0)?;
            let second = list_sessions_page(connection, 2, 2)?;
            let all = list_sessions(connection)?;
            Ok((first, second, all))
        })
        .expect("list sessions");
    assert_eq!(first_page.total, 3);
    assert_eq!(second_page.total, 3);
    assert_eq!(
        first_page
            .sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["session-two", "session-three"]
    );
    assert_eq!(
        first_page
            .sessions
            .iter()
            .map(|session| session.message_count)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );
    assert_eq!(second_page.sessions.len(), 1);
    assert_eq!(second_page.sessions[0].session_id, "session-one");
    assert_eq!(everything.sessions.len(), 3);
    assert_eq!(everything.sessions[0].updated_at, moment(3));
    assert_eq!(everything.sessions[0].created_at, moment(1));
    assert_eq!(
        first_page.sessions[0].to_json(),
        json!({
            "session_id": "session-two",
            "title": "二",
            "created_at": format_timestamp(moment(1)),
            "updated_at": format_timestamp(moment(3)),
            "message_count": 2,
        })
    );

    let empty = fixture
        .db
        .read(|connection| list_sessions_page(connection, 5, 50))
        .expect("empty page");
    assert!(empty.sessions.is_empty());
    assert_eq!(empty.total, 3);

    // Same updated_at sorts by session_id DESC.
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-a", "a", moment(9))?;
            append_message(
                transaction,
                "session-a",
                AgentMessageRole::User,
                "a",
                &AgentMessageFields::default(),
                moment(9),
            )?;
            ensure_session(transaction, "session-b", "b", moment(9))?;
            append_message(
                transaction,
                "session-b",
                AgentMessageRole::User,
                "b",
                &AgentMessageFields::default(),
                moment(9),
            )?;
            Ok(())
        })
        .expect("seed tie");
    let tied = fixture
        .db
        .read(|connection| list_sessions_page(connection, 2, 0))
        .expect("tied page");
    assert_eq!(
        tied.sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["session-b", "session-a"]
    );
    assert_eq!(DEFAULT_SESSION_LIMIT, 30);
    assert_eq!(MAX_SESSION_LIMIT, 100);
}

#[test]
fn list_sessions_validates_paging() {
    let fixture = fixture();
    fixture
        .db
        .read(|connection| {
            for limit in [0, 101] {
                let error = list_sessions_page(connection, limit, 0).expect_err("limit");
                assert_eq!(error.code(), ErrorCode::ValidationError);
                assert_eq!(
                    error.details().get("field").and_then(Value::as_str),
                    Some("limit")
                );
            }
            let error = list_sessions_page(connection, 101, 0).expect_err("limit");
            assert_eq!(
                error.details().get("max").and_then(Value::as_u64),
                Some(100)
            );
            Ok(())
        })
        .expect("validated paging");
}

#[test]
fn get_session_is_ordered_and_read_only() {
    let fixture = fixture();
    fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-read", QUESTION, moment(0))?;
            append_message(
                transaction,
                "session-read",
                AgentMessageRole::User,
                QUESTION,
                &AgentMessageFields::default(),
                moment(0),
            )?;
            append_message(
                transaction,
                "session-read",
                AgentMessageRole::Agent,
                "回答",
                &AgentMessageFields::new()
                    .with_status("answered")
                    .with_mode("llm")
                    .with_steps(1),
                moment(1),
            )?;
            Ok(())
        })
        .expect("seed detail");

    let before = raw_session_timestamps(&fixture.db, "session-read");
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "session-read"))
        .expect("detail");
    let after = raw_session_timestamps(&fixture.db, "session-read");
    assert_eq!(before, after);
    assert_eq!(after.1, ts_to_micros(moment(1)));
    assert_eq!(
        detail
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![AgentMessageRole::User, AgentMessageRole::Agent]
    );
    assert_eq!(
        detail.to_json(),
        json!({
            "session_id": "session-read",
            "title": QUESTION,
            "created_at": format_timestamp(moment(0)),
            "updated_at": format_timestamp(moment(1)),
            "messages": [
                {
                    "id": detail.messages[0].id,
                    "role": "user",
                    "content": QUESTION,
                    "status": Value::Null,
                    "mode": Value::Null,
                    "steps": Value::Null,
                    "citations": [],
                    "created_at": format_timestamp(moment(0)),
                },
                {
                    "id": detail.messages[1].id,
                    "role": "agent",
                    "content": "回答",
                    "status": "answered",
                    "mode": "llm",
                    "steps": 1,
                    "citations": [],
                    "created_at": format_timestamp(moment(1)),
                },
            ],
        })
    );
}

#[test]
fn get_session_requires_a_known_valid_session() {
    let fixture = fixture();
    let error = fixture
        .db
        .read(|connection| get_session(connection, "agent-unknown"))
        .expect_err("unknown session");
    assert_eq!(error.code(), ErrorCode::AgentSessionNotFound);
    assert_eq!(
        error.details().get("session_id").and_then(Value::as_str),
        Some("agent-unknown")
    );
    for invalid in [
        "",
        "   ",
        "bad id",
        "会话",
        &"x".repeat(MAX_SESSION_ID_LENGTH + 1),
    ] {
        let error = fixture
            .db
            .read(|connection| get_session(connection, invalid))
            .expect_err("invalid session");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some("session_id")
        );
    }
}

// ----------------------------------------------------------------------
// titles, timestamps and content
// ----------------------------------------------------------------------

#[test]
fn cjk_titles_are_truncated_by_code_points() {
    assert_eq!(truncate_title("  周报\n\n 预算  "), "周报 预算");
    assert_eq!(truncate_title(""), "");
    let shorter = "预".repeat(MAX_SESSION_TITLE_LENGTH - 1);
    assert_eq!(truncate_title(&shorter), shorter);
    let clipped = truncate_title(&"预".repeat(120));
    assert_eq!(clipped.chars().count(), MAX_SESSION_TITLE_LENGTH);
    assert_eq!(clipped, "预".repeat(MAX_SESSION_TITLE_LENGTH));
    assert_eq!(clipped.len(), MAX_SESSION_TITLE_LENGTH * 3);
    let emoji = truncate_title(&"😀".repeat(80));
    assert_eq!(emoji.chars().count(), 60);
    let combining = truncate_title(&"e\u{301}".repeat(80));
    assert!(combining.ends_with('e'));
    assert_ne!(combining.chars().last(), Some('\u{301}'));

    let long_question = "预算".repeat(50);
    assert_eq!(
        truncate_title(&long_question).chars().count(),
        MAX_SESSION_TITLE_LENGTH
    );

    let fixture = fixture();
    let session = fixture
        .db
        .write(|transaction| {
            ensure_session(transaction, "session-title", &long_question, moment(0))
        })
        .expect("long title");
    assert_eq!(session.title, "预算".repeat(30));
}

#[test]
fn timestamps_are_stored_as_utc_microseconds_and_emitted_as_rfc3339() {
    let fixture = fixture();
    let now = DateTime::from_timestamp(1_800_000_000, 123_456_789).expect("timestamp");
    write_session_and_turn(
        &fixture.db,
        "session-utc",
        QUESTION,
        AgentMessageRole::User,
        QUESTION,
        &AgentMessageFields::default(),
        now,
    );
    let (created_at, updated_at) = raw_session_timestamps(&fixture.db, "session-utc");
    assert_eq!(created_at, ts_to_micros(now));
    assert_eq!(updated_at, ts_to_micros(now));
    assert_eq!(created_at % 1_000_000, 123_456);

    let detail = fixture
        .db
        .read(|connection| get_session(connection, "session-utc"))
        .expect("detail");
    assert_eq!(
        detail.created_at,
        moment(0) + Duration::microseconds(123_456)
    );
    let payload = detail.to_json();
    let expected = "2027-01-15T08:00:00.123456+00:00";
    assert_eq!(payload["created_at"], json!(expected));
    assert_eq!(payload["updated_at"], json!(expected));
    assert_eq!(payload["messages"][0]["created_at"], json!(expected));
    assert!(payload["created_at"]
        .as_str()
        .is_some_and(|text| text.ends_with("+00:00")));
}

#[test]
fn message_content_is_preserved_verbatim_including_cjk_and_newlines() {
    let fixture = fixture();
    let content = "第一行 \"引用\"\n第二行 —— 预算：一千元。";
    write_session_and_turn(
        &fixture.db,
        "session-content",
        "预算",
        AgentMessageRole::User,
        content,
        &AgentMessageFields::default(),
        moment(0),
    );
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "session-content"))
        .expect("detail");
    assert_eq!(detail.messages[0].content, content);
    assert_eq!(detail.messages[0].to_json()["content"], json!(content));
}

// ----------------------------------------------------------------------
// streaming-run composition
// ----------------------------------------------------------------------

#[test]
fn start_streaming_history_persists_the_user_turn_before_the_run() {
    let fixture = fixture();
    start_streaming_history(&fixture.db, "agent-stream", "  第一个问题  ", moment(0))
        .expect("start history");
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "agent-stream"))
        .expect("detail");
    assert_eq!(detail.title, "第一个问题");
    assert_eq!(detail.messages.len(), 1);
    assert_eq!(detail.messages[0].role, AgentMessageRole::User);
    assert_eq!(detail.messages[0].content, "第一个问题");
    assert_eq!(detail.messages[0].status, None);

    start_streaming_history(&fixture.db, "agent-stream", "预算是多少？", moment(5))
        .expect("follow up");
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "agent-stream"))
        .expect("detail");
    assert_eq!(detail.title, "第一个问题");
    assert_eq!(detail.messages.len(), 2);
    assert_eq!(detail.updated_at, moment(5));

    let error = start_streaming_history(&fixture.db, "agent-stream", "   ", moment(6))
        .expect_err("empty question");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("title")
    );
    assert_eq!(count(&fixture.db, "agent_sessions"), 1);
}

#[test]
fn finish_streaming_history_writes_the_terminal_agent_turn() {
    let fixture = fixture();
    start_streaming_history(&fixture.db, "agent-finish", QUESTION, moment(0)).expect("start");
    let citations = vec![citation()];
    let turn = AgentTurn::new("根据预算文档……")
        .with_status("answered")
        .with_mode("llm")
        .with_steps(2)
        .with_citations(&citations);
    assert!(finish_streaming_history(
        &fixture.db,
        "agent-finish",
        &turn,
        moment(1)
    ));

    let detail = fixture
        .db
        .read(|connection| get_session(connection, "agent-finish"))
        .expect("detail");
    assert_eq!(detail.messages.len(), 2);
    let agent = &detail.messages[1];
    assert_eq!(agent.role, AgentMessageRole::Agent);
    assert_eq!(agent.content, "根据预算文档……");
    assert_eq!(agent.status.as_deref(), Some("answered"));
    assert_eq!(agent.mode.as_deref(), Some("llm"));
    assert_eq!(agent.steps, Some(2));
    assert_eq!(agent.citations, citations);
    assert_eq!(detail.updated_at, moment(1));
}

#[test]
fn finish_streaming_history_is_best_effort_on_storage_failure() {
    let fixture = fixture();
    start_streaming_history(&fixture.db, "agent-best", QUESTION, moment(0)).expect("start");
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute_batch(
                    "CREATE TRIGGER reject_agent_messages \
                     BEFORE INSERT ON agent_messages \
                     BEGIN SELECT RAISE(ABORT, 'injected history failure'); END;",
                )
                .map_err(|error| fixture.db.map_error("create trigger", &error))?;
            Ok(())
        })
        .expect("inject failure");

    let turn = AgentTurn::new("回答")
        .with_status("answered")
        .with_mode("llm")
        .with_steps(1);
    // Best effort: the failure is reported as `false`, never as an error and
    // never by dropping the caller's run result.
    assert!(!finish_streaming_history(
        &fixture.db,
        "agent-best",
        &turn,
        moment(1)
    ));
    assert_eq!(count(&fixture.db, "agent_messages"), 1);
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "agent-best"))
        .expect("detail");
    assert_eq!(
        detail
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![AgentMessageRole::User]
    );
}

#[test]
fn start_streaming_history_propagates_failure_and_rolls_back_the_session() {
    let fixture = fixture();
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute_batch(
                    "CREATE TRIGGER reject_agent_messages \
                     BEFORE INSERT ON agent_messages \
                     BEGIN SELECT RAISE(ABORT, 'injected history failure'); END;",
                )
                .map_err(|error| fixture.db.map_error("create trigger", &error))?;
            Ok(())
        })
        .expect("inject failure");

    let error = start_streaming_history(&fixture.db, "agent-broken", QUESTION, moment(0))
        .expect_err("start must report the failed user turn");
    assert_eq!(error.code(), ErrorCode::StorageError);
    // The session insert is part of the same transaction and rolled back.
    assert_eq!(count(&fixture.db, "agent_sessions"), 0);
    assert_eq!(count(&fixture.db, "agent_messages"), 0);
}

// ----------------------------------------------------------------------
// persistence, concurrency and retrieval isolation
// ----------------------------------------------------------------------

#[test]
fn history_survives_a_database_reopen() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let session_id = "agent-reopen";
    {
        let db = Db::open(&path).expect("open");
        start_streaming_history(&db, session_id, QUESTION, moment(0)).expect("start");
        let turn = AgentTurn::new("回答")
            .with_status("answered")
            .with_mode("deterministic")
            .with_steps(2);
        assert!(finish_streaming_history(&db, session_id, &turn, moment(1)));
    }
    let db = Db::open(&path).expect("reopen");
    let detail = db
        .read(|connection| get_session(connection, session_id))
        .expect("detail after reopen");
    assert_eq!(
        detail
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![AgentMessageRole::User, AgentMessageRole::Agent]
    );
    assert_eq!(detail.messages[1].status.as_deref(), Some("answered"));
    let listed = db.read(list_sessions).expect("list");
    assert_eq!(listed.total, 1);
    assert_eq!(listed.sessions[0].session_id, session_id);
}

#[test]
fn concurrent_worker_writes_keep_sequences_and_ids_unique() {
    const WORKERS: usize = 8;
    const TURNS: usize = 2;
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open"));
    start_streaming_history(&db, "session-concurrent", QUESTION, moment(0)).expect("start");
    let handles: Vec<_> = (0..WORKERS)
        .map(|worker| {
            let db = Arc::clone(&db);
            thread::spawn(move || {
                for turn in 0..TURNS {
                    db.write(|transaction| {
                        append_message(
                            transaction,
                            "session-concurrent",
                            AgentMessageRole::User,
                            &format!("question-{worker}-{turn}"),
                            &AgentMessageFields::default(),
                            moment(0),
                        )?;
                        Ok(())
                    })
                    .expect("concurrent append");
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("worker");
    }

    let detail = db
        .read(|connection| get_session(connection, "session-concurrent"))
        .expect("detail");
    assert_eq!(detail.messages.len(), 1 + WORKERS * TURNS);
    let mut ids: Vec<String> = detail
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), detail.messages.len());
    let raw_sequences: Vec<i64> = db
        .read(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT sequence FROM agent_messages \
                     WHERE session_id = 'session-concurrent' ORDER BY sequence",
                )
                .map_err(|error| db.map_error("prepare sequences", &error))?;
            let rows = statement
                .query_map([], |row| row.get(0))
                .map_err(|error| db.map_error("read sequences", &error))?;
            let mut values = Vec::new();
            for row in rows {
                values.push(row.map_err(|error| db.map_error("read sequence", &error))?);
            }
            Ok(values)
        })
        .expect("sequences");
    assert_eq!(
        raw_sequences,
        (1..=i64::try_from(1 + WORKERS * TURNS).expect("sequence range")).collect::<Vec<_>>()
    );
    let listed = db.read(list_sessions).expect("list");
    assert_eq!(
        listed.sessions[0].message_count,
        (1 + WORKERS * TURNS) as u64
    );
}

#[test]
fn history_never_enters_retrieval_or_vector_tables() {
    let fixture = fixture();
    write_session_and_turn(
        &fixture.db,
        "agent-isolated",
        "budget history",
        AgentMessageRole::User,
        "budget history question",
        &AgentMessageFields::default(),
        moment(0),
    );
    let turn = AgentTurn::new("budget history answer")
        .with_status("answered")
        .with_mode("deterministic")
        .with_steps(1);
    assert!(finish_streaming_history(
        &fixture.db,
        "agent-isolated",
        &turn,
        moment(1)
    ));
    for table in ["items", "documents", "chunks", "chunk_embeddings"] {
        assert_eq!(count(&fixture.db, table), 0, "{table} must stay empty");
    }
    let matches: i64 = fixture
        .db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH 'budget'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| fixture.db.map_error("search history text", &error))
        })
        .expect("fts search");
    assert_eq!(matches, 0, "history must not be full-text searchable");
    assert_eq!(count(&fixture.db, "agent_sessions"), 1);
    assert_eq!(count(&fixture.db, "agent_messages"), 2);
}

// ----------------------------------------------------------------------
// small public-helper tests
// ----------------------------------------------------------------------

fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(mapping) => mapping,
        _other => panic!("expected a JSON object"),
    }
}

#[test]
fn session_id_normalisation_is_shared_by_every_entry_point() {
    assert_eq!(
        normalize_session_id("  agent-123  ").expect("trim"),
        "agent-123"
    );
    let fixture = fixture();
    start_streaming_history(&fixture.db, "agent-trim", QUESTION, moment(0)).expect("start");
    let detail = fixture
        .db
        .read(|connection| get_session(connection, "  agent-trim  "))
        .expect("trimmed lookup");
    assert_eq!(detail.session_id, "agent-trim");
}
